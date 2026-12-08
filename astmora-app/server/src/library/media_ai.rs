use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

use base64::Engine as _;
use chrono::Utc;
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;
use uuid::Uuid;

use astmora_core::{
    domain::build_fts_query,
    llm::ImageAttachment,
    memory::cosine_similarity_f32_le_bytes,
};

use super::{
    agents::MindAgentTeam,
    embedding::encode_vec_bytes,
    media::{binary_exists_in_path, sync_media_fts_locked, MediaAsset},
    store::MindStore,
};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaAnalyzeOutcome {
    pub asset: MediaAsset,
    pub policy_used: String,
    pub used_local_ocr: bool,
    pub used_vlm: bool,
    pub keyframes_extracted: usize,
    pub skipped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaBatchAnalyzeReport {
    pub checked: usize,
    pub indexed_local: usize,
    pub indexed_vlm: usize,
    pub skipped: usize,
    pub errors: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MediaSearchHit {
    pub asset: MediaAsset,
    pub score: f32,
    pub match_reason: String,
}

#[derive(Deserialize, Default)]
struct VlmStructuredResult {
    #[serde(default)]
    caption: String,
    #[serde(default)]
    ocr_text: String,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    suggested_library: String,
    #[serde(default)]
    reason: String,
}

// ============================================================================
// 100% LOCAL OFFLINE EXTRACTORS (Tesseract Chi+Eng OCR, pdftotext, FFmpeg Keyframes)
// ============================================================================

async fn run_tesseract_ocr(image_path: &Path) -> Option<String> {
    if !binary_exists_in_path("tesseract") {
        return None;
    }
    // Prefer chi_sim+eng; fall back to eng if chi_sim missing on another host.
    let attempt = tokio::time::timeout(
        Duration::from_secs(15),
        Command::new("tesseract")
            .arg(image_path)
            .arg("stdout")
            .args(["-l", "chi_sim+eng", "--psm", "6"])
            .output(),
    )
    .await
    .ok()?
    .ok()?;

    let raw = if attempt.status.success() {
        String::from_utf8_lossy(&attempt.stdout).to_string()
    } else {
        let fb = tokio::time::timeout(
            Duration::from_secs(15),
            Command::new("tesseract")
                .arg(image_path)
                .arg("stdout")
                .args(["-l", "eng", "--psm", "6"])
                .output(),
        )
        .await
        .ok()?
        .ok()?;
        if !fb.status.success() {
            return None;
        }
        String::from_utf8_lossy(&fb.stdout).to_string()
    };

    let cleaned = clean_extracted_text(&raw, 6000);
    if cleaned.chars().count() < 2 {
        None
    } else {
        Some(cleaned)
    }
}

async fn run_pdftotext(pdf_path: &Path) -> Option<String> {
    if !binary_exists_in_path("pdftotext") {
        return None;
    }
    let out = tokio::time::timeout(
        Duration::from_secs(15),
        Command::new("pdftotext")
            .arg("-layout")
            .arg(pdf_path)
            .arg("-")
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    if !out.status.success() {
        return None;
    }
    let cleaned = clean_extracted_text(&String::from_utf8_lossy(&out.stdout), 8000);
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

async fn extract_single_jpeg_frame(
    src: &Path,
    dst: &Path,
    max_width: u32,
    seek_secs: Option<f64>,
) -> bool {
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-loglevel", "error"]);
    if let Some(ss) = seek_secs {
        if ss > 0.01 {
            cmd.args(["-ss", &format!("{ss:.2}")]);
        }
    }
    cmd.arg("-i").arg(src);
    cmd.args([
        "-frames:v",
        "1",
        "-vf",
        &format!("scale='min({max_width},iw)':-2"),
        "-q:v",
        "4",
    ]);
    cmd.arg(dst);

    tokio::time::timeout(Duration::from_secs(20), cmd.output())
        .await
        .ok()
        .and_then(|r| r.ok())
        .map(|o| o.status.success())
        .unwrap_or(false)
        && dst.is_file()
        && std::fs::metadata(dst).map(|m| m.len() > 0).unwrap_or(false)
}

async fn prepare_vlm_jpeg_attachment(src: &Path, cache_dir: &Path) -> Option<ImageAttachment> {
    let tmp_jpg = cache_dir.join(format!("vlm_tmp_{}.jpg", Uuid::new_v4().simple()));
    let bytes = if extract_single_jpeg_frame(src, &tmp_jpg, 1024, None).await {
        let data = std::fs::read(&tmp_jpg).ok();
        let _ = std::fs::remove_file(&tmp_jpg);
        data?
    } else {
        // Fallback if ffmpeg unavailable and file is already small jpeg/png
        let ext = src
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(ext.as_str(), "jpg" | "jpeg" | "png")
            && std::fs::metadata(src)
                .map(|m| m.len() <= 2_500_000)
                .unwrap_or(false)
        {
            std::fs::read(src).ok()?
        } else {
            return None;
        }
    };
    let mime = if bytes.starts_with(&[0x89, 0x50, 0x4E, 0x47]) {
        "image/png"
    } else {
        "image/jpeg"
    };
    Some(ImageAttachment {
        mime_type: mime.to_owned(),
        data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
    })
}

fn clean_extracted_text(raw: &str, max_chars: usize) -> String {
    let mut lines = Vec::new();
    for line in raw.lines() {
        let collapsed: String = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !collapsed.is_empty() {
            lines.push(collapsed);
        }
    }
    let joined = lines.join("\n");
    if joined.chars().count() <= max_chars {
        joined
    } else {
        joined.chars().take(max_chars).collect()
    }
}

fn format_ts_mmss(ms: i64) -> String {
    let s = (ms.max(0) / 1000) as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// 0-Token deterministic smart filing suggestion using EXIF, media kind, and local OCR/PDF text!
fn heuristic_triage_suggestion(asset: &MediaAsset, ocr_text: &str) -> (String, String) {
    let lower_ocr = ocr_text.to_lowercase();
    let lower_name = asset.filename.to_lowercase();

    let work_keywords = [
        "error",
        "exception",
        "traceback",
        "panic",
        "select ",
        "kubectl",
        "docker",
        "nginx",
        "http/1.",
        "statuscode",
        "localhost:",
        "127.0.0.1",
        "cargo ",
        "npm ",
        "function ",
        "import ",
        "struct ",
        "api",
        "endpoint",
        "sql",
        "报错",
        "架构",
        "部署",
        "接口",
        "日志",
        "监控",
        "需求",
        "会议纪要",
    ];
    let work_hits = work_keywords
        .iter()
        .filter(|kw| lower_ocr.contains(**kw) || lower_name.contains(**kw))
        .count();

    let personal_doc_keywords = [
        "发票", "账单", "合同", "体检", "护照", "机票", "酒店", "保单", "receipt", "invoice",
    ];
    let personal_doc_hits = personal_doc_keywords
        .iter()
        .filter(|kw| lower_ocr.contains(**kw) || lower_name.contains(**kw))
        .count();

    match asset.media_kind.as_str() {
        "image" => {
            if work_hits >= 2
                || lower_name.contains("screenshot")
                || lower_name.contains("截屏")
                || lower_name.contains("截图")
                || lower_name.contains("diagram")
                || lower_name.contains("arch")
            {
                (
                    "work-assets".to_owned(),
                    "检测到截图/技术文字或图表特征，建议归入工作素材 (10-Notes)".to_owned(),
                )
            } else if asset.camera_model.is_some()
                || asset.camera_make.is_some()
                || asset.gps_lat.is_some()
            {
                (
                    "personal-photos".to_owned(),
                    "检测到相机拍摄 EXIF/GPS 信息，建议归入个人相册 (20-Photos)".to_owned(),
                )
            } else if personal_doc_hits >= 1 {
                (
                    "personal-files".to_owned(),
                    "检测到票据/账单类个人文档文字，建议归入个人归档 (40-Files)".to_owned(),
                )
            } else {
                (
                    "personal-photos".to_owned(),
                    "图片素材，默认建议归入个人相册 (20-Photos)".to_owned(),
                )
            }
        }
        "video" => {
            if work_hits >= 2 || lower_name.contains("demo") || lower_name.contains("录屏") {
                (
                    "work-assets".to_owned(),
                    "视频关键帧包含代码/演示画面，建议归入工作素材 (10-Notes)".to_owned(),
                )
            } else {
                (
                    "personal-videos".to_owned(),
                    "MP4/视频文件，建议归入个人视频库 (30-Videos)".to_owned(),
                )
            }
        }
        "document" => {
            if personal_doc_hits >= 1 {
                (
                    "personal-files".to_owned(),
                    "检测到个人票据/合同/账单内容，建议归入个人归档 (40-Files)".to_owned(),
                )
            } else if work_hits >= 2 {
                (
                    "work-assets".to_owned(),
                    "检测到工程/技术文档内容，建议归入工作素材 (10-Notes)".to_owned(),
                )
            } else {
                (
                    "personal-files".to_owned(),
                    "文档文件，建议归入个人归档 (40-Files)".to_owned(),
                )
            }
        }
        _ => (
            "personal-files".to_owned(),
            "通用归档文件，建议归入个人归档 (40-Files)".to_owned(),
        ),
    }
}

fn parse_vlm_json_response(raw: &str) -> VlmStructuredResult {
    let trimmed = raw.trim();
    // Try extracting ```json ... ``` or first {...} block
    let candidate = if let Some(start) = trimmed.find('{') {
        if let Some(end) = trimmed.rfind('}') {
            if end > start {
                &trimmed[start..=end]
            } else {
                trimmed
            }
        } else {
            trimmed
        }
    } else {
        trimmed
    };

    if let Ok(parsed) = serde_json::from_str::<VlmStructuredResult>(candidate) {
        return parsed;
    }
    if let Ok(v) = serde_json::from_str::<Value>(candidate) {
        return VlmStructuredResult {
            caption: v
                .get("caption")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned(),
            ocr_text: v
                .get("ocr_text")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned(),
            tags: v
                .get("tags")
                .and_then(|x| x.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
            suggested_library: v
                .get("suggested_library")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned(),
            reason: v
                .get("reason")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned(),
        };
    }

    // Plain-text fallback
    VlmStructuredResult {
        caption: trimmed.chars().take(360).collect(),
        ..Default::default()
    }
}

fn normalize_suggested_library(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "personal-photos" | "photos" | "20-photos" => Some("personal-photos".to_owned()),
        "personal-videos" | "videos" | "30-videos" => Some("personal-videos".to_owned()),
        "work-assets" | "work" | "10-notes" => Some("work-assets".to_owned()),
        "personal-files" | "files" | "40-files" => Some("personal-files".to_owned()),
        _ => None,
    }
}

// ============================================================================
// MAIN PRIVACY-GATED MULTIMODAL ANALYZER
// ============================================================================

/// Analyze a media asset respecting library `ai_index_policy`:
/// - `mode`: `"auto"` (follow library policy) | `"local_only"` (100% offline OCR/PDF/keyframes) | `"cloud_vlm"` (requires `cloud_allowed` OR `allow_cloud_once=true`)
pub async fn analyze_media_asset(
    store: &MindStore,
    team: &MindAgentTeam,
    vault_root: &Path,
    asset_id: &str,
    mode: &str,
    allow_cloud_once: bool,
) -> Result<MediaAnalyzeOutcome, String> {
    let asset = store
        .get_media_asset(asset_id)?
        .ok_or_else(|| format!("media asset `{asset_id}` not found"))?;
    let lib = store
        .get_media_library(&asset.library_id)?
        .ok_or_else(|| format!("library `{}` not found", asset.library_id))?;

    let effective_policy = match mode {
        "local_only" => "local_only",
        "cloud_vlm" => {
            if lib.ai_index_policy == "cloud_allowed" || allow_cloud_once {
                "cloud_allowed"
            } else {
                return Err(
                    "该目录库隐私策略为禁止上传云端 VLM（请确认单次授权或在库设置中开启 cloud_allowed）"
                        .to_owned(),
                );
            }
        }
        _ => lib.ai_index_policy.as_str(),
    };

    let now = Utc::now().to_rfc3339();
    if effective_policy == "off" {
        let conn = store.conn().lock().expect("mind sqlite poisoned");
        let _ = conn.execute(
            "INSERT OR REPLACE INTO media_ai_state
             (asset_id, status, policy_used, suggested_library_id, suggested_reason, indexed_at, last_error)
             VALUES (?1, 'skipped_off', 'off', NULL, NULL, ?2, NULL)",
            params![asset_id, now],
        );
        drop(conn);
        let refreshed = store.get_media_asset(asset_id)?.unwrap_or(asset);
        return Ok(MediaAnalyzeOutcome {
            asset: refreshed,
            policy_used: "off".to_owned(),
            used_local_ocr: false,
            used_vlm: false,
            keyframes_extracted: 0,
            skipped: true,
            note: Some("该库 AI 策略为关闭 (off)，保持零模型调用".to_owned()),
        });
    }

    let abs_path = PathBuf::from(&asset.abs_path);
    let cache_dir = super::media::media_cache_dir(vault_root);
    let kf_dir = cache_dir.join("keyframes");
    let _ = std::fs::create_dir_all(&kf_dir);

    let mut extracted_ocr = String::new();
    let mut used_local_ocr = false;
    let mut keyframes_extracted = 0usize;
    let mut keyframe_paths_for_vlm: Vec<(i64, PathBuf)> = Vec::new();

    // 1. 100% LOCAL OFFLINE EXTRACTION (Tesseract / pdftotext / FFmpeg Keyframes)
    if abs_path.is_file() {
        match asset.media_kind.as_str() {
            "image" => {
                // Convert to clean temp JPEG if webp/heic/avif so tesseract reads reliably
                let ocr_src = if matches!(
                    asset.ext.as_str(),
                    "jpg" | "jpeg" | "png" | "bmp" | "tif" | "tiff"
                ) {
                    abs_path.clone()
                } else {
                    let tmp = cache_dir.join(format!("ocr_tmp_{}.jpg", Uuid::new_v4().simple()));
                    if extract_single_jpeg_frame(&abs_path, &tmp, 1600, None).await {
                        tmp
                    } else {
                        abs_path.clone()
                    }
                };
                if let Some(txt) = run_tesseract_ocr(&ocr_src).await {
                    extracted_ocr = txt;
                    used_local_ocr = true;
                }
                if ocr_src != abs_path {
                    let _ = std::fs::remove_file(&ocr_src);
                }
            }
            "video" => {
                let dur_ms = asset.duration_ms.unwrap_or(0).max(0);
                let ratios: Vec<f64> = if dur_ms >= 8000 {
                    vec![0.10, 0.35, 0.65, 0.88]
                } else if dur_ms >= 2000 {
                    vec![0.15, 0.50, 0.82]
                } else {
                    vec![0.0]
                };

                // Clear old keyframes for this asset
                {
                    let conn = store.conn().lock().expect("mind sqlite poisoned");
                    if let Ok(mut stmt) =
                        conn.prepare("SELECT rel_path FROM media_keyframes WHERE asset_id = ?1")
                    {
                        if let Ok(rows) =
                            stmt.query_map(params![asset_id], |r| r.get::<_, String>(0))
                        {
                            for rel in rows.flatten() {
                                let _ = std::fs::remove_file(cache_dir.join(rel));
                            }
                        }
                    }
                    let _ = conn.execute(
                        "DELETE FROM media_keyframes WHERE asset_id = ?1",
                        params![asset_id],
                    );
                }

                let mut kf_ocr_snippets = Vec::new();
                for (idx, ratio) in ratios.iter().enumerate() {
                    let ts_ms = ((dur_ms as f64) * ratio).round() as i64;
                    let seek_secs = ts_ms as f64 / 1000.0;
                    let kf_id = format!(
                        "kf_{}_{}",
                        &asset_id[asset_id.len().saturating_sub(8)..],
                        idx
                    );
                    let rel_path = format!("keyframes/{asset_id}_kf_{idx}.jpg");
                    let full_path = cache_dir.join(&rel_path);
                    if extract_single_jpeg_frame(&abs_path, &full_path, 960, Some(seek_secs)).await
                    {
                        keyframes_extracted += 1;
                        let kf_ocr = run_tesseract_ocr(&full_path).await.unwrap_or_default();
                        if !kf_ocr.is_empty() {
                            used_local_ocr = true;
                            let snippet: String = kf_ocr.chars().take(240).collect();
                            kf_ocr_snippets.push(format!(
                                "[{}] {}",
                                format_ts_mmss(ts_ms),
                                snippet
                            ));
                        }
                        let conn = store.conn().lock().expect("mind sqlite poisoned");
                        let _ = conn.execute(
                            "INSERT OR REPLACE INTO media_keyframes
                             (id, asset_id, timestamp_ms, rel_path, ocr_text, caption, created_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, '', ?6)",
                            params![kf_id, asset_id, ts_ms, rel_path, kf_ocr, now],
                        );
                        keyframe_paths_for_vlm.push((ts_ms, full_path));
                    }
                }
                if !kf_ocr_snippets.is_empty() {
                    extracted_ocr = kf_ocr_snippets.join("\n");
                }
            }
            "document" if asset.ext == "pdf" => {
                if let Some(txt) = run_pdftotext(&abs_path).await {
                    extracted_ocr = txt;
                    used_local_ocr = true;
                }
            }
            _ => {}
        }
    }

    // 2. OPTIONAL CLOUD VLM MULTIMODAL ANALYSIS (Strictly gated by `effective_policy == "cloud_allowed"`)
    let mut vlm_caption = String::new();
    let mut vlm_ocr = String::new();
    let mut vlm_tags: Vec<String> = Vec::new();
    let mut vlm_suggested_lib: Option<String> = None;
    let mut vlm_suggested_reason: Option<String> = None;
    let mut used_vlm = false;
    let mut vlm_note: Option<String> = None;

    if effective_policy == "cloud_allowed" && team.llm_configured() {
        let mut attachments = Vec::new();
        if asset.media_kind == "image" && abs_path.is_file() {
            if let Some(att) = prepare_vlm_jpeg_attachment(&abs_path, &cache_dir).await {
                attachments.push(att);
            }
        } else if asset.media_kind == "video" && !keyframe_paths_for_vlm.is_empty() {
            for (_, p) in keyframe_paths_for_vlm.iter().take(3) {
                if let Some(att) = prepare_vlm_jpeg_attachment(p, &cache_dir).await {
                    attachments.push(att);
                }
            }
        }

        if !attachments.is_empty() {
            let prompt = format!(
                "你是本地多模态素材与个人相册索引助手。请分析附带的{}画面，并严格仅输出一个合法 JSON 对象（不要输出多余解释）：\n\
                 {{\n\
                   \"caption\": \"简洁准确的中文画面内容总结（1~2句，突出主体、场景、动作或核心信息）\",\n\
                   \"ocr_text\": \"画面中清晰可见的关键文字（若无可留空字符串）\",\n\
                   \"tags\": [\"3到6个简洁中文标签\"],\n\
                   \"suggested_library\": \"从 personal-photos / personal-videos / work-assets / personal-files 中选最合适的一个\",\n\
                   \"reason\": \"一句话归类理由\"\n\
                 }}\n\
                 文件名：{}；类型：{}；本地已识别 OCR 片段：{}",
                if asset.media_kind == "video" { "视频关键帧" } else { "图片" },
                asset.filename,
                asset.media_kind,
                extracted_ocr.chars().take(300).collect::<String>()
            );
            match team.analyze_images_with_vlm(&prompt, attachments).await {
                Ok(raw_reply) => {
                    let parsed = parse_vlm_json_response(&raw_reply);
                    vlm_caption = parsed.caption.trim().to_owned();
                    vlm_ocr = parsed.ocr_text.trim().to_owned();
                    vlm_tags = parsed
                        .tags
                        .into_iter()
                        .map(|t| t.trim().trim_start_matches('#').to_owned())
                        .filter(|t| !t.is_empty())
                        .take(8)
                        .collect();
                    vlm_suggested_lib = normalize_suggested_library(&parsed.suggested_library);
                    if !parsed.reason.trim().is_empty() {
                        vlm_suggested_reason = Some(parsed.reason.trim().to_owned());
                    }
                    used_vlm = true;
                }
                Err(err) => {
                    vlm_note = Some(format!("VLM 调用降级为本地索引: {err}"));
                }
            }
        }
    }

    // 3. MERGE RESULTS WITHOUT CLOBBERING USER EDITS + COMPUTE SMART TRIAGE SUGGESTION
    let merged_ocr = match (extracted_ocr.trim(), vlm_ocr.trim()) {
        ("", "") => asset.ocr_text.clone(),
        (a, "") => a.to_owned(),
        ("", b) => b.to_owned(),
        (a, b) if a.contains(b) => a.to_owned(),
        (a, b) => format!("{a}\n{b}"),
    };
    let merged_caption = if !vlm_caption.is_empty() {
        if asset.caption.trim().is_empty() {
            vlm_caption
        } else if asset.caption.contains(&vlm_caption) {
            asset.caption.clone()
        } else {
            format!("{}\n{}", asset.caption.trim(), vlm_caption)
        }
    } else {
        asset.caption.clone()
    };

    let mut merged_tags = asset.tags.clone();
    for t in vlm_tags {
        if !merged_tags.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
            merged_tags.push(t);
        }
    }

    let (heur_lib, heur_reason) = heuristic_triage_suggestion(&asset, &merged_ocr);
    let suggested_lib = vlm_suggested_lib.unwrap_or(heur_lib);
    let suggested_reason = vlm_suggested_reason.unwrap_or(heur_reason);

    // 4. EMBED INTO DENSE VECTOR INDEX + REFRESH FTS5 + RECORD AI STATE
    let combined_for_vec = format!(
        "{} {} {} {} {} {} {}",
        asset.title,
        asset.filename,
        merged_caption,
        merged_ocr,
        merged_tags.join(" "),
        asset.camera_model.as_deref().unwrap_or(""),
        asset.space
    );
    let vec = store.embedder().embed(&combined_for_vec).await;
    let status = if used_vlm {
        "indexed_vlm"
    } else {
        "indexed_local"
    };
    let tags_json = serde_json::to_string(&merged_tags).unwrap_or_else(|_| "[]".to_owned());

    {
        let conn = store.conn().lock().expect("mind sqlite poisoned");
        conn.execute(
            "UPDATE media_assets
             SET caption = ?1, ocr_text = ?2, tags_json = ?3, updated_at = ?4
             WHERE id = ?5",
            params![merged_caption, merged_ocr, tags_json, now, asset_id],
        )
        .map_err(|e| format!("update analyzed media_asset: {e}"))?;

        conn.execute(
            "INSERT OR REPLACE INTO media_vectors (asset_id, dim, vec_blob, updated_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![asset_id, vec.len() as i64, encode_vec_bytes(&vec), now],
        )
        .map_err(|e| format!("upsert media_vectors: {e}"))?;

        conn.execute(
            "INSERT OR REPLACE INTO media_ai_state
             (asset_id, status, policy_used, suggested_library_id, suggested_reason, indexed_at, last_error)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                asset_id,
                status,
                effective_policy,
                suggested_lib,
                suggested_reason,
                now,
                vlm_note
            ],
        )
        .map_err(|e| format!("upsert media_ai_state: {e}"))?;

        sync_media_fts_locked(&conn, asset_id)?;
    }

    let refreshed = store
        .get_media_asset(asset_id)?
        .ok_or_else(|| "analyzed asset disappeared".to_owned())?;
    Ok(MediaAnalyzeOutcome {
        asset: refreshed,
        policy_used: effective_policy.to_owned(),
        used_local_ocr,
        used_vlm,
        keyframes_extracted,
        skipped: false,
        note: vlm_note,
    })
}

/// Analyze up to `limit` pending media assets whose library policy is `local_only` or `cloud_allowed`.
/// Strictly skips any asset whose library has `ai_index_policy == 'off'`!
pub async fn analyze_pending_media(
    store: &MindStore,
    team: &MindAgentTeam,
    vault_root: &Path,
    limit: usize,
) -> Result<MediaBatchAnalyzeReport, String> {
    let limit = limit.clamp(1, 30) as i64;
    let pending_ids: Vec<String> = {
        let conn = store.conn().lock().expect("mind sqlite poisoned");
        let mut stmt = conn
            .prepare(
                "SELECT a.id
                 FROM media_assets a
                 JOIN media_libraries l ON l.id = a.library_id
                 LEFT JOIN media_ai_state s ON s.asset_id = a.id
                 WHERE a.triage_status != 'trashed'
                   AND l.ai_index_policy IN ('local_only', 'cloud_allowed')
                   AND (s.asset_id IS NULL OR s.status = 'pending')
                 ORDER BY a.created_at DESC
                 LIMIT ?1",
            )
            .map_err(|e| e.to_string())?;
        let rows: Vec<String> = stmt
            .query_map(params![limit], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .flatten()
            .collect();
        rows
    };

    let mut report = MediaBatchAnalyzeReport {
        checked: pending_ids.len(),
        indexed_local: 0,
        indexed_vlm: 0,
        skipped: 0,
        errors: 0,
    };

    for id in pending_ids {
        match analyze_media_asset(store, team, vault_root, &id, "auto", false).await {
            Ok(out) => {
                if out.skipped {
                    report.skipped += 1;
                } else if out.used_vlm {
                    report.indexed_vlm += 1;
                } else {
                    report.indexed_local += 1;
                }
            }
            Err(_) => {
                report.errors += 1;
            }
        }
    }
    Ok(report)
}

// ============================================================================
// HYBRID SEMANTIC MEDIA SEARCH (FTS5 + Dense Cosine Vector + Strict Privacy Wall)
// ============================================================================

impl MindStore {
    /// Hybrid semantic search across media assets (FTS5 BM25 + `media_vectors` cosine + metadata substring).
    /// When `include_private == false`, STRICTLY enforces `COALESCE(a.agent_visible_override, l.agent_visible) = 1`!
    pub async fn search_media_hybrid(
        &self,
        query: &str,
        include_private: bool,
        limit: usize,
    ) -> Result<Vec<MediaSearchHit>, String> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let limit = limit.clamp(1, 30);
        let q_vec = self.embedder().embed_query(q).await;
        let fts_q = build_fts_query(q);
        let q_lower = q.to_lowercase();

        // Collect candidate IDs + scores inside lock
        let ranked_ids: Vec<(String, f32, String)> = {
            let conn = self.conn().lock().expect("mind sqlite poisoned");
            let privacy_clause = if include_private {
                "a.triage_status != 'trashed'"
            } else {
                "a.triage_status != 'trashed' AND COALESCE(a.agent_visible_override, l.agent_visible) = 1"
            };

            let mut scores: HashMap<String, (f32, HashSet<&'static str>)> = HashMap::new();

            // 1. FTS5 BM25 hits
            if let Some(ref fts_str) = fts_q.filter(|s| !s.is_empty()) {
                let sql = format!(
                    "SELECT f.asset_id, bm25(media_assets_fts)
                     FROM media_assets_fts f
                     JOIN media_assets a ON a.id = f.asset_id
                     JOIN media_libraries l ON l.id = a.library_id
                     WHERE media_assets_fts MATCH ?1 AND {privacy_clause}
                     ORDER BY bm25(media_assets_fts) ASC
                     LIMIT 40"
                );
                if let Ok(mut stmt) = conn.prepare(&sql) {
                    if let Ok(rows) = stmt.query_map(params![fts_str], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
                    }) {
                        for (aid, bm) in rows.flatten() {
                            let s = (1.0 / (1.0 + bm.abs() as f32)) * 0.60;
                            let entry = scores.entry(aid).or_insert((0.0, HashSet::new()));
                            entry.0 += s;
                            entry.1.insert("全文/OCR");
                        }
                    }
                }
            }

            // 2. Direct substring match on filename / title / caption / ocr / tags / camera
            let like_pat = format!("%{q_lower}%");
            let sub_sql = format!(
                "SELECT a.id
                 FROM media_assets a
                 JOIN media_libraries l ON l.id = a.library_id
                 WHERE {privacy_clause}
                   AND (LOWER(a.filename) LIKE ?1
                        OR LOWER(a.title) LIKE ?1
                        OR LOWER(a.caption) LIKE ?1
                        OR LOWER(a.ocr_text) LIKE ?1
                        OR LOWER(a.tags_json) LIKE ?1
                        OR LOWER(COALESCE(a.camera_model, '')) LIKE ?1)
                 LIMIT 30"
            );
            if let Ok(mut stmt) = conn.prepare(&sub_sql) {
                if let Ok(rows) = stmt.query_map(params![like_pat], |r| r.get::<_, String>(0)) {
                    for aid in rows.flatten() {
                        let entry = scores.entry(aid).or_insert((0.0, HashSet::new()));
                        entry.0 += 0.45;
                        entry.1.insert("标题/标签");
                    }
                }
            }

            // 3. Dense vector cosine similarity (zero-alloc LE scan, no LIMIT 300 blind spot)
            let vec_min_cos: f32 = if self.embedder().is_remote_enabled() {
                0.38
            } else {
                0.24
            };
            let vec_sql = format!(
                "SELECT v.asset_id, v.vec_blob
                 FROM media_vectors v
                 JOIN media_assets a ON a.id = v.asset_id
                 JOIN media_libraries l ON l.id = a.library_id
                 WHERE {privacy_clause}"
            );
            if !q_vec.is_empty() {
                if let Ok(mut stmt) = conn.prepare(&vec_sql) {
                    if let Ok(rows) = stmt.query_map([], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
                    }) {
                        for (aid, blob) in rows.flatten() {
                            if blob.len() != q_vec.len() * 4 {
                                continue;
                            }
                            let sim = cosine_similarity_f32_le_bytes(&q_vec, &blob);
                            if sim >= vec_min_cos {
                                let entry = scores.entry(aid).or_insert((0.0, HashSet::new()));
                                entry.0 += sim * 0.45;
                                entry.1.insert("语义向量");
                            }
                        }
                    }
                }
            }

            let mut list: Vec<(String, f32, String)> = scores
                .into_iter()
                .filter(|(_, (s, _))| *s >= 0.16)
                .map(|(id, (s, reasons))| {
                    let mut r: Vec<&str> = reasons.into_iter().collect();
                    r.sort();
                    (id, s, r.join(" + "))
                })
                .collect();
            list.sort_by(|a, b| b.1.total_cmp(&a.1));
            list.truncate(limit);
            list
        };

        let mut hits = Vec::new();
        for (aid, score, reason) in ranked_ids {
            if let Ok(Some(asset)) = self.get_media_asset(&aid) {
                hits.push(MediaSearchHit {
                    asset,
                    score,
                    match_reason: reason,
                });
            }
        }
        Ok(hits)
    }
}
