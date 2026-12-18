use std::{
    io::SeekFrom,
    path::{Component, Path, PathBuf},
    time::Duration,
};

use iroh::endpoint::{RecvStream, SendStream};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::{
    fs::OpenOptions,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
};

use crate::proto::hex_lower;

pub const DEFAULT_XFER_CHUNK_SIZE: usize = 64 * 1024;
const MAX_CONTROL_FRAME_BYTES: usize = 64 * 1024;
/// A stalled sender must not pin the stream and its `.part` file forever.
const XFER_CHUNK_READ_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Error)]
pub enum XferError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid transfer metadata: {0}")]
    InvalidMetadata(String),
    #[error("protocol framing error: {0}")]
    Framing(String),
    #[error("transfer rejected: {0}")]
    Rejected(String),
    #[error("integrity mismatch: expected {expected}, got {actual}")]
    IntegrityMismatch { expected: String, actual: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct XferOffer {
    pub transfer_id: String,
    pub file_name: String,
    pub total_size: u64,
    pub chunk_size: u32,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct XferAccept {
    pub accepted: bool,
    pub resume_offset: u64,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct XferComplete {
    pub ok: bool,
    pub bytes_received: u64,
    pub resumed_from: u64,
    pub sha256: String,
    #[serde(default)]
    pub final_path: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

pub fn sanitize_transfer_id(raw: &str) -> Result<String, XferError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 80
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(XferError::InvalidMetadata("invalid transfer_id".into()));
    }
    Ok(trimmed.to_owned())
}

pub fn sanitize_file_name(raw: &str) -> Result<String, XferError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains('\\') {
        return Err(XferError::InvalidMetadata(
            "file_name must be a single path component".into(),
        ));
    }
    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(name)), None) => Ok(name.to_string_lossy().into_owned()),
        _ => Err(XferError::InvalidMetadata("unsafe file_name".into())),
    }
}

pub async fn sha256_file(path: &Path) -> Result<(u64, String), XferError> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buf = vec![0u8; DEFAULT_XFER_CHUNK_SIZE];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        total += n as u64;
        hasher.update(&buf[..n]);
    }
    Ok((total, hex_lower(&hasher.finalize())))
}

async fn write_frame<T: Serialize>(send: &mut SendStream, value: &T) -> Result<(), XferError> {
    let payload = serde_json::to_vec(value).map_err(|e| XferError::Framing(e.to_string()))?;
    if payload.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(XferError::Framing("control frame too large".into()));
    }
    let len = (payload.len() as u32).to_be_bytes();
    send.write_all(&len)
        .await
        .map_err(|e| XferError::Framing(e.to_string()))?;
    send.write_all(&payload)
        .await
        .map_err(|e| XferError::Framing(e.to_string()))?;
    send.flush()
        .await
        .map_err(|e| XferError::Framing(e.to_string()))?;
    Ok(())
}

async fn read_frame<T: DeserializeOwned>(recv: &mut RecvStream) -> Result<T, XferError> {
    let mut len_buf = [0u8; 4];
    recv.read_exact(&mut len_buf)
        .await
        .map_err(|e| XferError::Framing(e.to_string()))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_CONTROL_FRAME_BYTES {
        return Err(XferError::Framing(format!("invalid frame length {len}")));
    }
    let mut payload = vec![0u8; len];
    recv.read_exact(&mut payload)
        .await
        .map_err(|e| XferError::Framing(e.to_string()))?;
    serde_json::from_slice(&payload).map_err(|e| XferError::Framing(e.to_string()))
}

/// Bounds a single chunk read so a sender that stops writing cannot pin the stream forever.
async fn read_chunk_within<F, E>(fut: F, deadline: Duration) -> Result<Option<usize>, XferError>
where
    F: std::future::Future<Output = Result<Option<usize>, E>>,
    E: std::fmt::Display,
{
    match tokio::time::timeout(deadline, fut).await {
        Ok(Ok(n)) => Ok(n),
        Ok(Err(err)) => Err(XferError::Framing(err.to_string())),
        Err(_) => Err(XferError::Framing(format!(
            "chunk read timed out after {deadline:?}"
        ))),
    }
}

/// Whether `path` already exists (including a dangling symlink, which `metadata` would miss).
async fn destination_exists(path: &Path) -> bool {
    tokio::fs::symlink_metadata(path).await.is_ok()
}

/// Moves a verified `.part` into place without ever clobbering an existing destination. The check
/// is repeated here because a file may appear while the transfer is running; on refusal the `.part`
/// is kept for a later resume.
async fn finalize_received_file(part_path: &Path, final_path: &Path) -> Result<(), XferError> {
    if destination_exists(final_path).await {
        return Err(XferError::Rejected(format!(
            "destination file already exists: {}",
            final_path.display()
        )));
    }
    tokio::fs::rename(part_path, final_path).await?;
    Ok(())
}

pub async fn send_file_stream(
    mut send: SendStream,
    mut recv: RecvStream,
    src_path: &Path,
    transfer_id: &str,
) -> Result<XferComplete, XferError> {
    let transfer_id = sanitize_transfer_id(transfer_id)?;
    let raw_name = src_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| XferError::InvalidMetadata("source path has no valid file name".into()))?;
    let file_name = sanitize_file_name(raw_name)?;
    let (total_size, sha256) = sha256_file(src_path).await?;

    let offer = XferOffer {
        transfer_id,
        file_name,
        total_size,
        chunk_size: DEFAULT_XFER_CHUNK_SIZE as u32,
        sha256,
    };
    write_frame(&mut send, &offer).await?;

    let accept: XferAccept = read_frame(&mut recv).await?;
    if !accept.accepted {
        let _ = send.finish();
        return Err(XferError::Rejected(
            accept
                .reason
                .unwrap_or_else(|| "rejected by receiver".into()),
        ));
    }
    if accept.resume_offset > total_size {
        let _ = send.finish();
        return Err(XferError::Framing("invalid resume_offset from receiver".into()));
    }

    let mut file = tokio::fs::File::open(src_path).await?;
    if accept.resume_offset > 0 {
        file.seek(SeekFrom::Start(accept.resume_offset)).await?;
    }
    let chunk_size = (offer.chunk_size as usize).clamp(4096, 1024 * 1024);
    let mut buf = vec![0u8; chunk_size];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        send.write_all(&buf[..n])
            .await
            .map_err(|e| XferError::Framing(e.to_string()))?;
    }
    send.finish()
        .map_err(|e| XferError::Framing(e.to_string()))?;

    let complete: XferComplete = read_frame(&mut recv).await?;
    if !complete.ok {
        return Err(XferError::Rejected(
            complete
                .error
                .unwrap_or_else(|| "receiver reported failure".into()),
        ));
    }
    Ok(complete)
}

pub async fn accept_file_stream(
    mut send: SendStream,
    mut recv: RecvStream,
    dest_dir: &Path,
    max_bytes: u64,
) -> Result<XferComplete, XferError> {
    let offer: XferOffer = read_frame(&mut recv).await?;
    let transfer_id = match sanitize_transfer_id(&offer.transfer_id) {
        Ok(id) => id,
        Err(err) => {
            let _ = write_frame(
                &mut send,
                &XferAccept {
                    accepted: false,
                    resume_offset: 0,
                    reason: Some(err.to_string()),
                },
            )
            .await;
            let _ = send.finish();
            return Err(err);
        }
    };
    let file_name = match sanitize_file_name(&offer.file_name) {
        Ok(name) => name,
        Err(err) => {
            let _ = write_frame(
                &mut send,
                &XferAccept {
                    accepted: false,
                    resume_offset: 0,
                    reason: Some(err.to_string()),
                },
            )
            .await;
            let _ = send.finish();
            return Err(err);
        }
    };

    if offer.total_size > max_bytes {
        let reason = format!(
            "file size {} exceeds receiver limit {}",
            offer.total_size, max_bytes
        );
        let _ = write_frame(
            &mut send,
            &XferAccept {
                accepted: false,
                resume_offset: 0,
                reason: Some(reason.clone()),
            },
        )
        .await;
        let _ = send.finish();
        return Err(XferError::Rejected(reason));
    }

    tokio::fs::create_dir_all(dest_dir).await?;
    let part_path: PathBuf = dest_dir.join(format!("{transfer_id}.part"));
    let final_path: PathBuf = dest_dir.join(&file_name);

    // Never silently overwrite an existing file with a sender-chosen name: reject before doing
    // any transfer work.
    if destination_exists(&final_path).await {
        let reason = format!("destination file already exists: {}", final_path.display());
        let _ = write_frame(
            &mut send,
            &XferAccept {
                accepted: false,
                resume_offset: 0,
                reason: Some(reason.clone()),
            },
        )
        .await;
        let _ = send.finish();
        return Err(XferError::Rejected(reason));
    }

    let mut resume_offset = match tokio::fs::metadata(&part_path).await {
        Ok(meta) if meta.len() <= offer.total_size => meta.len(),
        Ok(_) => {
            let _ = tokio::fs::remove_file(&part_path).await;
            0
        }
        Err(_) => 0,
    };

    write_frame(
        &mut send,
        &XferAccept {
            accepted: true,
            resume_offset,
            reason: None,
        },
    )
    .await?;

    let mut part_file = OpenOptions::new()
        .create(true)
        .write(true)
        .open(&part_path)
        .await?;
    if resume_offset > 0 {
        part_file.seek(SeekFrom::Start(resume_offset)).await?;
    } else {
        part_file.set_len(0).await?;
    }

    let mut remaining = offer.total_size - resume_offset;
    let mut buf = vec![0u8; DEFAULT_XFER_CHUNK_SIZE];
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        let n = read_chunk_within(recv.read(&mut buf[..to_read]), XFER_CHUNK_READ_TIMEOUT).await?;
        match n {
            Some(0) | None => break,
            Some(read_len) => {
                part_file.write_all(&buf[..read_len]).await?;
                remaining -= read_len as u64;
            }
        }
    }
    part_file.flush().await?;
    part_file.sync_all().await?;
    drop(part_file);

    let (actual_size, actual_sha256) = sha256_file(&part_path).await?;
    if actual_size != offer.total_size || actual_sha256 != offer.sha256 {
        let err_msg = if actual_size != offer.total_size {
            format!(
                "incomplete file: expected {} bytes, got {} bytes",
                offer.total_size, actual_size
            )
        } else {
            format!(
                "sha256 mismatch: expected {}, got {}",
                offer.sha256, actual_sha256
            )
        };
        let _ = write_frame(
            &mut send,
            &XferComplete {
                ok: false,
                bytes_received: actual_size,
                resumed_from: resume_offset,
                sha256: actual_sha256.clone(),
                final_path: None,
                error: Some(err_msg.clone()),
            },
        )
        .await;
        let _ = send.finish();
        // Reset corrupt .part if size already reached total_size with wrong hash.
        if actual_size >= offer.total_size {
            let _ = tokio::fs::remove_file(&part_path).await;
            resume_offset = 0;
        }
        let _ = resume_offset;
        return Err(XferError::IntegrityMismatch {
            expected: offer.sha256,
            actual: actual_sha256,
        });
    }

    if let Err(err) = finalize_received_file(&part_path, &final_path).await {
        let err_msg = err.to_string();
        let _ = write_frame(
            &mut send,
            &XferComplete {
                ok: false,
                bytes_received: actual_size,
                resumed_from: resume_offset,
                sha256: actual_sha256,
                final_path: None,
                error: Some(err_msg),
            },
        )
        .await;
        let _ = send.finish();
        return Err(err);
    }
    let complete = XferComplete {
        ok: true,
        bytes_received: actual_size,
        resumed_from: resume_offset,
        sha256: actual_sha256,
        final_path: Some(final_path.display().to_string()),
        error: None,
    };
    write_frame(&mut send, &complete).await?;
    let _ = send.finish();
    Ok(complete)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_names_and_rejects_traversal() {
        assert_eq!(sanitize_file_name("report.pdf").unwrap(), "report.pdf");
        assert!(sanitize_file_name("../secret.txt").is_err());
        assert!(sanitize_file_name("sub/file.txt").is_err());
        assert!(sanitize_file_name("..").is_err());
        assert!(sanitize_file_name("").is_err());

        assert_eq!(sanitize_transfer_id("xfer-01_a").unwrap(), "xfer-01_a");
        assert!(sanitize_transfer_id("../bad").is_err());
    }

    #[tokio::test]
    async fn receiver_refuses_to_overwrite_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let final_path = dir.path().join("report.pdf");
        let part_path = dir.path().join("xfer-01.part");
        tokio::fs::write(&final_path, b"existing").await.unwrap();
        tokio::fs::write(&part_path, b"incoming").await.unwrap();

        assert!(destination_exists(&final_path).await);
        let err = finalize_received_file(&part_path, &final_path)
            .await
            .expect_err("an existing destination must never be clobbered");
        assert!(matches!(err, XferError::Rejected(_)), "unexpected: {err}");
        // Existing file untouched, `.part` preserved for a later resume.
        assert_eq!(tokio::fs::read(&final_path).await.unwrap(), b"existing");
        assert!(destination_exists(&part_path).await);

        // A free destination is moved into place.
        let free_final = dir.path().join("other.pdf");
        finalize_received_file(&part_path, &free_final)
            .await
            .expect("free destination must be finalized");
        assert_eq!(tokio::fs::read(&free_final).await.unwrap(), b"incoming");
        assert!(!destination_exists(&part_path).await);
    }

    #[tokio::test]
    async fn stalled_chunk_read_times_out() {
        let stalled = std::future::pending::<Result<Option<usize>, std::io::Error>>();
        let err = read_chunk_within(stalled, Duration::from_millis(50))
            .await
            .expect_err("a chunk that never arrives must time out");
        assert!(err.to_string().contains("timed out"), "unexpected: {err}");
        assert_eq!(XFER_CHUNK_READ_TIMEOUT, Duration::from_secs(30));

        let ok = read_chunk_within(
            std::future::ready(Ok::<_, std::io::Error>(Some(7usize))),
            Duration::from_secs(1),
        )
        .await
        .expect("a ready chunk must pass");
        assert_eq!(ok, Some(7));
    }
}
