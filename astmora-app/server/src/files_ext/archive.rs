use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Component, Path, PathBuf},
};

use flate2::read::{DeflateDecoder, GzDecoder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::domain::atomic_write_bytes;

const MAX_ARCHIVE_ENTRIES: usize = 5_000;
const MAX_EXTRACT_TOTAL_BYTES: u64 = 200 * 1024 * 1024;
const MAX_SINGLE_ENTRY_READ: usize = 4 * 1024 * 1024;
const MAX_SINGLE_EXTRACT_ENTRY: usize = 64 * 1024 * 1024;
const MAX_ZIP_COMPRESSED_READ: u64 = 64 * 1024 * 1024;
const MAX_TAR_STREAM_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TAR_LONGNAME_BYTES: u64 = 64 * 1024;
const MAX_XMIND_DEPTH: usize = 64;
const PROGRESSIVE_ALLOC_CAP: usize = 64 * 1024;
const MAX_XLSX_ROWS: usize = 200;
const MAX_XLSX_COLS: usize = 50;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArchiveEntryInfo {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub compressed_size: u64,
}

#[derive(Clone, Debug)]
struct ZipCdEntry {
    path: String,
    is_dir: bool,
    method: u16,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

fn read_u16_le(buf: &[u8], off: usize) -> Option<u16> {
    let slice = buf.get(off..off + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(buf: &[u8], off: usize) -> Option<u32> {
    let slice = buf.get(off..off + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn sanitize_archive_rel(raw: &str) -> Result<String, String> {
    let cleaned = raw.trim().replace('\\', "/");
    if cleaned.contains('\0') {
        return Err("archive entry contains NUL byte".into());
    }
    if cleaned.starts_with('/') || (cleaned.len() >= 2 && cleaned.as_bytes()[1] == b':') {
        return Err(format!("unsafe archive path: {raw}"));
    }
    let mut parts = Vec::new();
    for comp in Path::new(&cleaned).components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.is_empty() {
                    continue;
                }
                parts.push(s.into_owned());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("path traversal in archive entry: {raw}"));
            }
        }
    }
    Ok(parts.join("/"))
}

fn parse_zip_central_directory(file: &mut File) -> Result<Vec<ZipCdEntry>, String> {
    let file_len = file.metadata().map_err(|e| e.to_string())?.len();
    if file_len < 22 {
        return Err("not a valid zip file (too small)".into());
    }
    let tail_len = file_len.min(65_557) as usize;
    file.seek(SeekFrom::End(-(tail_len as i64)))
        .map_err(|e| e.to_string())?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail).map_err(|e| e.to_string())?;

    let mut eocd_idx = None;
    for i in (0..=tail_len.saturating_sub(22)).rev() {
        if tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06] {
            let comment_len = read_u16_le(&tail, i + 20).unwrap_or(0) as usize;
            if i + 22 + comment_len <= tail_len {
                eocd_idx = Some(i);
                break;
            }
        }
    }
    let eocd_off = eocd_idx.ok_or_else(|| "zip EOCD signature not found".to_owned())?;
    let total_entries = read_u16_le(&tail, eocd_off + 10).unwrap_or(0) as usize;
    let cd_size = read_u32_le(&tail, eocd_off + 12).unwrap_or(0) as u64;
    let cd_offset = read_u32_le(&tail, eocd_off + 16).unwrap_or(0) as u64;

    if cd_offset + cd_size > file_len {
        return Err("zip central directory out of bounds".into());
    }
    if cd_size > 32 * 1024 * 1024 {
        return Err("zip central directory too large".into());
    }

    file.seek(SeekFrom::Start(cd_offset))
        .map_err(|e| e.to_string())?;
    let mut cd = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd).map_err(|e| e.to_string())?;

    let mut pos = 0usize;
    let mut entries = Vec::with_capacity(total_entries.min(MAX_ARCHIVE_ENTRIES));
    while pos + 46 <= cd.len() && entries.len() < MAX_ARCHIVE_ENTRIES {
        if cd[pos..pos + 4] != [0x50, 0x4b, 0x01, 0x02] {
            break;
        }
        let method = read_u16_le(&cd, pos + 10).unwrap_or(0);
        let compressed_size = read_u32_le(&cd, pos + 20).unwrap_or(0) as u64;
        let uncompressed_size = read_u32_le(&cd, pos + 24).unwrap_or(0) as u64;
        let name_len = read_u16_le(&cd, pos + 28).unwrap_or(0) as usize;
        let extra_len = read_u16_le(&cd, pos + 30).unwrap_or(0) as usize;
        let comment_len = read_u16_le(&cd, pos + 32).unwrap_or(0) as usize;
        let local_header_offset = read_u32_le(&cd, pos + 42).unwrap_or(0) as u64;

        let name_start = pos + 46;
        let name_end = name_start + name_len;
        if name_end > cd.len() {
            break;
        }
        let raw_name = String::from_utf8_lossy(&cd[name_start..name_end]).into_owned();
        let is_dir = raw_name.ends_with('/') || raw_name.ends_with('\\');
        if let Ok(clean_path) = sanitize_archive_rel(&raw_name) {
            if !clean_path.is_empty() {
                entries.push(ZipCdEntry {
                    path: clean_path,
                    is_dir,
                    method,
                    compressed_size,
                    uncompressed_size,
                    local_header_offset,
                });
            }
        }
        pos = name_end + extra_len + comment_len;
    }

    Ok(entries)
}

fn read_zip_entry_bytes(
    file: &mut File,
    entry: &ZipCdEntry,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if entry.is_dir {
        return Ok(Vec::new());
    }
    if entry.uncompressed_size > max_bytes as u64 {
        return Err(format!("archive entry '{}' exceeds size limit", entry.path));
    }
    if entry.compressed_size > MAX_ZIP_COMPRESSED_READ {
        return Err(format!(
            "archive entry '{}' compressed size exceeds limit",
            entry.path
        ));
    }
    // Store mode has no decompression stage: the compressed bytes *are* the output.
    if entry.method == 0 && entry.compressed_size > max_bytes as u64 {
        return Err(format!(
            "archive entry '{}' stored size exceeds size limit",
            entry.path
        ));
    }
    let file_len = file.metadata().map_err(|e| e.to_string())?.len();
    if entry
        .local_header_offset
        .checked_add(30)
        .map_or(true, |v| v > file_len)
    {
        return Err("zip local header offset out of bounds".into());
    }
    file.seek(SeekFrom::Start(entry.local_header_offset))
        .map_err(|e| e.to_string())?;
    let mut lfh = [0u8; 30];
    file.read_exact(&mut lfh).map_err(|e| e.to_string())?;
    if lfh[0..4] != [0x50, 0x4b, 0x03, 0x04] {
        return Err("invalid zip local file header".into());
    }
    let name_len = read_u16_le(&lfh, 26).unwrap_or(0) as u64;
    let extra_len = read_u16_le(&lfh, 28).unwrap_or(0) as u64;
    let data_offset = entry
        .local_header_offset
        .checked_add(30)
        .and_then(|v| v.checked_add(name_len))
        .and_then(|v| v.checked_add(extra_len))
        .ok_or_else(|| "zip entry data offset overflow".to_owned())?;
    let data_end = data_offset
        .checked_add(entry.compressed_size)
        .ok_or_else(|| "zip entry data range overflow".to_owned())?;
    if data_end > file_len {
        return Err("zip entry data out of bounds".into());
    }
    file.seek(SeekFrom::Start(data_offset))
        .map_err(|e| e.to_string())?;

    let mut comp_buf = vec![0u8; entry.compressed_size as usize];
    file.read_exact(&mut comp_buf).map_err(|e| e.to_string())?;

    match entry.method {
        0 => Ok(comp_buf),
        8 => {
            let mut dec = DeflateDecoder::new(&comp_buf[..]);
            let mut out = Vec::with_capacity(
                (entry.uncompressed_size as usize)
                    .min(max_bytes)
                    .min(PROGRESSIVE_ALLOC_CAP),
            );
            let mut limited = dec.by_ref().take((max_bytes as u64).saturating_add(1));
            limited.read_to_end(&mut out).map_err(|e| e.to_string())?;
            if out.len() > max_bytes {
                return Err(format!(
                    "archive entry '{}' exceeded max decompressed size",
                    entry.path
                ));
            }
            Ok(out)
        }
        other => Err(format!("unsupported zip compression method {other}")),
    }
}

fn is_tar_gz_path(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    lower.ends_with(".tar.gz") || lower.ends_with(".tgz")
}

fn is_tar_path(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    lower.ends_with(".tar") || is_tar_gz_path(path)
}

fn parse_tar_octal(slice: &[u8]) -> u64 {
    let s = String::from_utf8_lossy(slice);
    let trimmed = s.trim_matches(|c: char| c == '\0' || c.is_ascii_whitespace());
    u64::from_str_radix(trimmed, 8).unwrap_or(0)
}

/// Hard-bounded reader: refuses to hand out more than `max_bytes`, so a gzip bomb
/// cannot spin the tar parser forever on an endless decompressed stream.
struct BoundedTarReader<R> {
    inner: R,
    remaining: u64,
}

impl<R: Read> BoundedTarReader<R> {
    fn new(inner: R, max_bytes: u64) -> Self {
        Self {
            inner,
            remaining: max_bytes,
        }
    }
}

impl<R: Read> Read for BoundedTarReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "tar stream exceeded maximum decompressed byte limit",
            ));
        }
        let cap = buf
            .len()
            .min(self.remaining.min(usize::MAX as u64) as usize);
        let n = self.inner.read(&mut buf[..cap])?;
        self.remaining = self.remaining.saturating_sub(n as u64);
        Ok(n)
    }
}

fn read_tar_blocks<R: Read>(
    reader: R,
    on_entry: impl FnMut(&str, bool, u64, &mut dyn Read) -> Result<bool, String>,
) -> Result<(), String> {
    read_tar_blocks_with_limit(reader, MAX_TAR_STREAM_BYTES, on_entry)
}

fn read_tar_blocks_with_limit<R: Read>(
    reader: R,
    max_stream_bytes: u64,
    mut on_entry: impl FnMut(&str, bool, u64, &mut dyn Read) -> Result<bool, String>,
) -> Result<(), String> {
    let mut reader = BoundedTarReader::new(reader, max_stream_bytes);
    let mut header = [0u8; 512];
    let mut long_name_override: Option<String> = None;
    let mut count = 0usize;

    while count < MAX_ARCHIVE_ENTRIES {
        let mut read = 0usize;
        while read < 512 {
            let n = reader
                .read(&mut header[read..])
                .map_err(|e| e.to_string())?;
            if n == 0 {
                return Ok(());
            }
            read += n;
        }
        if header.iter().all(|&b| b == 0) {
            return Ok(());
        }

        let size = parse_tar_octal(&header[124..136]);
        let typeflag = header[156];
        let name_raw =
            String::from_utf8_lossy(header[0..100].split(|&b| b == 0).next().unwrap_or(&[]))
                .into_owned();
        // Only a real ustar header carries a meaningful `prefix` field; anything else
        // must not have arbitrary bytes spliced into the entry path.
        let prefix_raw = if &header[257..262] == b"ustar" {
            String::from_utf8_lossy(header[345..500].split(|&b| b == 0).next().unwrap_or(&[]))
                .into_owned()
        } else {
            String::new()
        };
        let full_name = if let Some(ov) = long_name_override.take() {
            ov
        } else if prefix_raw.is_empty() {
            name_raw
        } else {
            format!("{prefix_raw}/{name_raw}")
        };

        let padded = size
            .checked_add(511)
            .map(|v| (v / 512) * 512)
            .ok_or_else(|| "tar entry size overflow".to_owned())?;
        if typeflag == b'L' {
            // GNU longname
            if size > MAX_TAR_LONGNAME_BYTES {
                return Err("tar long name entry too large".into());
            }
            let to_read = size as usize;
            let mut buf = vec![0u8; to_read];
            reader.read_exact(&mut buf).map_err(|e| e.to_string())?;
            let skip = padded - to_read as u64;
            if skip > 0 {
                std::io::copy(&mut reader.by_ref().take(skip), &mut std::io::sink())
                    .map_err(|e| e.to_string())?;
            }
            long_name_override = Some(
                String::from_utf8_lossy(buf.split(|&b| b == 0).next().unwrap_or(&[])).into_owned(),
            );
            continue;
        }

        let is_dir = typeflag == b'5' || full_name.ends_with('/');
        let mut entry_reader = reader.by_ref().take(size);
        let should_continue = if let Ok(clean) = sanitize_archive_rel(&full_name) {
            if !clean.is_empty() && (typeflag == 0 || typeflag == b'0' || typeflag == b'5') {
                count += 1;
                on_entry(&clean, is_dir, size, &mut entry_reader)?
            } else {
                true
            }
        } else {
            true
        };
        // Drain remaining entry bytes + padding
        std::io::copy(&mut entry_reader, &mut std::io::sink()).map_err(|e| e.to_string())?;
        let pad_rem = padded.saturating_sub(size);
        if pad_rem > 0 {
            std::io::copy(&mut reader.by_ref().take(pad_rem), &mut std::io::sink())
                .map_err(|e| e.to_string())?;
        }
        if !should_continue {
            break;
        }
    }
    Ok(())
}

pub fn list_archive_entries(path: &Path) -> Result<Vec<ArchiveEntryInfo>, String> {
    if is_tar_path(path) {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let mut collect =
            |clean: &str, is_dir: bool, size: u64, _r: &mut dyn Read| -> Result<bool, String> {
                let name = clean.rsplit('/').next().unwrap_or(clean).to_owned();
                out.push(ArchiveEntryInfo {
                    path: clean.to_owned(),
                    name,
                    is_dir,
                    size,
                    compressed_size: size,
                });
                Ok(true)
            };
        if is_tar_gz_path(path) {
            read_tar_blocks(GzDecoder::new(file), &mut collect)?;
        } else {
            read_tar_blocks(file, &mut collect)?;
        }
        return Ok(out);
    }

    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let entries = parse_zip_central_directory(&mut file)?;
    Ok(entries
        .into_iter()
        .map(|e| {
            let name = e.path.rsplit('/').next().unwrap_or(&e.path).to_owned();
            ArchiveEntryInfo {
                path: e.path,
                name,
                is_dir: e.is_dir,
                size: e.uncompressed_size,
                compressed_size: e.compressed_size,
            }
        })
        .collect())
}

pub fn read_archive_entry(
    path: &Path,
    inner_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let target = sanitize_archive_rel(inner_path)?;
    let cap = max_bytes.min(MAX_SINGLE_ENTRY_READ);
    if is_tar_path(path) {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let mut found: Option<Vec<u8>> = None;
        let mut finder =
            |clean: &str, is_dir: bool, size: u64, r: &mut dyn Read| -> Result<bool, String> {
                if clean == target {
                    if is_dir {
                        return Err("entry is a directory".into());
                    }
                    if size > cap as u64 {
                        return Err("archive entry too large to preview".into());
                    }
                    let mut buf = Vec::with_capacity((size as usize).min(PROGRESSIVE_ALLOC_CAP));
                    r.read_to_end(&mut buf).map_err(|e| e.to_string())?;
                    found = Some(buf);
                    return Ok(false);
                }
                Ok(true)
            };
        if is_tar_gz_path(path) {
            read_tar_blocks(GzDecoder::new(file), &mut finder)?;
        } else {
            read_tar_blocks(file, &mut finder)?;
        }
        return found.ok_or_else(|| "archive entry not found".to_owned());
    }

    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let entries = parse_zip_central_directory(&mut file)?;
    let entry = entries
        .into_iter()
        .find(|e| e.path == target)
        .ok_or_else(|| "archive entry not found".to_owned())?;
    read_zip_entry_bytes(&mut file, &entry, cap)
}

pub fn extract_archive_to_dir(
    archive_path: &Path,
    dest_root: &Path,
    only_entries: Option<&[String]>,
) -> Result<usize, String> {
    extract_archive_to_dir_with_limits(
        archive_path,
        dest_root,
        only_entries,
        MAX_EXTRACT_TOTAL_BYTES,
    )
}

/// Walks every path component and refuses symlinked parents / symlinked leaves,
/// non-directory intermediates and file-over-directory overwrites.
fn resolve_safe_extract_path(
    canonical_dest: &Path,
    clean_rel: &str,
    is_dir: bool,
) -> Result<PathBuf, String> {
    let segments: Vec<&str> = clean_rel.split('/').filter(|s| !s.is_empty()).collect();
    let total = segments.len();
    let mut cursor = canonical_dest.to_path_buf();
    for (idx, seg) in segments.iter().enumerate() {
        let mut comps = Path::new(seg).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => {}
            _ => return Err(format!("unsafe extraction path component: {seg}")),
        }
        let next = cursor.join(seg);
        let is_last = idx + 1 == total;
        match std::fs::symlink_metadata(&next) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err("symlink component in extraction path".into());
                }
                if !is_last {
                    if !meta.is_dir() {
                        return Err("non-directory component in extraction path".into());
                    }
                } else if !is_dir && meta.is_dir() {
                    return Err("refusing to overwrite directory with file".into());
                }
            }
            Err(_) => {
                if !is_last {
                    std::fs::create_dir_all(&next).map_err(|e| e.to_string())?;
                }
            }
        }
        cursor = next;
    }
    let parent = cursor
        .parent()
        .ok_or_else(|| "invalid extraction path".to_owned())?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let canonical_parent = parent.canonicalize().map_err(|e| e.to_string())?;
    if !canonical_parent.starts_with(canonical_dest) {
        return Err("archive path escaped destination".into());
    }
    Ok(cursor)
}

fn extract_archive_to_dir_with_limits(
    archive_path: &Path,
    dest_root: &Path,
    only_entries: Option<&[String]>,
    max_total_bytes: u64,
) -> Result<usize, String> {
    std::fs::create_dir_all(dest_root).map_err(|e| e.to_string())?;
    let canonical_dest = dest_root.canonicalize().map_err(|e| e.to_string())?;
    // Fail-closed: an illegal filter path is a caller bug / attack, never a silent no-op.
    let filter_set: Option<Vec<String>> = match only_entries {
        None => None,
        Some(list) => {
            let mut sel = Vec::with_capacity(list.len());
            for p in list {
                sel.push(sanitize_archive_rel(p)?);
            }
            Some(sel)
        }
    };
    let should_extract = |clean: &str| -> bool {
        match &filter_set {
            None => true,
            Some(sel) => sel
                .iter()
                .any(|s| clean == s || clean.starts_with(&format!("{s}/"))),
        }
    };

    let mut total_written = 0u64;
    let mut extracted = 0usize;

    if is_tar_path(archive_path) {
        let file = File::open(archive_path).map_err(|e| e.to_string())?;
        let mut handler =
            |clean: &str, is_dir: bool, size: u64, r: &mut dyn Read| -> Result<bool, String> {
                if !should_extract(clean) {
                    return Ok(true);
                }
                if extracted >= MAX_ARCHIVE_ENTRIES {
                    return Err("archive exceeds max extracted entries limit".into());
                }
                let out_path = resolve_safe_extract_path(&canonical_dest, clean, is_dir)?;
                if is_dir {
                    std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
                    return Ok(true);
                }
                let remaining = max_total_bytes.saturating_sub(total_written);
                if size > MAX_SINGLE_EXTRACT_ENTRY as u64 || size > remaining {
                    return Err("archive exceeds max extracted size limit".into());
                }
                let mut buf = Vec::with_capacity((size as usize).min(PROGRESSIVE_ALLOC_CAP));
                r.read_to_end(&mut buf).map_err(|e| e.to_string())?;
                if buf.len() as u64 > MAX_SINGLE_EXTRACT_ENTRY as u64
                    || total_written.saturating_add(buf.len() as u64) > max_total_bytes
                {
                    return Err("archive exceeds max extracted size limit".into());
                }
                total_written = total_written.saturating_add(buf.len() as u64);
                atomic_write_bytes(&out_path, &buf).map_err(|e| e.to_string())?;
                extracted += 1;
                Ok(true)
            };
        if is_tar_gz_path(archive_path) {
            read_tar_blocks(GzDecoder::new(file), &mut handler)?;
        } else {
            read_tar_blocks(file, &mut handler)?;
        }
        return Ok(extracted);
    }

    let mut file = File::open(archive_path).map_err(|e| e.to_string())?;
    let entries = parse_zip_central_directory(&mut file)?;
    for entry in entries {
        if !should_extract(&entry.path) {
            continue;
        }
        if extracted >= MAX_ARCHIVE_ENTRIES {
            return Err("archive exceeds max extracted entries limit".into());
        }
        let out_path = resolve_safe_extract_path(&canonical_dest, &entry.path, entry.is_dir)?;
        if entry.is_dir {
            std::fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
            continue;
        }
        let remaining = max_total_bytes.saturating_sub(total_written);
        let entry_cap = (MAX_SINGLE_EXTRACT_ENTRY as u64).min(remaining) as usize;
        let bytes = read_zip_entry_bytes(&mut file, &entry, entry_cap)?;
        if total_written.saturating_add(bytes.len() as u64) > max_total_bytes {
            return Err("archive exceeds max extracted size limit".into());
        }
        total_written = total_written.saturating_add(bytes.len() as u64);
        atomic_write_bytes(&out_path, &bytes).map_err(|e| e.to_string())?;
        extracted += 1;
    }
    Ok(extracted)
}

// ============================================================================
// Pure-Rust Office (.docx / .xlsx / .pptx) & .xmind Structured Preview
// ============================================================================

fn decode_xml_entities(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(idx) = rest.find('&') {
        out.push_str(&rest[..idx]);
        rest = &rest[idx..];
        if let Some(semi) = rest.find(';') {
            let ent = &rest[1..semi];
            match ent {
                "amp" => out.push('&'),
                "lt" => out.push('<'),
                "gt" => out.push('>'),
                "quot" => out.push('"'),
                "apos" => out.push('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    if let Ok(code) = u32::from_str_radix(&ent[2..], 16) {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                }
                _ if ent.starts_with('#') => {
                    if let Ok(code) = ent[1..].parse::<u32>() {
                        if let Some(ch) = char::from_u32(code) {
                            out.push(ch);
                        }
                    }
                }
                _ => {
                    out.push('&');
                    out.push_str(ent);
                    out.push(';');
                }
            }
            rest = &rest[semi + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn extract_attr(attrs: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    if let Some(pos) = attrs.find(&needle) {
        let rest = &attrs[pos + needle.len()..];
        if let Some(end) = rest.find('"') {
            return Some(decode_xml_entities(&rest[..end]));
        }
    }
    let needle_sq = format!("{name}='");
    if let Some(pos) = attrs.find(&needle_sq) {
        let rest = &attrs[pos + needle_sq.len()..];
        if let Some(end) = rest.find('\'') {
            return Some(decode_xml_entities(&rest[..end]));
        }
    }
    None
}

fn strip_tags_collect_text(xml: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut buf = String::new();
    for ch in xml.chars() {
        match ch {
            '<' => {
                if !buf.is_empty() {
                    out.push_str(&decode_xml_entities(&buf));
                    buf.clear();
                }
                in_tag = true;
            }
            '>' => {
                in_tag = false;
            }
            _ => {
                if !in_tag {
                    buf.push(ch);
                }
            }
        }
    }
    if !buf.is_empty() {
        out.push_str(&decode_xml_entities(&buf));
    }
    out
}

fn find_tag_blocks<'a>(xml: &'a str, tag: &str) -> Vec<(&'a str, &'a str)> {
    let open_prefix = format!("<{tag}");
    let close_tag = format!("</{tag}>");
    let mut blocks = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_start) = xml[cursor..].find(&open_prefix) {
        let start = cursor + rel_start;
        let after_name = start + open_prefix.len();
        let Some(next_ch) = xml[after_name..].chars().next() else {
            break;
        };
        if next_ch != '>' && !next_ch.is_whitespace() && next_ch != '/' {
            cursor = after_name;
            continue;
        }
        let Some(gt_rel) = xml[after_name..].find('>') else {
            break;
        };
        let gt = after_name + gt_rel;
        let attrs = &xml[after_name..gt];
        if attrs.ends_with('/') {
            blocks.push((attrs.trim_end_matches('/'), ""));
            cursor = gt + 1;
            continue;
        }
        if let Some(end_rel) = xml[gt + 1..].find(&close_tag) {
            let end = gt + 1 + end_rel;
            blocks.push((attrs, &xml[gt + 1..end]));
            cursor = end + close_tag.len();
        } else {
            break;
        }
    }
    blocks
}

pub fn preview_office_file(path: &Path) -> Result<Value, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let cd = parse_zip_central_directory(&mut file)?;
    let read_opt = |f: &mut File, name: &str| -> Option<String> {
        let e = cd.iter().find(|x| x.path == name)?;
        let bytes = read_zip_entry_bytes(f, e, MAX_SINGLE_ENTRY_READ).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    };

    match ext.as_str() {
        "docx" => {
            let xml = read_opt(&mut file, "word/document.xml")
                .ok_or_else(|| "word/document.xml not found in docx".to_owned())?;
            let mut blocks = Vec::new();
            // Extract top-level tables and paragraphs in document order
            let body_xml = find_tag_blocks(&xml, "w:body")
                .into_iter()
                .next()
                .map(|(_, b)| b)
                .unwrap_or(xml.as_str());

            let mut pos = 0usize;
            while pos < body_xml.len() {
                let next_p = body_xml[pos..].find("<w:p").map(|i| pos + i);
                let next_t = body_xml[pos..].find("<w:tbl").map(|i| pos + i);
                match (next_p, next_t) {
                    (None, None) => break,
                    (Some(p_idx), t_opt) if t_opt.map_or(true, |t_idx| p_idx < t_idx) => {
                        let rest = &body_xml[p_idx..];
                        if let Some(end_rel) = rest.find("</w:p>") {
                            let p_xml = &rest[..end_rel + 6];
                            let style = find_tag_blocks(p_xml, "w:pStyle")
                                .into_iter()
                                .find_map(|(a, _)| extract_attr(a, "w:val"))
                                .unwrap_or_default();
                            let level =
                                if style.starts_with("Heading") || style.starts_with("heading") {
                                    style
                                        .chars()
                                        .last()
                                        .and_then(|c| c.to_digit(10))
                                        .unwrap_or(1)
                                } else if style == "Title" {
                                    1
                                } else {
                                    0
                                };
                            let text: String = find_tag_blocks(p_xml, "w:t")
                                .into_iter()
                                .map(|(_, t)| decode_xml_entities(t))
                                .collect();
                            let trimmed = text.trim();
                            if !trimmed.is_empty() {
                                blocks.push(json!({
                                    "type": if level > 0 { "heading" } else { "paragraph" },
                                    "level": level,
                                    "text": trimmed,
                                }));
                            }
                            pos = p_idx + end_rel + 6;
                        } else {
                            pos = p_idx + 4;
                        }
                    }
                    (_, Some(t_idx)) => {
                        let rest = &body_xml[t_idx..];
                        if let Some(end_rel) = rest.find("</w:tbl>") {
                            let t_xml = &rest[..end_rel + 8];
                            let mut rows = Vec::new();
                            for (_, tr_xml) in find_tag_blocks(t_xml, "w:tr") {
                                let mut row = Vec::new();
                                for (_, tc_xml) in find_tag_blocks(tr_xml, "w:tc") {
                                    let cell_txt: String = find_tag_blocks(tc_xml, "w:t")
                                        .into_iter()
                                        .map(|(_, t)| decode_xml_entities(t))
                                        .collect();
                                    row.push(cell_txt.trim().to_owned());
                                }
                                if !row.is_empty() {
                                    rows.push(row);
                                }
                            }
                            if !rows.is_empty() {
                                blocks.push(json!({
                                    "type": "table",
                                    "rows": rows,
                                }));
                            }
                            pos = t_idx + end_rel + 8;
                        } else {
                            pos = t_idx + 6;
                        }
                    }
                    _ => break,
                }
            }
            Ok(json!({
                "kind": "docx",
                "blocks": blocks,
            }))
        }
        "xlsx" => {
            let shared_strings: Vec<String> = read_opt(&mut file, "xl/sharedStrings.xml")
                .map(|sxml| {
                    find_tag_blocks(&sxml, "si")
                        .into_iter()
                        .map(|(_, body)| {
                            find_tag_blocks(body, "t")
                                .into_iter()
                                .map(|(_, t)| decode_xml_entities(t))
                                .collect::<String>()
                        })
                        .collect()
                })
                .unwrap_or_default();

            let mut rel_targets: HashMap<String, String> = HashMap::new();
            if let Some(rels_xml) = read_opt(&mut file, "xl/_rels/workbook.xml.rels") {
                for (attrs, _) in find_tag_blocks(&rels_xml, "Relationship") {
                    if let (Some(id), Some(target)) =
                        (extract_attr(attrs, "Id"), extract_attr(attrs, "Target"))
                    {
                        let norm = target.trim_start_matches('/');
                        let full = if norm.starts_with("xl/") {
                            norm.to_owned()
                        } else {
                            format!("xl/{norm}")
                        };
                        rel_targets.insert(id, full);
                    }
                }
            }

            let mut sheet_specs: Vec<(String, String)> = Vec::new();
            if let Some(wb_xml) = read_opt(&mut file, "xl/workbook.xml") {
                for (attrs, _) in find_tag_blocks(&wb_xml, "sheet") {
                    let name = extract_attr(attrs, "name").unwrap_or_else(|| "Sheet".into());
                    let rid = extract_attr(attrs, "r:id")
                        .or_else(|| extract_attr(attrs, "id"))
                        .unwrap_or_default();
                    if let Some(target) = rel_targets.get(&rid) {
                        sheet_specs.push((name, target.clone()));
                    }
                }
            }
            if sheet_specs.is_empty() {
                for e in &cd {
                    if e.path.starts_with("xl/worksheets/sheet") && e.path.ends_with(".xml") {
                        let name = e
                            .path
                            .rsplit('/')
                            .next()
                            .unwrap_or("Sheet")
                            .trim_end_matches(".xml")
                            .to_owned();
                        sheet_specs.push((name, e.path.clone()));
                    }
                }
            }

            let mut sheets = Vec::new();
            for (sheet_name, target_path) in sheet_specs {
                let Some(sxml) = read_opt(&mut file, &target_path) else {
                    continue;
                };
                let all_rows = find_tag_blocks(&sxml, "row");
                let total_rows = all_rows.len();
                let truncated = total_rows > MAX_XLSX_ROWS;
                let mut grid: Vec<Vec<String>> = Vec::new();
                let mut max_col = 0usize;

                for (_, row_xml) in all_rows.into_iter().take(MAX_XLSX_ROWS) {
                    let mut row_cells: Vec<String> = Vec::new();
                    for (c_attrs, c_body) in find_tag_blocks(row_xml, "c") {
                        let col_idx = extract_attr(c_attrs, "r")
                            .map(|r| col_ref_to_index(&r))
                            .unwrap_or(row_cells.len());
                        if col_idx >= MAX_XLSX_COLS {
                            continue;
                        }
                        let c_type = extract_attr(c_attrs, "t").unwrap_or_default();
                        let val = if c_type == "inlineStr" {
                            find_tag_blocks(c_body, "t")
                                .into_iter()
                                .map(|(_, t)| decode_xml_entities(t))
                                .collect()
                        } else {
                            let raw_v = find_tag_blocks(c_body, "v")
                                .into_iter()
                                .next()
                                .map(|(_, v)| decode_xml_entities(v))
                                .unwrap_or_default();
                            if c_type == "s" {
                                raw_v
                                    .trim()
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|idx| shared_strings.get(idx))
                                    .cloned()
                                    .unwrap_or(raw_v)
                            } else if c_type == "b" {
                                if raw_v.trim() == "1" {
                                    "TRUE".to_owned()
                                } else {
                                    "FALSE".to_owned()
                                }
                            } else {
                                raw_v
                            }
                        };
                        while row_cells.len() <= col_idx {
                            row_cells.push(String::new());
                        }
                        row_cells[col_idx] = val;
                        max_col = max_col.max(row_cells.len());
                    }
                    grid.push(row_cells);
                }
                for row in &mut grid {
                    row.resize(max_col, String::new());
                }
                sheets.push(json!({
                    "name": sheet_name,
                    "rows": grid,
                    "total_rows": total_rows,
                    "truncated": truncated,
                }));
            }
            Ok(json!({
                "kind": "xlsx",
                "sheets": sheets,
            }))
        }
        "pptx" => {
            let mut slide_paths: Vec<(usize, String)> = cd
                .iter()
                .filter_map(|e| {
                    let rest = e.path.strip_prefix("ppt/slides/slide")?;
                    let num_str = rest.strip_suffix(".xml")?;
                    let num = num_str.parse::<usize>().ok()?;
                    Some((num, e.path.clone()))
                })
                .collect();
            slide_paths.sort_by_key(|(n, _)| *n);

            let mut slides = Vec::new();
            for (idx, spath) in slide_paths {
                let Some(sxml) = read_opt(&mut file, &spath) else {
                    continue;
                };
                let mut lines = Vec::new();
                for (_, p_xml) in find_tag_blocks(&sxml, "a:p") {
                    let line: String = find_tag_blocks(p_xml, "a:t")
                        .into_iter()
                        .map(|(_, t)| decode_xml_entities(t))
                        .collect();
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        lines.push(trimmed.to_owned());
                    }
                }
                let title = lines
                    .first()
                    .cloned()
                    .unwrap_or_else(|| format!("Slide {idx}"));
                let body = if lines.len() > 1 {
                    lines[1..].to_vec()
                } else {
                    Vec::new()
                };
                slides.push(json!({
                    "index": idx,
                    "title": title,
                    "bullets": body,
                }));
            }
            Ok(json!({
                "kind": "pptx",
                "slides": slides,
            }))
        }
        "xmind" => {
            if let Some(cjson) = read_opt(&mut file, "content.json") {
                if let Ok(parsed) = serde_json::from_str::<Value>(&cjson) {
                    let sheet = parsed
                        .as_array()
                        .and_then(|arr| arr.first())
                        .cloned()
                        .unwrap_or(parsed);
                    let root_topic = sheet.get("rootTopic").cloned().unwrap_or(sheet);
                    let normalized = normalize_xmind_json_topic(&root_topic);
                    return Ok(json!({
                        "kind": "xmind",
                        "root": normalized,
                    }));
                }
            }
            if let Some(cxml) = read_opt(&mut file, "content.xml") {
                let title = find_tag_blocks(&cxml, "title")
                    .into_iter()
                    .next()
                    .map(|(_, t)| strip_tags_collect_text(t))
                    .unwrap_or_else(|| "XMind".into());
                return Ok(json!({
                    "kind": "xmind",
                    "root": { "id": "root", "title": title, "children": [] },
                }));
            }
            Err("unsupported xmind content".into())
        }
        _ => Err(format!("unsupported office preview format: .{ext}")),
    }
}

fn col_ref_to_index(cell_ref: &str) -> usize {
    let mut col = 0usize;
    for b in cell_ref.bytes() {
        if b.is_ascii_alphabetic() {
            let up = b.to_ascii_uppercase();
            let digit = (up - b'A') as usize + 1;
            col = match col.checked_mul(26).and_then(|v| v.checked_add(digit)) {
                Some(v) => v,
                None => return usize::MAX,
            };
        } else {
            break;
        }
    }
    col.saturating_sub(1)
}

fn normalize_xmind_json_topic(node: &Value) -> Value {
    normalize_xmind_json_topic_depth(node, 0)
}

fn normalize_xmind_json_topic_depth(node: &Value, depth: usize) -> Value {
    let id = node
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("node")
        .to_owned();
    let title = node
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("主题")
        .to_owned();
    let children: Vec<Value> = if depth >= MAX_XMIND_DEPTH {
        Vec::new()
    } else {
        // Borrowed walk (no subtree clone) so a deeply nested document cannot blow the stack.
        match node
            .get("children")
            .and_then(|c| c.get("attached"))
            .and_then(Value::as_array)
        {
            Some(attached) => attached
                .iter()
                .map(|c| normalize_xmind_json_topic_depth(c, depth + 1))
                .collect(),
            None => Vec::new(),
        }
    };
    json!({
        "id": id,
        "title": title,
        "children": children,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::{DeflateEncoder, GzEncoder};
    use std::io::Write;
    use std::os::unix::fs::symlink;

    struct TestZipEntry {
        name: &'static str,
        method: u16,
        data: Vec<u8>,
        cd_compressed: Option<u32>,
        cd_uncompressed: Option<u32>,
    }

    fn deflate(data: &[u8]) -> Vec<u8> {
        let mut enc = DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut enc = GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn build_test_zip(entries: &[TestZipEntry]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        let mut cd: Vec<u8> = Vec::new();
        for e in entries {
            let lho = out.len() as u32;
            out.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&e.method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(e.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(e.name.as_bytes());
            out.extend_from_slice(&e.data);

            cd.extend_from_slice(&[0x50, 0x4b, 0x01, 0x02]);
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&e.method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&e.cd_compressed.unwrap_or(e.data.len() as u32).to_le_bytes());
            cd.extend_from_slice(
                &e.cd_uncompressed
                    .unwrap_or(e.data.len() as u32)
                    .to_le_bytes(),
            );
            cd.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&lho.to_le_bytes());
            cd.extend_from_slice(e.name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        let cd_size = cd.len() as u32;
        out.extend_from_slice(&cd);
        out.extend_from_slice(&[0x50, 0x4b, 0x05, 0x06]);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn tar_header(name: &str, size: u64, typeflag: u8, ustar: bool, prefix: &str) -> [u8; 512] {
        let mut h = [0u8; 512];
        let nb = name.as_bytes();
        h[..nb.len()].copy_from_slice(nb);
        h[100..107].copy_from_slice(b"0000644");
        h[108..115].copy_from_slice(b"0000000");
        h[116..123].copy_from_slice(b"0000000");
        let size_str = format!("{size:012o}");
        h[124..136].copy_from_slice(size_str.as_bytes());
        h[136..148].copy_from_slice(b"00000000000 ");
        h[148..156].copy_from_slice(b"        ");
        h[156] = typeflag;
        if ustar {
            h[257..262].copy_from_slice(b"ustar");
            h[263..265].copy_from_slice(b"00");
        }
        let pb = prefix.as_bytes();
        h[345..345 + pb.len()].copy_from_slice(pb);
        h
    }

    fn push_tar_entry(
        out: &mut Vec<u8>,
        name: &str,
        typeflag: u8,
        ustar: bool,
        prefix: &str,
        body: &[u8],
        declared_size: Option<u64>,
    ) {
        let size = declared_size.unwrap_or(body.len() as u64);
        out.extend_from_slice(&tar_header(name, size, typeflag, ustar, prefix));
        out.extend_from_slice(body);
        let pad = (512 - body.len() % 512) % 512;
        out.extend(std::iter::repeat(0u8).take(pad));
    }

    fn count_files(root: &Path) -> usize {
        let mut n = 0usize;
        if let Ok(rd) = std::fs::read_dir(root) {
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    n += count_files(&p);
                } else {
                    n += 1;
                }
            }
        }
        n
    }

    #[test]
    fn zip_forged_compressed_size_and_store_oversize_are_rejected_without_oom() {
        let dir = tempfile::tempdir().unwrap();

        // (1) central directory claims a 4 GiB compressed payload for a tiny file.
        let forged = build_test_zip(&[TestZipEntry {
            name: "a.txt",
            method: 0,
            data: b"hi".to_vec(),
            cd_compressed: Some(u32::MAX),
            cd_uncompressed: Some(2),
        }]);
        let p1 = dir.path().join("forged.zip");
        std::fs::write(&p1, &forged).unwrap();
        let err = read_archive_entry(&p1, "a.txt", 64).unwrap_err();
        assert!(err.contains("compressed size exceeds limit"), "got: {err}");

        // (2) Store method: declared uncompressed_size lies low, real bytes exceed max_bytes.
        let stored = build_test_zip(&[TestZipEntry {
            name: "b.bin",
            method: 0,
            data: vec![b'A'; 2048],
            cd_compressed: Some(2048),
            cd_uncompressed: Some(4),
        }]);
        let p2 = dir.path().join("stored.zip");
        std::fs::write(&p2, &stored).unwrap();
        let err = read_archive_entry(&p2, "b.bin", 64).unwrap_err();
        assert!(err.contains("stored size exceeds size limit"), "got: {err}");

        // (3) data range beyond EOF must be refused before any allocation.
        let oob = build_test_zip(&[TestZipEntry {
            name: "c.bin",
            method: 8,
            data: deflate(b"hello"),
            cd_compressed: Some(1024 * 1024),
            cd_uncompressed: Some(5),
        }]);
        let p3 = dir.path().join("oob.zip");
        std::fs::write(&p3, &oob).unwrap();
        let err = read_archive_entry(&p3, "c.bin", 1024).unwrap_err();
        assert!(err.contains("out of bounds"), "got: {err}");
    }

    #[test]
    fn zip_extract_enforces_real_decompressed_budget_even_with_forged_header_size() {
        let dir = tempfile::tempdir().unwrap();
        let payload = vec![b'Z'; 4096];
        let entries: Vec<TestZipEntry> = (0..3)
            .map(|i| TestZipEntry {
                name: match i {
                    0 => "e0.bin",
                    1 => "e1.bin",
                    _ => "e2.bin",
                },
                method: 8,
                data: deflate(&payload),
                cd_compressed: None,
                // forged: header claims 1 byte, real payload is 4096 bytes
                cd_uncompressed: Some(1),
            })
            .collect();
        let zip = build_test_zip(&entries);
        let zp = dir.path().join("budget.zip");
        std::fs::write(&zp, &zip).unwrap();
        let dest = dir.path().join("out");

        let res = extract_archive_to_dir_with_limits(&zp, &dest, None, 8192);
        assert!(res.is_err(), "real decompressed bytes must hit the budget");
        // 2 * 4096 == 8192 bytes fit exactly; the third entry must be refused.
        assert_eq!(count_files(&dest), 2);
    }

    #[test]
    fn tar_extract_blocks_symlink_parent_escape_and_rejects_bad_only_entries() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let dest = dir.path().join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        symlink(&outside, dest.join("escape")).unwrap();

        let mut tar = Vec::new();
        push_tar_entry(&mut tar, "escape/pwn.txt", b'0', true, "", b"owned", None);
        let tp = dir.path().join("evil.tar");
        std::fs::write(&tp, &tar).unwrap();

        let err = extract_archive_to_dir(&tp, &dest, None).unwrap_err();
        assert!(err.contains("symlink component"), "got: {err}");
        assert!(!outside.join("pwn.txt").exists());

        // fail-closed only_entries
        let bad = vec!["../evil".to_owned()];
        let err = extract_archive_to_dir(&tp, &dest, Some(&bad)).unwrap_err();
        assert!(err.contains("path traversal"), "got: {err}");

        // forged gigantic size must not panic / overflow
        let mut huge = Vec::new();
        push_tar_entry(
            &mut huge,
            "big.bin",
            b'0',
            true,
            "",
            b"x",
            Some(0o777_777_777_777),
        );
        let hp = dir.path().join("huge.tar");
        std::fs::write(&hp, &huge).unwrap();
        let err = extract_archive_to_dir(&hp, &dir.path().join("huge_out"), None).unwrap_err();
        assert!(err.contains("max extracted size limit"), "got: {err}");
        assert!(read_archive_entry(&hp, "big.bin", 1024).is_err());

        // non-ustar header must not splice the `prefix` garbage field into the path
        let mut no_magic = Vec::new();
        push_tar_entry(&mut no_magic, "ok.txt", b'0', false, "junkdir", b"ok", None);
        let np = dir.path().join("nomagic.tar");
        std::fs::write(&np, &no_magic).unwrap();
        let listed = list_archive_entries(&np).unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].path, "ok.txt");

        // real ustar header still honours prefix
        let mut with_prefix = Vec::new();
        push_tar_entry(
            &mut with_prefix,
            "ok.txt",
            b'0',
            true,
            "realdir",
            b"ok",
            None,
        );
        let wp = dir.path().join("prefix.tar");
        std::fs::write(&wp, &with_prefix).unwrap();
        let listed = list_archive_entries(&wp).unwrap();
        assert_eq!(listed[0].path, "realdir/ok.txt");
    }

    #[test]
    fn tar_gz_bomb_stream_hits_decompressed_limit_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let mut raw = Vec::new();
        for _ in 0..10 {
            raw.extend_from_slice(&tar_header("b", 4096, b'x', true, ""));
            raw.extend_from_slice(&vec![0u8; 4096]);
        }
        let gz = gzip(&raw);
        assert!(gz.len() < 4096, "bomb payload must stay tiny on disk");
        let p = dir.path().join("bomb.tar.gz");
        std::fs::write(&p, &gz).unwrap();

        let file = File::open(&p).unwrap();
        let mut seen = 0usize;
        let res = read_tar_blocks_with_limit(
            GzDecoder::new(file),
            16 * 1024,
            |_c: &str, _d: bool, _s: u64, _r: &mut dyn Read| -> Result<bool, String> {
                seen += 1;
                Ok(true)
            },
        );
        let err = res.unwrap_err();
        assert!(err.contains("limit"), "got: {err}");
        assert_eq!(seen, 0);
    }

    #[test]
    fn xlsx_col_ref_overflow_and_deep_xmind_nesting_do_not_panic() {
        assert_eq!(col_ref_to_index("AAAAAAAAAAAAAAAAAAAAAAAA1"), usize::MAX);
        assert_eq!(col_ref_to_index("A1"), 0);
        assert_eq!(col_ref_to_index("Z1"), 25);

        let mut node = json!({ "id": "leaf", "title": "leaf" });
        for i in 0..500 {
            // Built structurally (no json! re-serialization) so the fixture itself
            // cannot overflow the stack while constructing 500 levels.
            let mut topic = serde_json::Map::new();
            topic.insert("id".into(), Value::String(format!("n{i}")));
            topic.insert("title".into(), Value::String(format!("t{i}")));
            let mut children = serde_json::Map::new();
            children.insert("attached".into(), Value::Array(vec![node]));
            topic.insert("children".into(), Value::Object(children));
            node = Value::Object(topic);
        }
        let normalized = normalize_xmind_json_topic(&node);
        let mut depth = 0usize;
        let mut cursor = &normalized;
        while let Some(child) = cursor
            .get("children")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
        {
            depth += 1;
            cursor = child;
        }
        assert!(depth <= MAX_XMIND_DEPTH, "depth {depth} must be capped");
        assert!(depth > 0);
    }
}
