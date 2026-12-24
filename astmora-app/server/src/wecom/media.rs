//! WeCom AI Bot media helpers: AES-256-CBC decryption, RFC 1321 MD5,
//! inbound media download & persistence, and outbound deliverable file discovery.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use aes::{
    cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit},
    Aes256,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use chrono::Utc;

use crate::llm::ImageAttachment;

/// Hard download cap for inbound WeCom media (25 MiB).
pub const MAX_INBOUND_MEDIA_BYTES: usize = 25 * 1024 * 1024;
/// Hard upload cap for outbound WeCom media (20 MiB).
pub const MAX_OUTBOUND_MEDIA_BYTES: usize = 20 * 1024 * 1024;
/// Max image size attached natively to multimodal LLM prompts (8 MiB).
pub const MAX_INLINE_IMAGE_BYTES: usize = 8 * 1024 * 1024;
/// Raw chunk size for `aibot_upload_media_chunk` (512 KiB per WeCom official spec).
pub const WECOM_UPLOAD_CHUNK_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug)]
pub struct DownloadedWeComMedia {
    pub kind: String,
    pub filename: String,
    pub mime_type: String,
    pub saved_path: PathBuf,
    pub relative_path: String,
    pub size_bytes: usize,
    pub inline_image: Option<ImageAttachment>,
}

/// Pure-Rust RFC 1321 MD5 lowercase hex digest (zero external crate dependency).
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5,  9, 14, 20, 5,  9, 14, 20, 5,  9, 14, 20, 5,  9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];

    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x67452301;
    let mut b0: u32 = 0xefcdab89;
    let mut c0: u32 = 0x98badcfe;
    let mut d0: u32 = 0x10325476;

    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in m.iter_mut().enumerate() {
            let off = i * 4;
            *w = u32::from_le_bytes([chunk[off], chunk[off + 1], chunk[off + 2], chunk[off + 3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = [0u8; 16];
    out[0..4].copy_from_slice(&a0.to_le_bytes());
    out[4..8].copy_from_slice(&b0.to_le_bytes());
    out[8..12].copy_from_slice(&c0.to_le_bytes());
    out[12..16].copy_from_slice(&d0.to_le_bytes());
    let mut hex = String::with_capacity(32);
    for b in out {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Decode WeCom base64 `aeskey` (with automatic `=` padding) into a 32-byte AES-256 key.
pub fn decode_wecom_aes_key(aeskey: &str) -> Result<[u8; 32], String> {
    let mut trimmed = aeskey.trim().to_owned();
    if trimmed.is_empty() {
        return Err("aeskey 为空".to_owned());
    }
    let rem = trimmed.len() % 4;
    if rem != 0 {
        for _ in 0..(4 - rem) {
            trimmed.push('=');
        }
    }
    let raw = BASE64
        .decode(trimmed.as_bytes())
        .map_err(|e| format!("aeskey Base64 解码失败: {e}"))?;
    if raw.len() != 32 {
        return Err(format!("aeskey 解码长度异常：期望 32 字节，实际 {} 字节", raw.len()));
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&raw);
    Ok(key)
}

/// Decrypt WeCom AES-256-CBC encrypted media payload (IV = first 16 bytes of key, PKCS#7 unpad).
/// Supports both standard 16-byte PKCS#7 and WeCom 32-byte PKCS#7 padding.
pub fn decrypt_wecom_aes_cbc(ciphertext: &[u8], aeskey: &str) -> Result<Vec<u8>, String> {
    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return Err(format!(
            "密文长度不是 16 字节整数倍（{} 字节）",
            ciphertext.len()
        ));
    }
    let key = decode_wecom_aes_key(aeskey)?;
    let cipher = Aes256::new(GenericArray::from_slice(&key));
    let mut prev = [0u8; 16];
    prev.copy_from_slice(&key[..16]);

    let mut plain = Vec::with_capacity(ciphertext.len());
    for chunk in ciphertext.chunks_exact(16) {
        let mut block = GenericArray::clone_from_slice(chunk);
        cipher.decrypt_block(&mut block);
        for i in 0..16 {
            plain.push(block[i] ^ prev[i]);
        }
        prev.copy_from_slice(chunk);
    }

    // Validate and remove PKCS#7 padding (WeCom uses 32-byte block padding; standard CBC uses 16-byte)
    let pad = *plain.last().unwrap_or(&0) as usize;
    if pad == 0 || pad > 32 || pad > plain.len() {
        return Err(format!("PKCS#7 填充值无效: {pad}"));
    }
    if !plain[plain.len() - pad..].iter().all(|&b| b as usize == pad) {
        return Err("PKCS#7 填充校验失败（密钥不匹配或文件未加密）".to_owned());
    }
    plain.truncate(plain.len() - pad);
    Ok(plain)
}

/// Extract filename from HTTP Content-Disposition header (supporting RFC 5987 `filename*=UTF-8''...`).
pub fn parse_content_disposition_filename(header_val: &str) -> Option<String> {
    for part in header_val.split(';') {
        let p = part.trim();
        let lower = p.to_ascii_lowercase();
        if lower.starts_with("filename*=") {
            let rhs = p.split_once('=').map(|x| x.1)?.trim().trim_matches('"');
            let encoded = rhs
                .split_once("''")
                .map(|x| x.1)
                .unwrap_or(rhs);
            let decoded = percent_decode(encoded);
            let clean = sanitize_filename(&decoded);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    for part in header_val.split(';') {
        let p = part.trim();
        let lower = p.to_ascii_lowercase();
        if lower.starts_with("filename=") {
            let rhs = p.split_once('=').map(|x| x.1)?.trim().trim_matches('"');
            let decoded = percent_decode(rhs);
            let clean = sanitize_filename(&decoded);
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn sanitize_filename(raw: &str) -> String {
    let base = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw)
        .trim();
    let cleaned: String = base
        .chars()
        .map(|c| {
            if c == '\0' || c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        String::new()
    } else if trimmed.len() > 120 {
        let mut end = 120;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        trimmed[..end].to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Sniff MIME type & extension from decrypted file magic bytes.
pub fn sniff_magic_mime_and_ext(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some(("image/png", "png"));
    }
    if bytes.len() >= 3 && &bytes[..3] == b"\xFF\xD8\xFF" {
        return Some(("image/jpeg", "jpg"));
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some(("image/gif", "gif"));
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("image/webp", "webp"));
    }
    if bytes.len() >= 5 && &bytes[..5] == b"%PDF-" {
        return Some(("application/pdf", "pdf"));
    }
    if bytes.len() >= 4 && &bytes[..4] == b"PK\x03\x04" {
        // Distinguish OOXML (.xlsx / .docx / .pptx) from generic zip
        let probe_len = bytes.len().min(4096);
        let probe = &bytes[..probe_len];
        if probe.windows(3).any(|w| w == b"xl/") {
            return Some((
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "xlsx",
            ));
        }
        if probe.windows(5).any(|w| w == b"word/") {
            return Some((
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                "docx",
            ));
        }
        if probe.windows(4).any(|w| w == b"ppt/") {
            return Some((
                "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                "pptx",
            ));
        }
        return Some(("application/zip", "zip"));
    }
    None
}

/// Download an inbound WeCom media URL, decrypt via AES-256-CBC if `aeskey` is provided,
/// and persist into `<inbox_dir>` so the bound agent can immediately inspect/ingest it.
pub async fn download_and_save_media(
    http: &reqwest::Client,
    kind: &str,
    url: &str,
    aeskey: Option<&str>,
    hint_filename: Option<&str>,
    workspace_root: &Path,
    inbox_dir: &Path,
) -> Result<DownloadedWeComMedia, String> {
    let resp = http
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("下载企微媒体失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("下载企微媒体返回 HTTP {}", resp.status()));
    }
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_INBOUND_MEDIA_BYTES {
            return Err(format!(
                "企微文件体积 ({:.1} MB) 超过 25 MB 限制",
                len as f64 / (1024.0 * 1024.0)
            ));
        }
    }

    let cd_name = resp
        .headers()
        .get(reqwest::header::CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_disposition_filename);
    let ct_header = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.split(';').next().unwrap_or(s).trim().to_ascii_lowercase());

    let raw = resp
        .bytes()
        .await
        .map_err(|e| format!("读取企微媒体字节流失败: {e}"))?;
    if raw.len() > MAX_INBOUND_MEDIA_BYTES {
        return Err(format!(
            "企微文件体积 ({:.1} MB) 超过 25 MB 限制",
            raw.len() as f64 / (1024.0 * 1024.0)
        ));
    }

    let decrypted = match aeskey.map(str::trim).filter(|s| !s.is_empty()) {
        Some(key) => decrypt_wecom_aes_cbc(&raw, key)?,
        None => raw.to_vec(),
    };

    let sniffed = sniff_magic_mime_and_ext(&decrypted);
    let base_name = hint_filename
        .map(sanitize_filename)
        .filter(|s| !s.is_empty())
        .or(cd_name)
        .unwrap_or_else(|| {
            let ext = sniffed
                .map(|(_, e)| e)
                .unwrap_or(if kind == "image" { "png" } else { "bin" });
            format!("wecom_{kind}.{ext}")
        });

    // Ensure extension is present if missing
    let filename = if Path::new(&base_name).extension().is_some() {
        base_name
    } else if let Some((_, ext)) = sniffed {
        format!("{base_name}.{ext}")
    } else {
        base_name
    };

    let mime_type = sniffed
        .map(|(m, _)| m.to_owned())
        .or_else(|| {
            mime_guess::from_path(&filename)
                .first_raw()
                .map(str::to_owned)
        })
        .or(ct_header)
        .unwrap_or_else(|| "application/octet-stream".to_owned());

    std::fs::create_dir_all(inbox_dir).map_err(|e| format!("创建收件目录失败: {e}"))?;
    let stamp = Utc::now().format("%Y%m%d_%H%M%S");
    let unique_name = format!("wecom_{stamp}_{filename}");
    let saved_path = inbox_dir.join(&unique_name);
    std::fs::write(&saved_path, &decrypted).map_err(|e| format!("写入企微附件失败: {e}"))?;

    let relative_path = saved_path
        .strip_prefix(workspace_root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| saved_path.to_string_lossy().into_owned());

    let inline_image = if mime_type.starts_with("image/") && decrypted.len() <= MAX_INLINE_IMAGE_BYTES {
        Some(ImageAttachment {
            mime_type: mime_type.clone(),
            data_base64: BASE64.encode(&decrypted),
        })
    } else {
        None
    };

    Ok(DownloadedWeComMedia {
        kind: kind.to_owned(),
        filename,
        mime_type,
        saved_path,
        relative_path,
        size_bytes: decrypted.len(),
        inline_image,
    })
}

/// Infer WeCom `upload_media` type (`image` | `voice` | `video` | `file`) from file path.
pub fn infer_wecom_media_type(path: &Path, explicit: Option<&str>) -> String {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let low = raw.to_ascii_lowercase();
        if matches!(low.as_str(), "file" | "image" | "voice" | "video") {
            return low;
        }
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => "image".to_owned(),
        "mp4" | "mov" => "video".to_owned(),
        "amr" | "mp3" | "wav" => "voice".to_owned(),
        _ => "file".to_owned(),
    }
}

/// Discover deliverable files generated during an agent turn (either explicitly mentioned
/// in the reply text or newly written under `<agent_workspace>/exports/` after `turn_started`).
pub fn discover_turn_deliverable_files(
    reply_text: &str,
    agent_workspace: &Path,
    turn_started: SystemTime,
    max_files: usize,
) -> Vec<PathBuf> {
    const DELIVERABLE_EXTS: &[&str] = &[
        "xlsx", "xls", "csv", "pdf", "docx", "doc", "pptx", "ppt", "zip", "png", "jpg", "jpeg",
    ];
    let mut found: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let is_deliverable = |p: &Path| -> bool {
        if !p.is_file() {
            return false;
        }
        let Ok(meta) = p.metadata() else {
            return false;
        };
        if meta.len() == 0 || meta.len() as usize > MAX_OUTBOUND_MEDIA_BYTES {
            return false;
        }
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        DELIVERABLE_EXTS.contains(&ext.as_str())
    };

    // 1. Scan reply text for quoted/backticked/markdown paths ending with a deliverable extension
    for raw_tok in reply_text.split(|c: char| {
        c.is_whitespace() || matches!(c, '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>' | '（' | '）' | '，' | '。' | '；' | '：')
    }) {
        let tok = raw_tok.trim_start_matches("file://").trim();
        if tok.len() < 5 {
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        if !DELIVERABLE_EXTS.iter().any(|ext| lower.ends_with(&format!(".{ext}"))) {
            continue;
        }
        let cand = Path::new(tok);
        let resolved = if cand.is_absolute() {
            cand.to_path_buf()
        } else {
            agent_workspace.join(cand)
        };
        if let Ok(canon) = std::fs::canonicalize(&resolved) {
            if canon.starts_with(agent_workspace) && is_deliverable(&canon) {
                // Prefer files created/updated in this turn or explicitly in exports/
                let recent = canon
                    .metadata()
                    .and_then(|m| m.modified())
                    .map(|mt| mt + Duration::from_secs(2) >= turn_started)
                    .unwrap_or(false);
                let in_exports = canon
                    .strip_prefix(agent_workspace)
                    .map(|rel| rel.starts_with("exports"))
                    .unwrap_or(false);
                if (recent || in_exports) && seen.insert(canon.clone()) {
                    found.push(canon);
                    if found.len() >= max_files {
                        return found;
                    }
                }
            }
        }
    }

    // 2. Also inspect `<agent_workspace>/exports/` for any file freshly created during this turn
    let exports_dir = agent_workspace.join("exports");
    if let Ok(rd) = std::fs::read_dir(&exports_dir) {
        let mut fresh: Vec<(SystemTime, PathBuf)> = Vec::new();
        for entry in rd.flatten() {
            let p = entry.path();
            if let Ok(canon) = std::fs::canonicalize(&p) {
                if is_deliverable(&canon) && !seen.contains(&canon) {
                    if let Ok(mt) = canon.metadata().and_then(|m| m.modified()) {
                        if mt + Duration::from_secs(1) >= turn_started {
                            fresh.push((mt, canon));
                        }
                    }
                }
            }
        }
        fresh.sort_by_key(|(mt, _)| *mt);
        for (_, p) in fresh {
            if seen.insert(p.clone()) {
                found.push(p);
                if found.len() >= max_files {
                    break;
                }
            }
        }
    }

    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockEncrypt;

    fn encrypt_wecom_aes_cbc_test(plain: &[u8], key: &[u8; 32], block_pad: usize) -> Vec<u8> {
        let pad_len = block_pad - (plain.len() % block_pad);
        let mut padded = plain.to_vec();
        padded.extend(std::iter::repeat_n(pad_len as u8, pad_len));
        let cipher = Aes256::new(GenericArray::from_slice(key));
        let mut prev = [0u8; 16];
        prev.copy_from_slice(&key[..16]);
        let mut out = Vec::with_capacity(padded.len());
        for chunk in padded.chunks_exact(16) {
            let mut xored = [0u8; 16];
            for i in 0..16 {
                xored[i] = chunk[i] ^ prev[i];
            }
            let mut block = GenericArray::clone_from_slice(&xored);
            cipher.encrypt_block(&mut block);
            prev.copy_from_slice(&block);
            out.extend_from_slice(&block);
        }
        out
    }

    #[test]
    fn md5_matches_rfc1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            md5_hex(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
            "d174ab98d277d9f5a5611c2c9f419d9f"
        );
    }

    #[test]
    fn aes_cbc_decrypt_roundtrip_16_and_32_byte_pkcs7() {
        let key = [0x42u8; 32];
        let aeskey_no_pad = BASE64.encode(key).trim_end_matches('=').to_owned();
        let payload = b"Hello WeCom Excel Quote \xE6\x8A\xA5\xE4\xBB\xB7\xE5\x8D\x95 1234567890!";

        for pad_size in [16usize, 32usize] {
            let ct = encrypt_wecom_aes_cbc_test(payload, &key, pad_size);
            let dec = decrypt_wecom_aes_cbc(&ct, &aeskey_no_pad).expect("decrypt");
            assert_eq!(dec, payload);
        }
    }

    #[test]
    fn parse_content_disposition_handles_utf8_and_ascii() {
        assert_eq!(
            parse_content_disposition_filename(
                "attachment; filename=\"fallback.xlsx\"; filename*=UTF-8''%E6%8A%A5%E4%BB%B7%E5%8D%95.xlsx"
            )
            .as_deref(),
            Some("报价单.xlsx")
        );
        assert_eq!(
            parse_content_disposition_filename("attachment; filename=\"quote_2026.pdf\"").as_deref(),
            Some("quote_2026.pdf")
        );
    }

    #[test]
    fn discover_deliverables_finds_exported_xlsx() {
        let tmp = tempfile::tempdir().unwrap();
        let exports = tmp.path().join("exports");
        std::fs::create_dir_all(&exports).unwrap();
        let before = SystemTime::now() - Duration::from_secs(2);
        let f = exports.join("报价单_对外.xlsx");
        std::fs::write(&f, b"PK\x03\x04xl/workbook.xml").unwrap();

        let hits = discover_turn_deliverable_files(
            "已导出报价单：`exports/报价单_对外.xlsx`",
            tmp.path(),
            before,
            5,
        );
        assert_eq!(hits.len(), 1);
        assert!(hits[0].ends_with("报价单_对外.xlsx"));
    }
}
