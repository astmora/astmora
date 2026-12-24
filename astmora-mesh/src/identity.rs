use std::{
    env, fs,
    path::{Path, PathBuf},
};

use base64::{engine::general_purpose::STANDARD as B64_STD, Engine as _};
use iroh_base::{EndpointId, SecretKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use uuid::Uuid;

const KEY_FILE_VERSION: u8 = 1;

#[derive(Debug, Error)]
pub enum IdentityError {
    #[error("failed to access identity storage at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse identity file at {path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("invalid secret key material in {path}")]
    InvalidKey { path: PathBuf },
}

#[derive(Clone, Debug)]
pub struct DeviceKeypair {
    pub secret_key: SecretKey,
    pub name: String,
    pub legacy_device_id: Option<String>,
}

impl DeviceKeypair {
    pub fn node_id(&self) -> EndpointId {
        self.secret_key.public()
    }

    pub fn node_id_str(&self) -> String {
        self.secret_key.public().to_string()
    }

    pub fn stable_device_id(&self) -> String {
        self.legacy_device_id
            .clone()
            .unwrap_or_else(|| self.node_id_str())
    }

    pub fn generate(name: impl Into<String>) -> Self {
        let name = normalize_name(&name.into());
        Self {
            secret_key: SecretKey::generate(),
            name,
            legacy_device_id: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct PersistedDeviceKey {
    #[serde(default = "default_version")]
    version: u8,
    secret_key_b64: String,
    node_id: String,
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    legacy_device_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct LegacyDeviceJson {
    id: String,
    #[serde(default)]
    name: String,
}

fn default_version() -> u8 {
    KEY_FILE_VERSION
}

pub fn resolve_astmora_home(explicit: Option<&Path>) -> PathBuf {
    if let Some(p) = explicit {
        return p.to_path_buf();
    }
    if let Ok(env_home) = env::var("ASTMORA_HOME") {
        let trimmed = env_home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(home) = env::var_os("HOME").or_else(|| env::var_os("USERPROFILE")) {
        return PathBuf::from(home).join(".astmora");
    }
    PathBuf::from(".astmora")
}

pub fn device_key_path(home: &Path) -> PathBuf {
    home.join("device.key")
}

pub fn legacy_device_json_path(home: &Path) -> PathBuf {
    home.join("device.json")
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub fn xdg_legacy_device_json_path() -> Option<PathBuf> {
    if let Some(dir) = non_empty_env_path("XDG_CONFIG_HOME") {
        return Some(dir.join("astmora").join("device.json"));
    }
    if let Some(dir) = non_empty_env_path("APPDATA") {
        return Some(dir.join("astmora").join("device.json"));
    }
    let home = non_empty_env_path("HOME").or_else(|| non_empty_env_path("USERPROFILE"))?;
    Some(home.join(".config").join("astmora").join("device.json"))
}

fn sanitize_hostname(raw: &str) -> Option<String> {
    let first_line = raw.lines().next().unwrap_or(raw).trim();
    if first_line.is_empty()
        || first_line.eq_ignore_ascii_case("localhost")
        || first_line.eq_ignore_ascii_case("(none)")
    {
        return None;
    }
    Some(first_line.chars().take(64).collect())
}

fn read_os_hostname() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        for path in ["/proc/sys/kernel/hostname", "/etc/hostname"] {
            if let Ok(raw) = fs::read_to_string(path) {
                if let Some(clean) = sanitize_hostname(&raw) {
                    return Some(clean);
                }
            }
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;
        for args in [
            ["--get", "ComputerName"].as_slice(),
            ["--get", "LocalHostName"].as_slice(),
        ] {
            if let Ok(out) = Command::new("scutil").args(args).output() {
                if out.status.success() {
                    let text = String::from_utf8_lossy(&out.stdout);
                    if let Some(clean) = sanitize_hostname(&text) {
                        return Some(clean);
                    }
                }
            }
        }
        if let Ok(out) = Command::new("hostname").arg("-s").output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                if let Some(clean) = sanitize_hostname(&text) {
                    return Some(clean);
                }
            }
        }
        None
    }
    #[cfg(all(unix, not(target_os = "linux"), not(target_os = "macos")))]
    {
        use std::process::Command;
        if let Ok(out) = Command::new("hostname").output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                if let Some(clean) = sanitize_hostname(&text) {
                    return Some(clean);
                }
            }
        }
        None
    }
    #[cfg(not(unix))]
    {
        None
    }
}

pub fn default_host_label() -> String {
    env::var("HOSTNAME")
        .or_else(|_| env::var("COMPUTERNAME"))
        .ok()
        .and_then(|s| sanitize_hostname(&s))
        .or_else(read_os_hostname)
        .unwrap_or_else(|| "Astmora".to_owned())
}

fn normalize_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        default_host_label()
    } else {
        trimmed.chars().take(64).collect()
    }
}

fn valid_legacy_id(id: &str) -> bool {
    let trimmed = id.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 80
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn read_legacy_device_json(path: &Path) -> Option<LegacyDeviceJson> {
    let raw = fs::read_to_string(path).ok()?;
    let parsed: LegacyDeviceJson = serde_json::from_str(&raw).ok()?;
    if !valid_legacy_id(&parsed.id) {
        return None;
    }
    Some(LegacyDeviceJson {
        id: parsed.id.trim().to_owned(),
        name: normalize_name(&parsed.name),
    })
}

fn read_device_key_file(path: &Path) -> Result<Option<DeviceKeypair>, IdentityError> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path).map_err(|source| IdentityError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let parsed: PersistedDeviceKey =
        serde_json::from_str(&raw).map_err(|err| IdentityError::Parse {
            path: path.to_path_buf(),
            message: err.to_string(),
        })?;
    let bytes = B64_STD
        .decode(parsed.secret_key_b64.trim())
        .map_err(|_| IdentityError::InvalidKey {
            path: path.to_path_buf(),
        })?;
    let key_arr: [u8; 32] = bytes.try_into().map_err(|_| IdentityError::InvalidKey {
        path: path.to_path_buf(),
    })?;
    let secret_key = SecretKey::from_bytes(&key_arr);
    let derived_id = secret_key.public().to_string();
    if !parsed.node_id.trim().is_empty() && parsed.node_id.trim() != derived_id {
        return Err(IdentityError::InvalidKey {
            path: path.to_path_buf(),
        });
    }
    Ok(Some(DeviceKeypair {
        secret_key,
        name: normalize_name(&parsed.name),
        legacy_device_id: parsed
            .legacy_device_id
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
    }))
}

#[cfg(unix)]
fn restrict_file_permissions(path: &Path) -> Result<(), std::io::Error> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict_file_permissions(_path: &Path) -> Result<(), std::io::Error> {
    Ok(())
}

fn ensure_parent_dir(path: &Path) -> Result<(), IdentityError> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    let existed = parent.exists();
    fs::create_dir_all(parent).map_err(|source| IdentityError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    #[cfg(unix)]
    if !existed {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = existed;
    Ok(())
}

fn serialize_device_keypair(path: &Path, kp: &DeviceKeypair) -> Result<String, IdentityError> {
    let payload = PersistedDeviceKey {
        version: KEY_FILE_VERSION,
        secret_key_b64: B64_STD.encode(kp.secret_key.to_bytes()),
        node_id: kp.node_id_str(),
        name: normalize_name(&kp.name),
        legacy_device_id: kp.legacy_device_id.clone(),
    };
    serde_json::to_string_pretty(&payload).map_err(|err| IdentityError::Parse {
        path: path.to_path_buf(),
        message: err.to_string(),
    })
}

/// Atomically creates a brand-new file with restrictive permissions (`0o600` on Unix) BEFORE
/// writing any secret key bytes, avoiding any transient `0o644` exposure window.
fn write_new_secret_file(path: &Path, body: &[u8]) -> Result<(), IdentityError> {
    use std::io::Write as _;

    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(path).map_err(|source| IdentityError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    if let Err(source) = file.write_all(body).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(IdentityError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    restrict_file_permissions(path).map_err(|source| IdentityError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}

pub fn save_device_keypair(path: &Path, kp: &DeviceKeypair) -> Result<(), IdentityError> {
    ensure_parent_dir(path)?;
    let body = serialize_device_keypair(path, kp)?;

    let tmp = path.with_extension(format!("key.tmp.{}", Uuid::new_v4().simple()));
    write_new_secret_file(&tmp, body.as_bytes())?;
    if let Err(source) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(IdentityError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    restrict_file_permissions(path).map_err(|source| IdentityError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(())
}

/// Atomically persists `kp` to `path` ONLY if `path` does not already exist.
/// Returns `Ok(true)` if created by this caller, or `Ok(false)` if another concurrent caller
/// created `path` first.
fn save_device_keypair_if_absent(path: &Path, kp: &DeviceKeypair) -> Result<bool, IdentityError> {
    ensure_parent_dir(path)?;
    let body = serialize_device_keypair(path, kp)?;

    let tmp = path.with_extension(format!("key.tmp.{}", Uuid::new_v4().simple()));
    write_new_secret_file(&tmp, body.as_bytes())?;
    match fs::hard_link(&tmp, path) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp);
            restrict_file_permissions(path).map_err(|source| IdentityError::Io {
                path: path.to_path_buf(),
                source,
            })?;
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&tmp);
            Ok(false)
        }
        Err(_) => {
            // Fallback for filesystems without hard-link support: `create_new(true)` with `0o600`
            // still prevents clobbering an existing key and avoids any `0o644` window.
            let _ = fs::remove_file(&tmp);
            match write_new_secret_file(path, body.as_bytes()) {
                Ok(()) => Ok(true),
                Err(IdentityError::Io { source, .. })
                    if source.kind() == std::io::ErrorKind::AlreadyExists =>
                {
                    Ok(false)
                }
                Err(err) => Err(err),
            }
        }
    }
}

/// Load `<home>/device.key`, migrating metadata from `<home>/device.json` or an optional
/// XDG/APPDATA fallback `device.json` if present, or generating a fresh Ed25519 keypair.
pub fn load_or_create_with_legacy(
    home: &Path,
    xdg_fallback: Option<&Path>,
) -> Result<DeviceKeypair, IdentityError> {
    let key_path = device_key_path(home);
    if let Some(existing) = read_device_key_file(&key_path)? {
        return Ok(existing);
    }

    let legacy_path = legacy_device_json_path(home);
    let legacy = read_legacy_device_json(&legacy_path).or_else(|| {
        xdg_fallback
            .filter(|fallback| *fallback != legacy_path)
            .and_then(read_legacy_device_json)
    });
    let kp = if let Some(legacy) = legacy {
        DeviceKeypair {
            secret_key: SecretKey::generate(),
            name: legacy.name,
            legacy_device_id: Some(legacy.id),
        }
    } else {
        DeviceKeypair::generate(default_host_label())
    };
    if !save_device_keypair_if_absent(&key_path, &kp)? {
        if let Some(existing) = read_device_key_file(&key_path)? {
            return Ok(existing);
        }
        save_device_keypair(&key_path, &kp)?;
    }
    Ok(kp)
}

/// Load `~/.astmora/device.key`, migrating metadata from legacy `<home>/device.json` if present,
/// or generating a fresh Ed25519 keypair.
pub fn load_or_create_at(home: &Path) -> Result<DeviceKeypair, IdentityError> {
    load_or_create_with_legacy(home, None)
}

pub fn load_or_create(explicit_home: Option<&Path>) -> Result<DeviceKeypair, IdentityError> {
    let home = resolve_astmora_home(explicit_home);
    let xdg_fallback = if explicit_home.is_none() {
        xdg_legacy_device_json_path()
    } else {
        None
    };
    load_or_create_with_legacy(&home, xdg_fallback.as_deref())
}

fn hex_prefix_16(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(32);
    for b in bytes.iter().take(16) {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn normalize_home_scope(home: &Path) -> String {
    let s = home.to_string_lossy().trim().to_owned();
    let trimmed = s.trim_end_matches(['/', '\\']);
    if cfg!(windows) {
        trimmed.replace('/', "\\").to_ascii_lowercase()
    } else {
        trimmed.to_owned()
    }
}

fn read_os_raw_machine_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
            if let Ok(raw) = fs::read_to_string(path) {
                let clean = raw.trim();
                if !clean.is_empty() {
                    return Some(clean.to_owned());
                }
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        use std::process::Command;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(out) = Command::new("reg.exe")
            .args([
                "query",
                r"HKLM\SOFTWARE\Microsoft\Cryptography",
                "/v",
                "MachineGuid",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    if line.contains("MachineGuid") && line.contains("REG_SZ") {
                        if let Some(val) = line.split("REG_SZ").nth(1) {
                            let clean = val.trim();
                            if !clean.is_empty() {
                                return Some(clean.to_ascii_lowercase());
                            }
                        }
                    }
                }
            }
        }
        let host = env::var("COMPUTERNAME").unwrap_or_default();
        let cpu = env::var("PROCESSOR_IDENTIFIER").unwrap_or_default();
        let combined = format!("{}:{}", host.trim(), cpu.trim());
        if combined.len() > 2 {
            return Some(combined);
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::Command;
        if let Ok(out) = Command::new("ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output()
        {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout);
                for line in text.lines() {
                    if line.contains("IOPlatformUUID") {
                        if let Some(val) = line.split('"').nth(3) {
                            let clean = val.trim();
                            if !clean.is_empty() {
                                return Some(clean.to_ascii_lowercase());
                            }
                        }
                    }
                }
            }
        }
        None
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        None
    }
}

/// Compute a privacy-preserving, deterministic machine fingerprint (`mid_<32-hex>`) scoped
/// to `(OS machine ID, Astmora home path)` so uninstalling & reinstalling on the same physical
/// machine yields the same `machine_id`, while isolated multi-home profiles on one host stay distinct.
pub fn compute_machine_id(home: &Path) -> Option<String> {
    if let Ok(override_raw) = env::var("ASTMORA_MACHINE_ID") {
        let trimmed = override_raw.trim();
        if !trimmed.is_empty() {
            if trimmed.starts_with("mid_")
                && trimmed.len() <= 64
                && trimmed
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
            {
                return Some(trimmed.to_owned());
            }
            let digest = Sha256::digest(format!("astmora-machine-override-v1:{trimmed}").as_bytes());
            return Some(format!("mid_{}", hex_prefix_16(&digest)));
        }
    }
    let raw_os = read_os_raw_machine_id()?;
    let scope = normalize_home_scope(home);
    let material = format!(
        "astmora-machine-v1:{}:{}:{}",
        env::consts::OS,
        raw_os,
        scope
    );
    let digest = Sha256::digest(material.as_bytes());
    Some(format!("mid_{}", hex_prefix_16(&digest)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_reloads_and_sets_restrictive_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let kp1 = load_or_create_at(dir.path()).unwrap();
        let kp2 = load_or_create_at(dir.path()).unwrap();

        assert_eq!(kp1.node_id(), kp2.node_id());
        assert_eq!(kp1.legacy_device_id, None);
        assert!(device_key_path(dir.path()).is_file());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(device_key_path(dir.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn migrates_legacy_device_json_preserving_id_and_name() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_path = legacy_device_json_path(dir.path());
        fs::write(
            &legacy_path,
            r#"{"id":"dev-legacy123456","name":"My Work Laptop"}"#,
        )
        .unwrap();

        let kp = load_or_create_at(dir.path()).unwrap();
        assert_eq!(kp.legacy_device_id.as_deref(), Some("dev-legacy123456"));
        assert_eq!(kp.name, "My Work Laptop");

        let reloaded = load_or_create_at(dir.path()).unwrap();
        assert_eq!(reloaded.node_id(), kp.node_id());
        assert_eq!(reloaded.legacy_device_id, kp.legacy_device_id);
        assert_eq!(reloaded.name, "My Work Laptop");
    }

    #[test]
    fn stable_device_id_and_xdg_fallback_migration() {
        let dir = tempfile::tempdir().unwrap();
        let fresh_home = dir.path().join("fresh");
        let fresh = load_or_create_at(&fresh_home).unwrap();
        let stable_fresh = fresh.stable_device_id();
        assert_eq!(stable_fresh, fresh.node_id_str());
        assert_eq!(stable_fresh.len(), 64);
        assert!(stable_fresh
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));

        let migrated_home = dir.path().join("migrated");
        let xdg_legacy = dir.path().join("xdg").join("astmora").join("device.json");
        fs::create_dir_all(xdg_legacy.parent().unwrap()).unwrap();
        fs::write(
            &xdg_legacy,
            r#"{"id":"dev-xdg987654","name":"XDG Legacy Host"}"#,
        )
        .unwrap();

        let kp = load_or_create_with_legacy(&migrated_home, Some(&xdg_legacy)).unwrap();
        assert_eq!(kp.stable_device_id(), "dev-xdg987654");
        assert_eq!(kp.name, "XDG Legacy Host");
        assert!(device_key_path(&migrated_home).is_file());
    }

    #[test]
    fn sanitize_hostname_filters_empty_and_generic_names() {
        assert_eq!(sanitize_hostname(""), None);
        assert_eq!(sanitize_hostname("  \n"), None);
        assert_eq!(sanitize_hostname("localhost"), None);
        assert_eq!(sanitize_hostname("LOCALHOST\n"), None);
        assert_eq!(sanitize_hostname("(none)"), None);
        assert_eq!(sanitize_hostname("(NONE)\n"), None);
        assert_eq!(
            sanitize_hostname("home-server\nextra-line\n"),
            Some("home-server".to_owned())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn read_os_hostname_matches_proc_kernel_hostname_on_linux() {
        if let Ok(raw) = fs::read_to_string("/proc/sys/kernel/hostname") {
            if let Some(expected) = sanitize_hostname(&raw) {
                assert_eq!(read_os_hostname(), Some(expected));
            }
        }
    }

    #[test]
    fn concurrent_load_or_create_converges_on_single_keypair_and_restricts_new_dir() {
        let dir = tempfile::tempdir().unwrap();
        let nested_home = dir.path().join("astmora-nested");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for _ in 0..8 {
            let home = nested_home.clone();
            let b = barrier.clone();
            handles.push(std::thread::spawn(move || {
                b.wait();
                load_or_create_at(&home).unwrap().node_id()
            }));
        }
        let ids: Vec<EndpointId> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let first = ids[0];
        for id in &ids {
            assert_eq!(*id, first, "concurrent callers must converge on one identity");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(&nested_home).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            let key_mode = fs::metadata(device_key_path(&nested_home))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(key_mode, 0o600);
        }
    }
}
