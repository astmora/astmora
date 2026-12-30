//! Hub App Store local package distribution (`.tar.gz` bundle upload, server-side
//! `APP.yaml` manifest/permission audit, Hub admin review, and authenticated download).

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use astmora_mesh::proto::{
    HubStorePackagePermissions, HubStorePackageView, HubStorePackagesResponse,
    ReviewHubStorePackageRequest, UploadHubStorePackageMeta, HEADER_PACKAGE_META,
};
use axum::{
    extract::{Path as AxumPath, Query, Request, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::IntoResponse,
    Json,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64_URL, Engine as _};
use chrono::Utc;
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tar::{Archive, EntryType};
use uuid::Uuid;

use crate::{
    api::mesh_groups::verify_hub_admin_auth,
    auth::authenticate_device_signature,
    http::{path_and_query_from_req, ApiError, AppState, ClientIp},
    store::SubmitHubStorePackageInput,
};

/// Maximum compressed `.tar.gz` upload size (50 MiB).
pub const MAX_STORE_PACKAGE_BYTES: usize = 50 * 1024 * 1024;
/// Maximum cumulative uncompressed bytes inside an uploaded package (200 MiB, tar-bomb guard).
const MAX_UNCOMPRESSED_BYTES: u64 = 200 * 1024 * 1024;
/// Maximum archive entry count (tar-bomb guard).
const MAX_ARCHIVE_ENTRIES: usize = 2_000;
/// Maximum `APP.yaml` size (512 KiB).
const MAX_MANIFEST_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone)]
pub struct ParsedStorePackage {
    pub app_id: String,
    pub version: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub icon: String,
    pub tags: Vec<String>,
    pub runtime_kind: String,
    pub has_native_ui: bool,
    pub permissions: HubStorePackagePermissions,
    pub min_core_version: Option<String>,
    pub package_sha256: String,
    pub package_size_bytes: i64,
}

#[derive(Debug, Default, Deserialize)]
pub struct ListStorePackagesQuery {
    #[serde(default)]
    pub mine: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct AdminStorePackagesQuery {
    #[serde(default)]
    pub status: Option<String>,
}

fn validate_app_id(raw: &str) -> Result<String, String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.len() < 2 || s.len() > 64 {
        return Err("APP.yaml 中的 id 长度必须为 2~64 个字符".into());
    }
    let bytes = s.as_bytes();
    if !bytes[0].is_ascii_lowercase() && !bytes[0].is_ascii_digit() {
        return Err("APP.yaml 中的 id 必须以小写字母或数字开头".into());
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
    {
        return Err("APP.yaml 中的 id 只能包含小写字母、数字、'-' 或 '_'".into());
    }
    Ok(s)
}

fn validate_app_version(raw: &str) -> Result<String, String> {
    let s = raw.trim().to_owned();
    if s.is_empty() || s.len() > 48 {
        return Err("APP.yaml 中的 version 不能为空且不超过 48 个字符".into());
    }
    if s.contains("..")
        || s.starts_with('.')
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b'_'))
    {
        return Err("APP.yaml 中的 version 包含非法字符（建议使用语义化版本如 1.4.0）".into());
    }
    Ok(s)
}

fn validate_archive_rel_path(path: &Path) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(os) => {
                let s = os
                    .to_str()
                    .ok_or_else(|| "压缩包内存在非 UTF-8 文件名".to_owned())?;
                if s.is_empty() || s.contains('\0') || s.contains('\\') {
                    return Err(format!("压缩包内包含非法路径分量 `{s}`"));
                }
                parts.push(s.to_owned());
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "压缩包内存在不安全的越界路径 `{}`（禁止绝对路径或 `..`）",
                    path.display()
                ));
            }
        }
    }
    Ok(parts)
}

fn yaml_str(val: Option<&serde_yaml::Value>) -> String {
    match val {
        Some(serde_yaml::Value::String(s)) => s.trim().to_owned(),
        Some(serde_yaml::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn yaml_string_list(val: Option<&serde_yaml::Value>, limit: usize, max_chars: usize) -> Vec<String> {
    let Some(serde_yaml::Value::Sequence(seq)) = val else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in seq.iter().take(limit) {
        let s = yaml_str(Some(item));
        if !s.is_empty() {
            let truncated: String = s.chars().take(max_chars).collect();
            if !out.contains(&truncated) {
                out.push(truncated);
            }
        }
    }
    out
}

fn yaml_bool_or_non_none(val: Option<&serde_yaml::Value>) -> bool {
    match val {
        Some(serde_yaml::Value::Bool(b)) => *b,
        Some(serde_yaml::Value::String(s)) => {
            let norm = s.trim().to_ascii_lowercase();
            !matches!(
                norm.as_str(),
                "" | "none" | "false" | "0" | "disabled" | "read_only" | "readonly"
            )
        }
        _ => false,
    }
}

/// Inspects an uploaded `.tar.gz` local app archive on the Hub, rejecting unsafe entries
/// (path traversal, symlinks, tar bombs) and authoritatively extracting `APP.yaml` metadata
/// and permission disclosures.
pub fn inspect_app_package_archive(bytes: &[u8]) -> Result<ParsedStorePackage, String> {
    if bytes.is_empty() {
        return Err("上传的应用包为空".into());
    }
    if bytes.len() > MAX_STORE_PACKAGE_BYTES {
        return Err(format!(
            "应用包体积超限（最大 {} MiB）",
            MAX_STORE_PACKAGE_BYTES / (1024 * 1024)
        ));
    }

    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let package_sha256 = hex_lower(&hasher.finalize());

    let decoder = GzDecoder::new(bytes);
    let mut archive = Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|e| format!("无法解析 .tar.gz 压缩包: {e}"))?;

    let mut entry_count: usize = 0;
    let mut total_uncompressed: u64 = 0;
    let mut root_manifest_raw: Option<String> = None;
    let mut nested_manifest_raw: Option<String> = None;
    let mut top_level_dirs: std::collections::HashSet<String> = std::collections::HashSet::new();

    for entry_res in entries {
        entry_count += 1;
        if entry_count > MAX_ARCHIVE_ENTRIES {
            return Err(format!("应用包内文件数量超过上限（最多 {MAX_ARCHIVE_ENTRIES} 个）"));
        }
        let mut entry = entry_res.map_err(|e| format!("读取压缩包条目失败: {e}"))?;
        let entry_type = entry.header().entry_type();
        match entry_type {
            EntryType::Regular
            | EntryType::Continuous
            | EntryType::Directory
            | EntryType::GNULongName
            | EntryType::GNULongLink
            | EntryType::XHeader
            | EntryType::XGlobalHeader => {}
            EntryType::Symlink | EntryType::Link => {
                return Err("安全策略禁止应用包内包含软链接或硬链接（symlink / hardlink）".into());
            }
            other => {
                return Err(format!("应用包内包含不支持的特殊文件类型: {other:?}"));
            }
        }

        let path = entry
            .path()
            .map_err(|e| format!("读取压缩包条目路径失败: {e}"))?;
        let parts = validate_archive_rel_path(&path)?;
        if parts.is_empty() {
            continue;
        }
        if entry_type.is_dir() && parts.len() == 1 {
            top_level_dirs.insert(parts[0].clone());
        } else if !parts.is_empty() {
            top_level_dirs.insert(parts[0].clone());
        }

        let size = entry.header().size().unwrap_or(0);
        total_uncompressed = total_uncompressed.saturating_add(size);
        if total_uncompressed > MAX_UNCOMPRESSED_BYTES {
            return Err(format!(
                "应用包解压后体积超过上限（最大 {} MiB）",
                MAX_UNCOMPRESSED_BYTES / (1024 * 1024)
            ));
        }

        let is_root_manifest = parts.len() == 1 && parts[0].eq_ignore_ascii_case("APP.yaml");
        let is_nested_manifest = parts.len() == 2 && parts[1].eq_ignore_ascii_case("APP.yaml");
        if (is_root_manifest || is_nested_manifest) && entry_type.is_file() {
            if size as usize > MAX_MANIFEST_BYTES {
                return Err("APP.yaml 体积超过 512 KiB 限制".into());
            }
            let mut buf = Vec::with_capacity(size.min(MAX_MANIFEST_BYTES as u64) as usize);
            entry
                .by_ref()
                .take((MAX_MANIFEST_BYTES + 1) as u64)
                .read_to_end(&mut buf)
                .map_err(|e| format!("读取 APP.yaml 失败: {e}"))?;
            if buf.len() > MAX_MANIFEST_BYTES {
                return Err("APP.yaml 体积超过 512 KiB 限制".into());
            }
            let text = String::from_utf8(buf)
                .map_err(|_| "APP.yaml 必须使用有效的 UTF-8 编码".to_owned())?;
            if is_root_manifest {
                root_manifest_raw = Some(text);
            } else if nested_manifest_raw.is_none() {
                nested_manifest_raw = Some(text);
            }
        }
    }

    let manifest_raw = root_manifest_raw
        .or_else(|| {
            if top_level_dirs.len() == 1 {
                nested_manifest_raw
            } else {
                None
            }
        })
        .ok_or_else(|| "应用包根目录缺少 APP.yaml 清单文件".to_owned())?;

    let doc: serde_yaml::Value =
        serde_yaml::from_str(&manifest_raw).map_err(|e| format!("解析 APP.yaml 失败: {e}"))?;
    let map = doc
        .as_mapping()
        .ok_or_else(|| "APP.yaml 顶层必须为 YAML 映射对象".to_owned())?;
    let get = |k: &str| map.get(serde_yaml::Value::String(k.to_owned()));

    let app_id = validate_app_id(&yaml_str(get("id")))?;
    let version = validate_app_version(&yaml_str(get("version")))?;
    let name: String = yaml_str(get("name")).chars().take(80).collect();
    if name.is_empty() {
        return Err("APP.yaml 中的 name 不能为空".into());
    }
    let description: String = yaml_str(get("description")).chars().take(500).collect();
    let category_raw = yaml_str(get("category"));
    let category = if category_raw.is_empty() {
        "general".to_owned()
    } else {
        category_raw.chars().take(32).collect()
    };
    let icon_raw = yaml_str(get("icon"));
    let icon = if icon_raw.is_empty() {
        "box".to_owned()
    } else {
        icon_raw.chars().take(48).collect()
    };
    let tags = yaml_string_list(get("tags"), 16, 32);

    let runtime_map = get("runtime").and_then(|v| v.as_mapping());
    let runtime_kind_raw = runtime_map
        .and_then(|m| m.get(serde_yaml::Value::String("kind".to_owned())))
        .map(|v| yaml_str(Some(v)))
        .unwrap_or_default();
    let runtime_kind = if runtime_kind_raw.is_empty() {
        "frontend_only".to_owned()
    } else {
        runtime_kind_raw.chars().take(32).collect()
    };

    let ui_map = get("ui").and_then(|v| v.as_mapping());
    let ui_module = ui_map
        .and_then(|m| m.get(serde_yaml::Value::String("ui_module".to_owned())))
        .map(|v| yaml_str(Some(v)))
        .unwrap_or_default();
    let has_native_ui = !ui_module.is_empty();
    let bridge_scopes = yaml_string_list(
        ui_map.and_then(|m| m.get(serde_yaml::Value::String("bridge_scopes".to_owned()))),
        32,
        48,
    );

    let perm_map = get("permissions").and_then(|v| v.as_mapping());
    let network_domains = yaml_string_list(
        perm_map.and_then(|m| m.get(serde_yaml::Value::String("network_domains".to_owned()))),
        64,
        128,
    );
    let exec_scripts = perm_map
        .and_then(|m| m.get(serde_yaml::Value::String("exec_scripts".to_owned())))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let filesystem_write = yaml_bool_or_non_none(
        perm_map.and_then(|m| m.get(serde_yaml::Value::String("filesystem_write".to_owned()))),
    );
    let credential_kinds = yaml_string_list(
        perm_map.and_then(|m| m.get(serde_yaml::Value::String("credential_kinds".to_owned()))),
        32,
        48,
    );

    let compat_map = get("compatibility").and_then(|v| v.as_mapping());
    let min_core_version = compat_map
        .and_then(|m| m.get(serde_yaml::Value::String("min_core_version".to_owned())))
        .map(|v| yaml_str(Some(v)))
        .filter(|s| !s.is_empty());

    Ok(ParsedStorePackage {
        app_id,
        version,
        name,
        description,
        category,
        icon,
        tags,
        runtime_kind,
        has_native_ui,
        permissions: HubStorePackagePermissions {
            network_domains,
            filesystem_write,
            exec_scripts,
            credential_kinds,
            bridge_scopes,
        },
        min_core_version,
        package_sha256,
        package_size_bytes: bytes.len() as i64,
    })
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn safe_package_disk_path(root: &Path, rel: &str) -> Result<PathBuf, ApiError> {
    let p = Path::new(rel);
    if p.is_absolute()
        || p.components()
            .any(|c| matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)))
    {
        return Err(ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "invalid stored package path",
        ));
    }
    Ok(root.join(p))
}

fn build_package_download_response(
    view: &HubStorePackageView,
    bytes: Vec<u8>,
) -> axum::response::Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/gzip"),
    );
    let filename = format!("{}-{}.tar.gz", view.app_id, view.version);
    if let Ok(v) = HeaderValue::from_str(&format!("attachment; filename=\"{filename}\"")) {
        headers.insert(header::CONTENT_DISPOSITION, v);
    }
    if let Ok(v) = HeaderValue::from_str(&view.package_sha256) {
        headers.insert("x-astmora-package-sha256", v);
    }
    if let Ok(json_bytes) = serde_json::to_vec(view) {
        if let Ok(v) = HeaderValue::from_str(&B64_URL.encode(json_bytes)) {
            headers.insert(HEADER_PACKAGE_META, v);
        }
    }
    (StatusCode::OK, headers, bytes).into_response()
}

// ============================================================================
// Device Endpoints (`/api/v1/hubnet/packages...`)
// ============================================================================

pub async fn list_hub_store_packages(
    State(state): State<AppState>,
    Query(query): Query<ListStorePackagesQuery>,
    req: Request,
) -> Result<Json<HubStorePackagesResponse>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let requester = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;

    let include_mine = matches!(
        query
            .mine
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref(),
        Some("1" | "true" | "yes")
    );
    let viewer = include_mine.then_some(requester.account_id.as_str());
    let packages = state
        .store
        .list_hub_store_packages(viewer, false, None)
        .await?;
    Ok(Json(HubStorePackagesResponse { packages }))
}

pub async fn upload_hub_store_package(
    State(state): State<AppState>,
    req: Request,
) -> Result<(StatusCode, Json<HubStorePackageView>), ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();
    let bytes = axum::body::to_bytes(req.into_body(), MAX_STORE_PACKAGE_BYTES + 256 * 1024)
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("读取应用包失败或体积超过 50 MiB 限制: {e}"),
            )
        })?;

    let requester = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &bytes,
    )
    .await?;

    let upload_meta: UploadHubStorePackageMeta = headers
        .get(HEADER_PACKAGE_META)
        .and_then(|v| v.to_str().ok())
        .and_then(|b64| B64_URL.decode(b64.trim()).ok())
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default();
    let changelog: String = upload_meta.changelog.trim().chars().take(1000).collect();

    let bytes_vec = bytes.to_vec();
    let inspect_bytes = bytes_vec.clone();
    let parsed = tokio::task::spawn_blocking(move || inspect_app_package_archive(&inspect_bytes))
        .await
        .map_err(|e| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("应用包解析任务异常: {e}"),
            )
        })?
        .map_err(|msg| ApiError::new(StatusCode::BAD_REQUEST, msg))?;

    let sha_short: String = parsed.package_sha256.chars().take(12).collect();
    let file_rel_path = format!("{}/{}-{}.tar.gz", parsed.app_id, parsed.version, sha_short);
    let tmp_dir = state.store_packages_dir.join(".tmp");
    let final_path = safe_package_disk_path(&state.store_packages_dir, &file_rel_path)?;
    let tmp_path = tmp_dir.join(format!("{}.tar.gz.part", Uuid::new_v4().simple()));

    // Write archive to temporary file first so failed DB checks leave no artifacts.
    tokio::fs::create_dir_all(&tmp_dir).await.map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("创建应用包临时目录失败: {e}"),
        )
    })?;
    tokio::fs::write(&tmp_path, &bytes_vec).await.map_err(|e| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("写入应用包临时文件失败: {e}"),
        )
    })?;

    let submit_res = state
        .store
        .submit_hub_store_package(
            SubmitHubStorePackageInput {
                app_id: parsed.app_id.clone(),
                version: parsed.version.clone(),
                owner_account_id: requester.account_id.clone(),
                host_node_id: Some(requester.node_id.clone()),
                name: parsed.name.clone(),
                description: parsed.description.clone(),
                category: parsed.category.clone(),
                icon: parsed.icon.clone(),
                tags: parsed.tags.clone(),
                runtime_kind: parsed.runtime_kind.clone(),
                has_native_ui: parsed.has_native_ui,
                permissions: parsed.permissions.clone(),
                min_core_version: parsed.min_core_version.clone(),
                package_sha256: parsed.package_sha256.clone(),
                package_size_bytes: parsed.package_size_bytes,
                file_rel_path: file_rel_path.clone(),
                changelog,
            },
            Utc::now(),
        )
        .await;

    let (view, superseded_rel) = match submit_res {
        Ok(res) => res,
        Err(err) => {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(err.into());
        }
    };

    if let Some(parent) = final_path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    if let Err(e) = tokio::fs::rename(&tmp_path, &final_path).await {
        // Cross-device fallback
        if let Err(copy_err) = tokio::fs::copy(&tmp_path, &final_path).await {
            let _ = tokio::fs::remove_file(&tmp_path).await;
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("保存应用包文件失败: {e} / {copy_err}"),
            ));
        }
        let _ = tokio::fs::remove_file(&tmp_path).await;
    }

    if let Some(old_rel) = superseded_rel {
        if old_rel != file_rel_path {
            if let Ok(old_path) = safe_package_disk_path(&state.store_packages_dir, &old_rel) {
                let _ = tokio::fs::remove_file(&old_path).await;
            }
        }
    }

    let _ = state
        .store
        .write_audit_log(
            Some(&requester.node_id),
            "hubnet.store_package.uploaded",
            &view.id,
            json!({
                "app_id": view.app_id,
                "version": view.version,
                "name": view.name,
                "package_sha256": view.package_sha256,
                "package_size_bytes": view.package_size_bytes,
                "review_status": view.review_status,
            }),
        )
        .await;

    Ok((StatusCode::CREATED, Json(view)))
}

pub async fn download_hub_store_package(
    State(state): State<AppState>,
    AxumPath((app_id, version)): AxumPath<(String, String)>,
    req: Request,
) -> Result<axum::response::Response, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let requester = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;

    let (view, file_rel_path) = state
        .store
        .get_hub_store_package_for_download(&app_id, &version)
        .await?
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::NOT_FOUND,
                format!("未找到应用包 `{app_id}` v{version}"),
            )
        })?;

    let is_owner = view.owner_account_id == requester.account_id;
    if view.review_status != "approved" && !is_owner {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "该应用包尚未审核通过，暂不可下载安装",
        ));
    }

    let disk_path = safe_package_disk_path(&state.store_packages_dir, &file_rel_path)?;
    let bytes = tokio::fs::read(&disk_path).await.map_err(|e| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            format!("应用包文件缺失或不可读: {e}"),
        )
    })?;
    Ok(build_package_download_response(&view, bytes))
}

pub async fn withdraw_hub_store_package(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    req: Request,
) -> Result<Json<Value>, ApiError> {
    let method = req.method().as_str().to_owned();
    let pq = path_and_query_from_req(&req);
    let headers = req.headers().clone();

    let requester = authenticate_device_signature(
        state.store.as_ref(),
        &state.replay_cache,
        &method,
        &pq,
        &headers,
        &[],
    )
    .await?;

    let file_rel_path = state
        .store
        .delete_hub_store_package(&id, Some(&requester.account_id))
        .await?;
    if let Ok(disk_path) = safe_package_disk_path(&state.store_packages_dir, &file_rel_path) {
        let _ = tokio::fs::remove_file(&disk_path).await;
    }

    let _ = state
        .store
        .write_audit_log(
            Some(&requester.node_id),
            "hubnet.store_package.withdrawn",
            &id,
            json!({}),
        )
        .await;
    Ok(Json(json!({ "ok": true, "id": id })))
}

// ============================================================================
// Hub Admin Endpoints (`/api/v1/admin/store-packages...`)
// ============================================================================

pub async fn admin_list_store_packages(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    Query(query): Query<AdminStorePackagesQuery>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_auth(&state, &headers, &client_ip)?;
    let all = state.store.list_hub_store_packages(None, true, None).await?;
    let pending_count = all.iter().filter(|p| p.review_status == "pending").count();
    let approved_count = all.iter().filter(|p| p.review_status == "approved").count();
    let filter_norm = query
        .status
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty() && s != "all");
    let packages: Vec<_> = match filter_norm {
        Some(st) => all.into_iter().filter(|p| p.review_status == st).collect(),
        None => all,
    };
    Ok(Json(json!({
        "packages": packages,
        "pending_count": pending_count,
        "approved_count": approved_count,
    })))
}

pub async fn admin_review_store_package(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(body): Json<ReviewHubStorePackageRequest>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_auth(&state, &headers, &client_ip)?;
    let updated = state
        .store
        .review_hub_store_package(&id, &body.status, body.review_note.as_deref(), Utc::now())
        .await?;
    let _ = state
        .store
        .write_audit_log(
            None,
            "admin.store_package.reviewed",
            &updated.id,
            json!({
                "app_id": updated.app_id,
                "version": updated.version,
                "owner_handle": updated.owner_handle,
                "review_status": updated.review_status,
                "review_note": updated.review_note,
            }),
        )
        .await;
    Ok(Json(json!({
        "ok": true,
        "package": updated,
    })))
}

pub async fn admin_delete_store_package(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    verify_hub_admin_auth(&state, &headers, &client_ip)?;
    let file_rel_path = state.store.delete_hub_store_package(&id, None).await?;
    if let Ok(disk_path) = safe_package_disk_path(&state.store_packages_dir, &file_rel_path) {
        let _ = tokio::fs::remove_file(&disk_path).await;
    }
    let _ = state
        .store
        .write_audit_log(None, "admin.store_package.deleted", &id, json!({}))
        .await;
    Ok(Json(json!({ "ok": true, "id": id })))
}

pub async fn admin_download_store_package(
    State(state): State<AppState>,
    ClientIp(client_ip): ClientIp,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<axum::response::Response, ApiError> {
    verify_hub_admin_auth(&state, &headers, &client_ip)?;
    let (view, file_rel_path) = state
        .store
        .get_hub_store_package_by_id(&id)
        .await?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, format!("未找到应用包 `{id}`")))?;
    let disk_path = safe_package_disk_path(&state.store_packages_dir, &file_rel_path)?;
    let bytes = tokio::fs::read(&disk_path).await.map_err(|e| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            format!("应用包文件缺失或不可读: {e}"),
        )
    })?;
    Ok(build_package_download_response(&view, bytes))
}
