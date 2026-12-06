use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

use chrono::Utc;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::{atomic_write_bytes, validate_id, DomainError};

use super::{
    blueprint::{load_blueprint, save_blueprint, AgentBlueprint},
    model_target::CanonicalModelTarget,
    pack::{CapabilityRegistry, PackManifest, TrainedSkillFrontmatter},
    sanitize::{sanitize_pack_dir, sanitize_text_check, SanitizeReport},
    trust::{
        compute_tree_sha256, sha256_text_normalized, static_scan_blueprint_yaml, static_scan_pack,
        AuditStatus, RiskLevel, SkillAuditRecord, SkillDerivedFrom, SkillMeta, SkillOrigin,
        StaleTrainedPolicy, StaticScanReport,
    },
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TapsFile {
    #[serde(default = "default_one")]
    pub schema_version: u32,
    #[serde(default)]
    pub taps: Vec<TapEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TapEntry {
    pub name: String,
    pub url: String,
    #[serde(default = "default_main_branch")]
    pub branch: String,
    #[serde(default = "default_trust_tier")]
    pub trust_tier: String,
    #[serde(default = "default_true")]
    pub auto_update_index: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LocksFile {
    #[serde(default = "default_one")]
    pub schema_version: u32,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub packages: BTreeMap<String, LockedPack>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub blueprints: BTreeMap<String, LockedBlueprint>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LockedBlueprint {
    pub source_tap: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub git_commit: String,
    pub path: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub requires_packs: Vec<String>,
    pub audit: LockAuditInfo,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LockedPack {
    pub source_tap: String,
    pub version: String,
    #[serde(default)]
    pub git_tag: String,
    #[serde(default)]
    pub git_commit: String,
    pub install_dir: String,
    pub tree_sha256: String,
    pub audit: LockAuditInfo,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<Box<LockPrevious>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LockAuditInfo {
    pub decision: String,
    pub auditor: String,
    pub audited_at: String,
    pub risk_level: RiskLevel,
    #[serde(default)]
    pub report_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LockPrevious {
    pub version: String,
    pub install_dir: String,
    pub tree_sha256: String,
    #[serde(default)]
    pub git_tag: String,
    #[serde(default)]
    pub git_commit: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TapRegistryIndex {
    #[serde(default = "default_one")]
    pub schema_version: u32,
    #[serde(default)]
    pub tap_name: String,
    #[serde(default)]
    pub repo_url: String,
    #[serde(default)]
    pub generated_at: String,
    #[serde(default)]
    pub git_commit: String,
    #[serde(default)]
    pub publisher_pubkey: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub packs: BTreeMap<String, RegistryPackEntry>,
    #[serde(default)]
    pub blueprints: BTreeMap<String, RegistryBlueprintEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RegistryPackEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub latest: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub required_tools: Vec<String>,
    #[serde(default)]
    pub versions: BTreeMap<String, RegistryVersionEntry>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RegistryVersionEntry {
    #[serde(default)]
    pub git_tag: String,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub tree_sha256: String,
    #[serde(default)]
    pub min_core_version: String,
    #[serde(default)]
    pub trained_targets: Vec<RegistryTrainedSummary>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RegistryTrainedSummary {
    #[serde(default)]
    pub skill_id: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub variant_rev: u32,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub holdout_pass_rate: Option<f64>,
    #[serde(default)]
    pub trained_pass_rate: Option<f64>,
    #[serde(default)]
    pub generic_pass_rate: Option<f64>,
    #[serde(default)]
    pub security_pass_rate: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RegistryBlueprintEntry {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub requires_packs: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SearchHit {
    pub tap: String,
    pub pack_id: String,
    pub name: String,
    pub latest: String,
    pub category: String,
    pub tags: Vec<String>,
    pub description: String,
    pub license: String,
    pub trained_targets: Vec<RegistryTrainedSummary>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StagedPackReceipt {
    pub staging_id: String,
    pub staging_dir: String,
    pub pack_id: String,
    pub version: String,
    pub source_tap: String,
    pub git_tag: String,
    pub git_commit: String,
    pub expected_tree_sha256: Option<String>,
    pub actual_tree_sha256: Option<String>,
    pub hash_matched: bool,
    pub static_scan: StaticScanReport,
}

#[derive(Clone, Debug, Serialize)]
pub struct DoctorCheck {
    pub category: String,
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct PackDoctorReport {
    pub pack_id: String,
    pub version: String,
    pub ok: bool,
    pub checks: Vec<DoctorCheck>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PromoteReport {
    pub pack_id: String,
    pub promoted_files: Vec<String>,
    pub target_dir: String,
    pub sanitize: SanitizeReport,
}

#[derive(Clone, Debug, Serialize)]
pub struct PublishReport {
    pub pack_id: String,
    pub old_version: String,
    pub new_version: String,
    pub git_tag: String,
    pub git_commit: String,
    pub tree_sha256: String,
    pub tap_repo: String,
    pub sanitize: SanitizeReport,
    #[serde(default)]
    pub pushed: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExportReport {
    pub pack_id: String,
    pub format: String,
    pub output_path: String,
    pub tree_sha256: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct BlueprintSearchHit {
    pub tap: String,
    pub blueprint_id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    pub category: String,
    pub description: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    pub requires_packs: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BlueprintInstallReport {
    pub blueprint_id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    pub source_tap: String,
    pub git_commit: String,
    pub installed_path: String,
    pub sha256: String,
    pub requires_packs: Vec<String>,
    pub missing_packs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub auto_installed_packs: Vec<LockedPack>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub static_scan: StaticScanReport,
}

#[derive(Clone, Debug, Serialize)]
pub struct BlueprintPublishReport {
    pub blueprint_id: String,
    pub name: String,
    pub category: String,
    pub git_commit: String,
    pub tap_repo: String,
    pub path: String,
    pub sha256: String,
    pub requires_packs: Vec<String>,
    #[serde(default)]
    pub pushed: bool,
}

fn default_one() -> u32 {
    1
}
fn default_main_branch() -> String {
    "main".to_owned()
}
fn default_trust_tier() -> String {
    "community".to_owned()
}
fn default_true() -> bool {
    true
}

pub fn taps_file_path(caps_root: &Path) -> PathBuf {
    caps_root.join("taps.yaml")
}

pub fn locks_file_path(caps_root: &Path) -> PathBuf {
    caps_root.join("packs.lock.yaml")
}

pub fn tap_cache_dir(caps_root: &Path) -> PathBuf {
    caps_root.join(".tap-cache")
}

pub fn load_taps(caps_root: &Path) -> Result<TapsFile, DomainError> {
    let path = taps_file_path(caps_root);
    if !path.is_file() {
        return Ok(TapsFile::default());
    }
    let raw = std::fs::read_to_string(&path)?;
    serde_yaml_ng::from_str(&raw)
        .map_err(|e| DomainError::Storage(format!("parse {}: {e}", path.display())))
}

pub fn save_taps(caps_root: &Path, taps: &TapsFile) -> Result<(), DomainError> {
    let yaml = serde_yaml_ng::to_string(taps)
        .map_err(|e| DomainError::Storage(format!("serialize taps.yaml: {e}")))?;
    atomic_write_bytes(&taps_file_path(caps_root), yaml.as_bytes())
}

pub fn load_locks(caps_root: &Path) -> Result<LocksFile, DomainError> {
    let path = locks_file_path(caps_root);
    if !path.is_file() {
        return Ok(LocksFile::default());
    }
    let raw = std::fs::read_to_string(&path)?;
    serde_yaml_ng::from_str(&raw)
        .map_err(|e| DomainError::Storage(format!("parse {}: {e}", path.display())))
}

pub fn save_locks(caps_root: &Path, locks: &mut LocksFile) -> Result<(), DomainError> {
    locks.schema_version = 1;
    locks.updated_at = Utc::now().to_rfc3339();
    let yaml = serde_yaml_ng::to_string(locks)
        .map_err(|e| DomainError::Storage(format!("serialize packs.lock.yaml: {e}")))?;
    atomic_write_bytes(&locks_file_path(caps_root), yaml.as_bytes())
}

pub fn tap_add(
    caps_root: &Path,
    name: &str,
    url: &str,
    branch: Option<&str>,
    trust_tier: Option<&str>,
) -> Result<TapEntry, DomainError> {
    validate_id(name)?;
    let url = url.trim();
    validate_tap_url(url)?;
    let branch = branch.unwrap_or("main").trim().to_owned();
    validate_git_ref(&branch)?;
    let mut file = load_taps(caps_root)?;
    let entry = TapEntry {
        name: name.to_owned(),
        url: url.to_owned(),
        branch,
        trust_tier: trust_tier
            .unwrap_or(if name == "official" { "official" } else { "community" })
            .to_owned(),
        auto_update_index: true,
    };
    file.taps.retain(|t| t.name != name);
    file.taps.push(entry.clone());
    save_taps(caps_root, &file)?;
    Ok(entry)
}

pub fn tap_remove(caps_root: &Path, name: &str) -> Result<bool, DomainError> {
    validate_id(name)?;
    let mut file = load_taps(caps_root)?;
    let before = file.taps.len();
    file.taps.retain(|t| t.name != name);
    if file.taps.len() == before {
        return Ok(false);
    }
    save_taps(caps_root, &file)?;
    let cache = tap_cache_dir(caps_root).join(name);
    if cache.exists() {
        let _ = std::fs::remove_dir_all(&cache);
    }
    Ok(true)
}

/// Sync cached `registry.json` for all taps (or one specific tap).
pub fn tap_update(
    caps_root: &Path,
    tap_filter: Option<&str>,
) -> Result<Vec<(String, TapRegistryIndex)>, DomainError> {
    let file = load_taps(caps_root)?;
    let mut updated = Vec::new();
    for tap in &file.taps {
        if let Some(filter) = tap_filter {
            if tap.name != filter {
                continue;
            }
        }
        let idx = fetch_tap_index(caps_root, tap)?;
        updated.push((tap.name.clone(), idx));
    }
    Ok(updated)
}

fn fetch_tap_index(caps_root: &Path, tap: &TapEntry) -> Result<TapRegistryIndex, DomainError> {
    validate_id(&tap.name)?;
    validate_tap_url(&tap.url)?;
    if !tap.branch.trim().is_empty() {
        validate_git_ref(&tap.branch)?;
    }
    let cache_dir = tap_cache_dir(caps_root).join(&tap.name);
    std::fs::create_dir_all(&cache_dir)?;

    let local_path = resolve_local_repo_path(&tap.url);
    let raw_json = if let Some(ref repo_dir) = local_path {
        let reg_file = repo_dir.join("registry.json");
        if reg_file.is_file() {
            std::fs::read_to_string(&reg_file)?
        } else {
            let out = run_git(
                &[
                    "-C",
                    &repo_dir.display().to_string(),
                    "show",
                    &format!("{}:registry.json", tap.branch),
                ],
                None,
            )?;
            out
        }
    } else {
        // Remote Git repo: maintain lightweight shallow mirror under .tap-cache/<name>/repo
        let mirror = cache_dir.join("repo");
        if mirror.join(".git").is_dir() {
            let _ = run_git(
                &[
                    "-C",
                    &mirror.display().to_string(),
                    "fetch",
                    "--depth=1",
                    "origin",
                    "--",
                    &tap.branch,
                ],
                None,
            )?;
            let _ = run_git(
                &["-C", &mirror.display().to_string(), "checkout", "-f", "FETCH_HEAD"],
                None,
            )?;
        } else {
            let _ = run_git(
                &[
                    "clone",
                    "--depth=1",
                    "--filter=blob:none",
                    "--sparse",
                    "-b",
                    &tap.branch,
                    "--",
                    &tap.url,
                    &mirror.display().to_string(),
                ],
                None,
            )?;
            let _ = run_git(
                &[
                    "-C",
                    &mirror.display().to_string(),
                    "sparse-checkout",
                    "set",
                    "--no-cone",
                    "--",
                    "registry.json",
                ],
                None,
            )?;
        }
        std::fs::read_to_string(mirror.join("registry.json"))?
    };

    let idx: TapRegistryIndex = serde_json::from_str(&raw_json)
        .map_err(|e| DomainError::Storage(format!("parse registry.json from tap '{}': {e}", tap.name)))?;
    atomic_write_bytes(&cache_dir.join("registry.json"), raw_json.as_bytes())?;
    Ok(idx)
}

pub fn load_cached_tap_indices(caps_root: &Path) -> Result<Vec<(String, TapRegistryIndex)>, DomainError> {
    let taps = load_taps(caps_root)?;
    let mut out = Vec::new();
    for tap in &taps.taps {
        let cached = tap_cache_dir(caps_root).join(&tap.name).join("registry.json");
        if cached.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&cached) {
                if let Ok(idx) = serde_json::from_str::<TapRegistryIndex>(&raw) {
                    out.push((tap.name.clone(), idx));
                    continue;
                }
            }
        }
        // Fallback auto-sync if local tap is directly accessible.
        if resolve_local_repo_path(&tap.url).is_some() {
            if let Ok(idx) = fetch_tap_index(caps_root, tap) {
                out.push((tap.name.clone(), idx));
            }
        }
    }
    Ok(out)
}

pub fn pack_search(caps_root: &Path, query: &str) -> Result<Vec<SearchHit>, DomainError> {
    let q = query.trim().to_ascii_lowercase();
    let indices = load_cached_tap_indices(caps_root)?;
    let mut hits = Vec::new();
    for (tap_name, idx) in indices {
        for (pack_id, entry) in idx.packs {
            let hay = format!(
                "{} {} {} {} {}",
                pack_id.to_ascii_lowercase(),
                entry.name.to_ascii_lowercase(),
                entry.category.to_ascii_lowercase(),
                entry.tags.join(" ").to_ascii_lowercase(),
                entry.description.to_ascii_lowercase()
            );
            if q.is_empty() || hay.contains(&q) {
                let trained = entry
                    .versions
                    .get(&entry.latest)
                    .map(|v| v.trained_targets.clone())
                    .unwrap_or_default();
                hits.push(SearchHit {
                    tap: tap_name.clone(),
                    pack_id,
                    name: entry.name,
                    latest: entry.latest,
                    category: entry.category,
                    tags: entry.tags,
                    description: entry.description,
                    license: entry.license,
                    trained_targets: trained,
                });
            }
        }
    }
    hits.sort_by(|a, b| a.pack_id.cmp(&b.pack_id).then(a.tap.cmp(&b.tap)));
    Ok(hits)
}

/// Fetch a pack from a configured Tap (`pack` or `tap/pack` or `pack@semver`), local `.astpack.tar.gz`,
/// or local directory into `capabilities/staging/<pack>@<ver>--<nonce>/` and run Pass 1 static scan.
pub fn pack_fetch_to_staging(
    caps_root: &Path,
    spec: &str,
) -> Result<StagedPackReceipt, DomainError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidInput("pack spec cannot be empty".into()));
    }
    let staging_root = caps_root.join("staging");
    std::fs::create_dir_all(&staging_root)?;
    let nonce = &Uuid::new_v4().simple().to_string()[..8];

    // Case 1: Local `.astpack.tar.gz` or `.tar.gz` archive or local directory
    let as_path = Path::new(trimmed);
    if as_path.is_file() && (trimmed.ends_with(".tar.gz") || trimmed.ends_with(".tgz")) {
        let staging_id = format!("archive--{nonce}");
        let staging_dir = staging_root.join(&staging_id);
        std::fs::create_dir_all(&staging_dir)?;
        let tar_bytes = match gunzip_bounded(as_path) {
            Ok(bytes) => bytes,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };
        if let Err(e) = extract_tar_bytes_safely(&tar_bytes, &staging_dir, None) {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(e);
        }
        let pack_root = unwrap_single_child_pack_dir(&staging_dir);
        let (pack_id, version) = match read_pack_id_version(&pack_root) {
            Ok(v) => v,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        };
        let final_id = format!("{pack_id}@{version}--{nonce}");
        validate_staging_id(&final_id)?;
        let final_dir = staging_root.join(&final_id);
        let moved = if pack_root != staging_dir {
            std::fs::rename(&pack_root, &final_dir).map(|_| {
                let _ = std::fs::remove_dir_all(&staging_dir);
            })
        } else {
            std::fs::rename(&staging_dir, &final_dir).map(|_| ())
        };
        if let Err(e) = moved {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(DomainError::Storage(format!("move staged archive: {e}")));
        }
        let scan = static_scan_pack(&final_dir)?;
        return Ok(StagedPackReceipt {
            staging_id: final_id,
            staging_dir: final_dir.display().to_string(),
            pack_id,
            version,
            source_tap: "local-archive".to_owned(),
            git_tag: String::new(),
            git_commit: String::new(),
            expected_tree_sha256: None,
            actual_tree_sha256: scan.tree_sha256.clone(),
            hash_matched: true,
            static_scan: scan,
        });
    } else if as_path.is_dir() && as_path.join("PACK.yaml").is_file() {
        let (pack_id, version) = read_pack_id_version(as_path)?;
        let staging_id = format!("{pack_id}@{version}--{nonce}");
        let staging_dir = staging_root.join(&staging_id);
        copy_dir_recursive(as_path, &staging_dir)?;
        let scan = static_scan_pack(&staging_dir)?;
        return Ok(StagedPackReceipt {
            staging_id,
            staging_dir: staging_dir.display().to_string(),
            pack_id,
            version,
            source_tap: "local-dir".to_owned(),
            git_tag: String::new(),
            git_commit: String::new(),
            expected_tree_sha256: None,
            actual_tree_sha256: scan.tree_sha256.clone(),
            hash_matched: true,
            static_scan: scan,
        });
    }

    // Case 2: Tap reference: `[tap/]pack[@semver]`
    let (tap_filter, rest) = match trimmed.split_once('/') {
        Some((t, r)) => (Some(t), r),
        None => (None, trimmed),
    };
    let (pack_id, ver_req_str) = match rest.split_once('@') {
        Some((p, v)) => (p.trim(), Some(v.trim())),
        None => (rest.trim(), None),
    };
    validate_id(pack_id)?;

    let taps = load_taps(caps_root)?;
    let indices = load_cached_tap_indices(caps_root)?;
    let mut chosen: Option<(TapEntry, TapRegistryIndex, String, RegistryVersionEntry)> = None;
    for (tap_name, idx) in indices {
        if let Some(tf) = tap_filter {
            if tap_name != tf {
                continue;
            }
        }
        let Some(pentry) = idx.packs.get(pack_id) else {
            continue;
        };
        let Some(tap_entry) = taps.taps.iter().find(|t| t.name == tap_name).cloned() else {
            continue;
        };
        let resolved_ver = resolve_version_in_entry(pentry, ver_req_str)?;
        let ventry = pentry
            .versions
            .get(&resolved_ver)
            .cloned()
            .ok_or_else(|| DomainError::Storage(format!("version {resolved_ver} missing")))?;
        chosen = Some((tap_entry, idx, resolved_ver, ventry));
        break;
    }

    let Some((tap_entry, idx, version, ventry)) = chosen else {
        return Err(DomainError::InvalidInput(format!(
            "pack '{spec}' not found in configured taps (try `astmora-core tap update`)"
        )));
    };
    let version = validate_pack_version(&version)?;
    validate_tap_url(&tap_entry.url)?;
    if !tap_entry.branch.trim().is_empty() {
        validate_git_ref(&tap_entry.branch)?;
    }
    if !ventry.git_tag.trim().is_empty() {
        validate_git_ref(ventry.git_tag.trim())?;
    }

    let staging_id = format!("{pack_id}@{version}--{nonce}");
    validate_staging_id(&staging_id)?;
    let staging_dir = staging_root.join(&staging_id);
    std::fs::create_dir_all(&staging_dir)?;
    let mut staging_guard = StagingDirGuard {
        path: staging_dir.clone(),
        armed: true,
    };

    let pack_rel_raw = if ventry.path.is_empty() {
        format!("packs/{pack_id}")
    } else {
        ventry.path.clone()
    };
    let pack_rel = validate_repo_rel_path(&pack_rel_raw)?;

    let git_commit = if let Some(repo_dir) = resolve_local_repo_path(&tap_entry.url) {
        let git_ref = if !ventry.git_tag.is_empty()
            && run_git(
                &[
                    "-C",
                    &repo_dir.display().to_string(),
                    "rev-parse",
                    "--verify",
                    &ventry.git_tag,
                ],
                None,
            )
            .is_ok()
        {
            ventry.git_tag.clone()
        } else {
            tap_entry.branch.clone()
        };
        let commit = run_git(
            &["-C", &repo_dir.display().to_string(), "rev-parse", &git_ref],
            None,
        )
        .unwrap_or_else(|_| idx.git_commit.clone());

        // Prefer extracting exact tagged tree via `git archive` for deterministic commit integrity.
        validate_git_ref(&git_ref)?;
        let tar_out = Command::new("git")
            .arg("-c")
            .arg("protocol.ext.allow=never")
            .args([
                "-C",
                &repo_dir.display().to_string(),
                "archive",
                "--format=tar",
                &git_ref,
                "--",
                &pack_rel,
            ])
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| DomainError::Storage(format!("git archive failed: {e}")))?;
        if tar_out.status.success() && !tar_out.stdout.is_empty() {
            if let Err(e) =
                extract_tar_bytes_safely(&tar_out.stdout, &staging_dir, Some(&pack_rel))
            {
                let _ = std::fs::remove_dir_all(&staging_dir);
                return Err(e);
            }
        } else {
            let src_pack = ensure_path_within_dir(&repo_dir, &pack_rel)?;
            copy_dir_recursive(&src_pack, &staging_dir)?;
        }
        commit.trim().to_owned()
    } else {
        // Remote Git repo: sparse checkout only the target pack folder.
        let mirror = tap_cache_dir(caps_root).join(&tap_entry.name).join("repo");
        if !mirror.join(".git").is_dir() {
            let _ = fetch_tap_index(caps_root, &tap_entry)?;
        }
        let _ = run_git(
            &[
                "-C",
                &mirror.display().to_string(),
                "sparse-checkout",
                "add",
                "--",
                &pack_rel,
            ],
            None,
        )?;
        let commit = run_git(
            &["-C", &mirror.display().to_string(), "rev-parse", "HEAD"],
            None,
        )
        .unwrap_or_else(|_| idx.git_commit.clone());
        let src_pack = ensure_path_within_dir(&mirror, &pack_rel)?;
        copy_dir_recursive(&src_pack, &staging_dir)?;
        commit.trim().to_owned()
    };

    let scan = static_scan_pack(&staging_dir)?;
    staging_guard.armed = false;
    let expected = (!ventry.tree_sha256.is_empty()).then_some(ventry.tree_sha256.clone());
    let hash_matched = match (&expected, &scan.tree_sha256) {
        (Some(exp), Some(act)) => exp == act,
        (None, Some(_)) => true,
        _ => false,
    };

    Ok(StagedPackReceipt {
        staging_id,
        staging_dir: staging_dir.display().to_string(),
        pack_id: pack_id.to_owned(),
        version,
        source_tap: tap_entry.name,
        git_tag: ventry.git_tag,
        git_commit,
        expected_tree_sha256: expected,
        actual_tree_sha256: scan.tree_sha256.clone(),
        hash_matched,
        static_scan: scan,
    })
}

/// Pass 3A: Approve a staged pack after static scan + hub audit, lock its tree SHA-256 in
/// `packs.lock.yaml`, and move atomically into read-only `capabilities/installed/<pack>@<ver>/`.
pub fn pack_approve_staging(
    caps_root: &Path,
    staging_id: &str,
    source_tap: &str,
    git_tag: &str,
    git_commit: &str,
    auditor: &str,
    report_id: &str,
    force_medium_risk: bool,
) -> Result<LockedPack, DomainError> {
    validate_staging_id(staging_id)?;
    let staging_dir = caps_root.join("staging").join(staging_id);
    reject_symlinked_path(&staging_dir)?;
    if !staging_dir.is_dir() {
        return Err(DomainError::InvalidInput(format!(
            "staging directory not found: {staging_id}"
        )));
    }
    let scan = static_scan_pack(&staging_dir)?;
    if scan.blocked {
        return Err(DomainError::InvalidInput(format!(
            "cannot approve blocked pack '{staging_id}': {:?}",
            scan.findings
        )));
    }
    if scan.risk_level >= RiskLevel::High && !force_medium_risk {
        return Err(DomainError::InvalidInput(format!(
            "cannot auto-approve high-risk pack '{staging_id}' (use adapt/rewrite path): {:?}",
            scan.findings
        )));
    }

    let (pack_id, version) = read_pack_id_version(&staging_dir)?;
    let tree_sha256 = scan
        .tree_sha256
        .clone()
        .ok_or_else(|| DomainError::Storage("missing tree_sha256".into()))?;

    let installed_rel = format!("installed/{pack_id}@{version}");
    let installed_abs = caps_root.join(&installed_rel);
    reject_symlinked_path(&caps_root.join("installed"))?;
    reject_symlinked_path(&installed_abs)?;
    if installed_abs.exists() {
        std::fs::remove_dir_all(&installed_abs)?;
    }
    if let Some(parent) = installed_abs.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::rename(&staging_dir, &installed_abs)?;

    let mut locks = load_locks(caps_root)?;
    let previous = locks.packages.get(&pack_id).and_then(|old| {
        if old.version != version || old.tree_sha256 != tree_sha256 {
            Some(Box::new(LockPrevious {
                version: old.version.clone(),
                install_dir: old.install_dir.clone(),
                tree_sha256: old.tree_sha256.clone(),
                git_tag: old.git_tag.clone(),
                git_commit: old.git_commit.clone(),
            }))
        } else {
            old.previous.clone()
        }
    });

    let locked = LockedPack {
        source_tap: source_tap.to_owned(),
        version,
        git_tag: git_tag.to_owned(),
        git_commit: git_commit.to_owned(),
        install_dir: installed_rel,
        tree_sha256,
        audit: LockAuditInfo {
            decision: "approved".to_owned(),
            auditor: auditor.to_owned(),
            audited_at: Utc::now().to_rfc3339(),
            risk_level: scan.risk_level,
            report_id: report_id.to_owned(),
        },
        previous,
    };
    locks.packages.insert(pack_id, locked.clone());
    save_locks(caps_root, &mut locks)?;
    Ok(locked)
}

/// Pass 3B: Reject and purge a staged untrusted pack immediately.
pub fn pack_reject_staging(caps_root: &Path, staging_id: &str) -> Result<bool, DomainError> {
    validate_staging_id(staging_id)?;
    let staging_dir = caps_root.join("staging").join(staging_id);
    reject_symlinked_path(&staging_dir)?;
    if !staging_dir.is_dir() {
        return Ok(false);
    }
    std::fs::remove_dir_all(&staging_dir)?;
    Ok(true)
}

/// Pass 3C: Digest & rewrite an untrusted staged skill/pack into a clean, hub-owned `adapted`
/// generic version under `capabilities/packs/<target_pack_id>/`, stripping unverified scripts
/// and recording full provenance in `meta.yaml`, then purging `staging/`.
pub fn pack_adapt_staging(
    caps_root: &Path,
    staging_id: &str,
    target_pack_id: &str,
    rewritten_skills: &BTreeMap<String, String>,
    notes: &str,
    auditor: &str,
) -> Result<PathBuf, DomainError> {
    validate_id(target_pack_id)?;
    validate_staging_id(staging_id)?;
    let staging_dir = caps_root.join("staging").join(staging_id);
    reject_symlinked_path(&staging_dir)?;
    if !staging_dir.is_dir() {
        return Err(DomainError::InvalidInput(format!(
            "staging directory not found: {staging_id}"
        )));
    }
    let (src_id, src_ver) = read_pack_id_version(&staging_dir)?;
    let src_manifest: PackManifest = serde_yaml_ng::from_str(&std::fs::read_to_string(
        staging_dir.join("PACK.yaml"),
    )?)
    .map_err(|e| DomainError::Storage(format!("parse staging PACK.yaml: {e}")))?;

    let dest_dir = caps_root.join("packs").join(target_pack_id);
    std::fs::create_dir_all(dest_dir.join("skills"))?;

    let mut new_manifest = src_manifest;
    new_manifest.id = target_pack_id.to_owned();
    // Strip unverified script exec permissions during adaptation unless explicitly re-forged.
    new_manifest.permissions.exec_scripts = Some(false);
    new_manifest.permissions.network_domains.clear();
    let manifest_yaml = serde_yaml_ng::to_string(&new_manifest)
        .map_err(|e| DomainError::Storage(e.to_string()))?;
    atomic_write_bytes(&dest_dir.join("PACK.yaml"), manifest_yaml.as_bytes())?;

    for doc_name in ["PROMPT.md", "QUALITY_BAR.md"] {
        let src_doc = staging_dir.join(doc_name);
        if src_doc.is_file() {
            std::fs::copy(&src_doc, dest_dir.join(doc_name))?;
        }
    }

    for (skill_id, clean_skill_md) in rewritten_skills {
        validate_id(skill_id)?;
        let sdir = dest_dir.join("skills").join(skill_id);
        std::fs::create_dir_all(&sdir)?;
        atomic_write_bytes(&sdir.join("SKILL.md"), clean_skill_md.as_bytes())?;
        let base_sha = sha256_text_normalized(clean_skill_md);
        let meta = SkillMeta {
            schema_version: 1,
            skill_id: skill_id.clone(),
            version: new_manifest.version.clone(),
            origin: SkillOrigin::Adapted,
            derived_from: Some(SkillDerivedFrom {
                source_tap: staging_id.to_owned(),
                source_ref: format!("{src_id}/{skill_id}@{src_ver}"),
                source_license: new_manifest.license.clone(),
                notes: notes.to_owned(),
            }),
            base_sha256: base_sha,
            audit: SkillAuditRecord {
                status: AuditStatus::Passed,
                auditor: auditor.to_owned(),
                audited_at: Utc::now().to_rfc3339(),
                static_scan_version: "1.0".to_owned(),
                risk_level: RiskLevel::Low,
                findings_count: 0,
            },
            stale_trained_policy: StaleTrainedPolicy::FallbackGeneric,
        };
        let meta_yaml = serde_yaml_ng::to_string(&meta)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        atomic_write_bytes(&sdir.join("meta.yaml"), meta_yaml.as_bytes())?;
    }

    // Verify clean adapted pack passes static scan before purging staging.
    let scan = static_scan_pack(&dest_dir)?;
    if scan.blocked {
        return Err(DomainError::InvalidInput(format!(
            "adapted pack still failed static scan: {:?}",
            scan.findings
        )));
    }
    let _ = std::fs::remove_dir_all(&staging_dir);
    Ok(dest_dir)
}

/// Rollback a locked installed pack to its `previous` version pointer in `packs.lock.yaml`.
pub fn pack_rollback(caps_root: &Path, pack_id: &str) -> Result<LockedPack, DomainError> {
    validate_id(pack_id)?;
    let mut locks = load_locks(caps_root)?;
    let current = locks.packages.get(pack_id).cloned().ok_or_else(|| {
        DomainError::InvalidInput(format!("pack '{pack_id}' is not in packs.lock.yaml"))
    })?;
    let prev = current.previous.clone().ok_or_else(|| {
        DomainError::InvalidInput(format!("pack '{pack_id}' has no previous version to rollback to"))
    })?;
    let prev_dir = validate_installed_rel_dir(caps_root, &prev.install_dir)?;
    if !prev_dir.is_dir() {
        return Err(DomainError::Storage(format!(
            "previous install dir missing: {}",
            prev_dir.display()
        )));
    }
    let actual_sha = compute_tree_sha256(&prev_dir)?;
    if actual_sha != prev.tree_sha256 {
        return Err(DomainError::InvalidInput(format!(
            "previous install dir integrity check failed: {actual_sha} != {}",
            prev.tree_sha256
        )));
    }
    let rolled = LockedPack {
        source_tap: current.source_tap,
        version: prev.version,
        git_tag: prev.git_tag,
        git_commit: prev.git_commit,
        install_dir: prev.install_dir,
        tree_sha256: prev.tree_sha256,
        audit: LockAuditInfo {
            decision: "approved".to_owned(),
            auditor: "rollback".to_owned(),
            audited_at: Utc::now().to_rfc3339(),
            risk_level: current.audit.risk_level,
            report_id: format!("rollback_from_{}", current.version),
        },
        previous: Some(Box::new(LockPrevious {
            version: current.version,
            install_dir: current.install_dir,
            tree_sha256: current.tree_sha256,
            git_tag: current.git_tag,
            git_commit: current.git_commit,
        })),
    };
    locks.packages.insert(pack_id.to_owned(), rolled.clone());
    save_locks(caps_root, &mut locks)?;
    Ok(rolled)
}

/// Comprehensive Homebrew-style `pack doctor`: checks pack dependencies (SemVer),
/// runtime CLI binaries, env_keys presence (never reading/printing values), lock hash integrity,
/// and stale trained variants.
pub fn pack_doctor(
    registry: &CapabilityRegistry,
    pack_id: &str,
    model: Option<&CanonicalModelTarget>,
) -> Result<PackDoctorReport, DomainError> {
    let pack = registry
        .load_pack_for_model(pack_id, model)?
        .ok_or_else(|| DomainError::InvalidInput(format!("pack not found: {pack_id}")))?;
    let mut checks = Vec::new();
    let caps_root = registry.root();

    // 1. Lock tree hash integrity if installed from Tap.
    if let Ok(locks) = load_locks(caps_root) {
        if let Some(locked) = locks.packages.get(pack_id) {
            match validate_installed_rel_dir(caps_root, &locked.install_dir) {
                Ok(dir) => {
                    let integrity = compute_tree_sha256(&dir)
                        .map(|actual| (actual == locked.tree_sha256, actual))
                        .unwrap_or((false, "unreadable".into()));
                    checks.push(DoctorCheck {
                        category: "integrity".into(),
                        name: "tree_sha256".into(),
                        ok: integrity.0,
                        detail: if integrity.0 {
                            format!("verified {}", locked.tree_sha256)
                        } else {
                            format!("MISMATCH: expected {}, got {}", locked.tree_sha256, integrity.1)
                        },
                    });
                }
                Err(e) => checks.push(DoctorCheck {
                    category: "integrity".into(),
                    name: "tree_sha256".into(),
                    ok: false,
                    detail: format!("rejected unsafe install_dir: {e}"),
                }),
            }
        }
    }

    // 2. Pack dependencies (SemVer check).
    for dep_spec in &pack.manifest.depends_on.packs {
        let (dep_id, req_str) = dep_spec
            .split_once('@')
            .map(|(a, b)| (a.trim(), Some(b.trim())))
            .unwrap_or((dep_spec.trim(), None));
        match registry.load_pack(dep_id)? {
            Some(dep_pack) => {
                let ver_ok = match (
                    req_str.and_then(|r| VersionReq::parse(r).ok()),
                    Version::parse(dep_pack.manifest.version.trim()).ok(),
                ) {
                    (Some(req), Some(ver)) => req.matches(&ver),
                    _ => true,
                };
                checks.push(DoctorCheck {
                    category: "pack_dep".into(),
                    name: dep_spec.clone(),
                    ok: ver_ok,
                    detail: format!("installed version {}", dep_pack.manifest.version),
                });
            }
            None => checks.push(DoctorCheck {
                category: "pack_dep".into(),
                name: dep_spec.clone(),
                ok: false,
                detail: format!("missing dependency pack '{dep_id}'"),
            }),
        }
    }

    // 3. Host runtime CLI binaries.
    for bin in &pack.manifest.depends_on.runtime_bins {
        let name = bin.name.trim();
        let (ok, detail) = if !is_safe_bin_name(name) {
            (
                false,
                "rejected unsafe runtime_bin name (must be a bare executable filename)".to_owned(),
            )
        } else {
            let found = find_executable_on_path(name);
            let base = if found {
                "available".to_owned()
            } else if !bin.install_hint.is_empty() {
                format!("missing (hint: {})", bin.install_hint)
            } else {
                "missing from PATH".to_owned()
            };
            let note = if bin.check.trim().is_empty() {
                String::new()
            } else {
                " (custom shell check ignored by zero-trust policy)".to_owned()
            };
            (found, format!("{base}{note}"))
        };
        checks.push(DoctorCheck {
            category: "runtime_bin".into(),
            name: bin.name.clone(),
            ok,
            detail,
        });
    }

    // 4. Required environment variable names (strictly presence check — NEVER read/echo values).
    for ek in &pack.manifest.depends_on.env_keys {
        let present = std::env::var_os(&ek.name).is_some_and(|v| !v.is_empty());
        checks.push(DoctorCheck {
            category: "env_key".into(),
            name: ek.name.clone(),
            ok: present || !ek.required,
            detail: if present {
                "set".into()
            } else if ek.required {
                format!("MISSING required env var ({})", ek.purpose)
            } else {
                format!("optional, not set ({})", ek.purpose)
            },
        });
    }

    // 5. Skill variant freshness / model match status.
    for trace in &pack.resolutions {
        checks.push(DoctorCheck {
            category: "skill_resolution".into(),
            name: trace.skill_id.clone(),
            ok: !trace.stale_ignored,
            detail: if trace.stale_ignored {
                format!(
                    "resolved '{}' (WARNING: stale trained variant ignored — run `pack tune`)",
                    trace.variant_kind
                )
            } else {
                format!("resolved '{}' ({})", trace.variant_kind, trace.variant_key)
            },
        });
    }

    let ok = checks.iter().all(|c| c.ok);
    Ok(PackDoctorReport {
        pack_id: pack.manifest.id,
        version: pack.manifest.version,
        ok,
        checks,
    })
}

/// Promote locally self-trained variants from `capabilities/overlays/<pack_id>/` into a writable
/// pack directory (e.g. `capabilities/packs/<pack_id>/` or a local tap pack checkout) after passing
/// the mandatory sanitizer gate and `base_sha256` verification.
pub fn pack_promote(
    registry: &CapabilityRegistry,
    pack_id: &str,
    skill_filter: Option<&str>,
    dest_pack_dir: Option<&Path>,
) -> Result<PromoteReport, DomainError> {
    validate_id(pack_id)?;
    let caps_root = registry.root();
    let overlay_dir = caps_root.join("overlays").join(pack_id);
    if !overlay_dir.is_dir() {
        return Err(DomainError::InvalidInput(format!(
            "no local overlay found for pack '{pack_id}' under {}",
            overlay_dir.display()
        )));
    }

    let san = sanitize_pack_dir(&overlay_dir)?;
    if !san.passed {
        return Err(DomainError::InvalidInput(format!(
            "overlay failed sanitization before promote: {:?}",
            san.findings
        )));
    }

    let loaded = registry
        .load_pack(pack_id)?
        .ok_or_else(|| DomainError::InvalidInput(format!("pack not found: {pack_id}")))?;
    let target_dir = match dest_pack_dir {
        Some(d) => d.to_path_buf(),
        None => {
            let native_dir = caps_root.join("packs").join(pack_id);
            if native_dir.is_dir() {
                native_dir
            } else {
                // Copy installed read-only base into writable packs/<id> so it can be published cleanly.
                copy_dir_recursive(Path::new(&loaded.root_dir), &native_dir)?;
                native_dir
            }
        }
    };

    let mut promoted_files = Vec::new();
    let overlay_skills = overlay_dir.join("skills");
    if overlay_skills.is_dir() {
        for entry in std::fs::read_dir(&overlay_skills)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let sid = entry.file_name().to_string_lossy().into_owned();
            if let Some(f) = skill_filter {
                if sid != f {
                    continue;
                }
            }
            let base_md = target_dir.join("skills").join(&sid).join("SKILL.md");
            if !base_md.is_file() {
                continue;
            }
            let actual_base_sha = sha256_text_normalized(&std::fs::read_to_string(&base_md)?);
            let trained_src = entry.path().join("trained");
            if !trained_src.is_dir() {
                continue;
            }
            let trained_dst = target_dir.join("skills").join(&sid).join("trained");
            std::fs::create_dir_all(&trained_dst)?;
            for tf in std::fs::read_dir(&trained_src)? {
                let tf = tf?;
                let p = tf.path();
                if p.extension().and_then(|s| s.to_str()) != Some("md") {
                    continue;
                }
                let raw = std::fs::read_to_string(&p)?;
                let fm = parse_trained_frontmatter_only(&raw)?;
                if fm.base_sha256 != actual_base_sha {
                    return Err(DomainError::InvalidInput(format!(
                        "cannot promote stale trained variant '{}': base_sha256 mismatch ({} != {})",
                        p.display(),
                        fm.base_sha256,
                        actual_base_sha
                    )));
                }
                let fname = tf.file_name().to_string_lossy().into_owned();
                let dst_file = trained_dst.join(&fname);
                atomic_write_bytes(&dst_file, raw.as_bytes())?;
                promoted_files.push(format!("skills/{sid}/trained/{fname}"));
            }
        }
    }

    if promoted_files.is_empty() {
        return Err(DomainError::InvalidInput(format!(
            "no trained variants found in overlay for pack '{pack_id}'"
        )));
    }

    Ok(PromoteReport {
        pack_id: pack_id.to_owned(),
        promoted_files,
        target_dir: target_dir.display().to_string(),
        sanitize: san,
    })
}

/// Publish a pack (including promoted local overlays) into a local Git Tap repository:
/// sanitize -> static scan -> bump SemVer -> update CHANGELOG -> rebuild registry.json ->
/// git commit + single-pack tag `packs/<pack_id>/v<new_ver>`.
pub fn pack_publish_to_tap(
    registry: &CapabilityRegistry,
    pack_id: &str,
    tap_name: &str,
    bump: &str,
    changelog_note: Option<&str>,
) -> Result<PublishReport, DomainError> {
    validate_id(pack_id)?;
    let caps_root = registry.root();
    let taps = load_taps(caps_root)?;
    let tap = taps
        .taps
        .iter()
        .find(|t| t.name == tap_name)
        .ok_or_else(|| DomainError::InvalidInput(format!("tap not found: {tap_name}")))?;
    let tap_repo = resolve_local_repo_path(&tap.url).ok_or_else(|| {
        DomainError::InvalidInput(format!(
            "direct publish requires a local git tap checkout (url={})",
            tap.url
        ))
    })?;

    // Resolve source pack (promote overlay automatically if present).
    let loaded = registry
        .load_pack(pack_id)?
        .ok_or_else(|| DomainError::InvalidInput(format!("pack not found: {pack_id}")))?;
    let staging_pub = caps_root
        .join("staging")
        .join(format!("publish-{pack_id}-{}", &Uuid::new_v4().simple().to_string()[..8]));
    copy_dir_recursive(Path::new(&loaded.root_dir), &staging_pub)?;

    let overlay_dir = caps_root.join("overlays").join(pack_id);
    if overlay_dir.is_dir() {
        let _ = pack_promote(registry, pack_id, None, Some(&staging_pub))?;
    }

    // Mandatory pre-publish sanitization + static security scan.
    let sanitize = sanitize_pack_dir(&staging_pub)?;
    if !sanitize.passed {
        let _ = std::fs::remove_dir_all(&staging_pub);
        return Err(DomainError::InvalidInput(format!(
            "publish blocked by sanitizer: {:?}",
            sanitize.findings
        )));
    }
    let scan = static_scan_pack(&staging_pub)?;
    if scan.blocked || !scan.passed {
        let _ = std::fs::remove_dir_all(&staging_pub);
        return Err(DomainError::InvalidInput(format!(
            "publish blocked by static security scan: {:?}",
            scan.findings
        )));
    }

    // Bump version in PACK.yaml monotonically against BOTH local manifest and any already-published
    // version inside the target Tap repo so repeated publishes never collide on the same SemVer tag!
    let manifest_path = staging_pub.join("PACK.yaml");
    let mut manifest: PackManifest =
        serde_yaml_ng::from_str(&std::fs::read_to_string(&manifest_path)?)
            .map_err(|e| DomainError::Storage(format!("parse PACK.yaml: {e}")))?;
    let mut old_version = manifest.version.clone();
    let existing_tap_manifest = tap_repo.join("packs").join(pack_id).join("PACK.yaml");
    if existing_tap_manifest.is_file() {
        if let Ok(raw_existing) = std::fs::read_to_string(&existing_tap_manifest) {
            if let Ok(existing_m) = serde_yaml_ng::from_str::<PackManifest>(&raw_existing) {
                let v_local = Version::parse(old_version.trim()).ok();
                let v_tap = Version::parse(existing_m.version.trim()).ok();
                if let (Some(vl), Some(vt)) = (v_local, v_tap) {
                    if vt > vl {
                        old_version = existing_m.version;
                    }
                }
            }
        }
    }
    let new_version = bump_semver(&old_version, bump)?;
    manifest.version = new_version.clone();
    let manifest_yaml = serde_yaml_ng::to_string(&manifest)
        .map_err(|e| DomainError::Storage(e.to_string()))?;
    atomic_write_bytes(&manifest_path, manifest_yaml.as_bytes())?;

    // Update meta.yaml base_sha256 & version cleanly.
    let skills_dir = staging_pub.join("skills");
    if skills_dir.is_dir() {
        for entry in std::fs::read_dir(&skills_dir)? {
            let entry = entry?;
            let sdir = entry.path();
            let smd = sdir.join("SKILL.md");
            let meta_path = sdir.join("meta.yaml");
            if smd.is_file() && meta_path.is_file() {
                if let Ok(mut meta) =
                    serde_yaml_ng::from_str::<SkillMeta>(&std::fs::read_to_string(&meta_path)?)
                {
                    meta.version = new_version.clone();
                    meta.base_sha256 = sha256_text_normalized(&std::fs::read_to_string(&smd)?);
                    if let Ok(y) = serde_yaml_ng::to_string(&meta) {
                        atomic_write_bytes(&meta_path, y.as_bytes())?;
                    }
                }
            }
        }
    }

    // Append CHANGELOG.md.
    let changelog_path = staging_pub.join("CHANGELOG.md");
    let prev_log = std::fs::read_to_string(&changelog_path).unwrap_or_else(|_| "# Changelog\n".into());
    let note = changelog_note.unwrap_or("Published verified pack update with model-trained variants.");
    let entry_block = format!("\n## {new_version} ({})\n- {note}\n", Utc::now().format("%Y-%m-%d"));
    let updated_log = if let Some(idx) = prev_log.find("\n## ") {
        format!("{}{}{}", &prev_log[..idx], entry_block, &prev_log[idx..])
    } else {
        format!("{}{}", prev_log.trim_end(), entry_block)
    };
    atomic_write_bytes(&changelog_path, updated_log.as_bytes())?;

    let tree_sha256 = compute_tree_sha256(&staging_pub)?;

    // Copy into target tap repository under `packs/<pack_id>/`.
    let tap_pack_dir = tap_repo.join("packs").join(pack_id);
    if tap_pack_dir.exists() {
        std::fs::remove_dir_all(&tap_pack_dir)?;
    }
    copy_dir_recursive(&staging_pub, &tap_pack_dir)?;
    let _ = std::fs::remove_dir_all(&staging_pub);

    // Rebuild registry.json (using build_registry.py if present, else native Rust builder).
    let py_builder = tap_repo.join("tools/build_registry.py");
    if py_builder.is_file() {
        let out = Command::new("python3")
            .args([
                &py_builder.display().to_string(),
                "--repo-root",
                &tap_repo.display().to_string(),
                "--tap-name",
                tap_name,
            ])
            .output()
            .map_err(|e| DomainError::Storage(format!("run build_registry.py: {e}")))?;
        if !out.status.success() {
            return Err(DomainError::Storage(format!(
                "build_registry.py failed: {}",
                String::from_utf8_lossy(&out.stderr)
            )));
        }
    } else {
        rebuild_tap_registry_native(&tap_repo, tap_name, &tap.url)?;
    }

    let git_tag = format!("packs/{pack_id}/v{new_version}");
    let _ = run_git(&["-C", &tap_repo.display().to_string(), "add", "-A"], None)?;
    let _ = run_git(
        &[
            "-C",
            &tap_repo.display().to_string(),
            "commit",
            "-m",
            &format!("chore(pack): publish {pack_id} v{new_version}"),
        ],
        None,
    )?;
    let _ = run_git(
        &["-C", &tap_repo.display().to_string(), "tag", "-f", &git_tag],
        None,
    )?;
    let git_commit = run_git(&["-C", &tap_repo.display().to_string(), "rev-parse", "HEAD"], None)?
        .trim()
        .to_owned();
    let pushed = maybe_auto_push_tap(&tap_repo, &tap.branch, Some(&git_tag))?;

    // Refresh local tap cache immediately.
    let _ = fetch_tap_index(caps_root, tap);

    Ok(PublishReport {
        pack_id: pack_id.to_owned(),
        old_version,
        new_version,
        git_tag,
        git_commit,
        tree_sha256,
        tap_repo: tap_repo.display().to_string(),
        sanitize,
        pushed,
    })
}

/// Export a sanitized pack either as `.astpack.tar.gz` or clean `agentskills.io` folder.
pub fn pack_export(
    registry: &CapabilityRegistry,
    pack_id: &str,
    format: &str,
    output_path: &Path,
) -> Result<ExportReport, DomainError> {
    let loaded = registry
        .load_pack(pack_id)?
        .ok_or_else(|| DomainError::InvalidInput(format!("pack not found: {pack_id}")))?;
    let src_dir = Path::new(&loaded.root_dir);
    let san = sanitize_pack_dir(src_dir)?;
    if !san.passed {
        return Err(DomainError::InvalidInput(format!(
            "export blocked by sanitizer: {:?}",
            san.findings
        )));
    }
    let tree_sha256 = compute_tree_sha256(src_dir)?;

    match format.trim().to_ascii_lowercase().as_str() {
        "astpack" | "tar" | "tgz" => {
            let out_abs = if output_path.is_absolute() {
                output_path.to_path_buf()
            } else {
                std::env::current_dir()?.join(output_path)
            };
            if out_abs.as_os_str().to_string_lossy().starts_with('-') {
                return Err(DomainError::InvalidInput(
                    "export output path must not start with '-'".into(),
                ));
            }
            if let Some(parent) = out_abs.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            let parent_dir = src_dir.parent().unwrap_or(src_dir);
            let dir_name = src_dir
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(pack_id);
            let status = Command::new("tar")
                .args([
                    "-czf",
                    &out_abs.display().to_string(),
                    "-C",
                    &parent_dir.display().to_string(),
                    "--",
                    dir_name,
                ])
                .status()
                .map_err(|e| DomainError::Storage(format!("tar export failed: {e}")))?;
            if !status.success() {
                return Err(DomainError::Storage("tar export exited non-zero".into()));
            }
        }
        "agentskills" => {
            // Export pure generic SKILL.md + scripts/ compatible with external tools (Claude Code / Codex).
            std::fs::create_dir_all(output_path)?;
            let skills_src = src_dir.join("skills");
            if skills_src.is_dir() {
                for entry in std::fs::read_dir(&skills_src)? {
                    let entry = entry?;
                    if !entry.file_type()?.is_dir() {
                        continue;
                    }
                    let sid = entry.file_name().to_string_lossy().into_owned();
                    let smd = entry.path().join("SKILL.md");
                    if !smd.is_file() {
                        continue;
                    }
                    let dst_skill = output_path.join(format!("{pack_id}-{sid}"));
                    std::fs::create_dir_all(&dst_skill)?;
                    std::fs::copy(&smd, dst_skill.join("SKILL.md"))?;
                    let s_scripts = entry.path().join("scripts");
                    if s_scripts.is_dir() {
                        copy_dir_recursive(&s_scripts, &dst_skill.join("scripts"))?;
                    }
                }
            }
        }
        other => {
            return Err(DomainError::InvalidInput(format!(
                "unsupported export format '{other}' (expected astpack | agentskills)"
            )));
        }
    }

    Ok(ExportReport {
        pack_id: pack_id.to_owned(),
        format: format.to_owned(),
        output_path: output_path.display().to_string(),
        tree_sha256,
    })
}

/// Search specialist agent blueprints across all cached Tap indices.
pub fn blueprint_search(
    caps_root: &Path,
    query: &str,
) -> Result<Vec<BlueprintSearchHit>, DomainError> {
    let q = query.trim().to_ascii_lowercase();
    let indices = load_cached_tap_indices(caps_root)?;
    let mut hits = Vec::new();
    for (tap_name, idx) in indices {
        for (bp_id, entry) in idx.blueprints {
            let haystack = format!(
                "{} {} {} {} {}",
                bp_id.to_ascii_lowercase(),
                entry.name.to_ascii_lowercase(),
                entry.category.to_ascii_lowercase(),
                entry.description.to_ascii_lowercase(),
                entry.requires_packs.join(" ").to_ascii_lowercase()
            );
            if !q.is_empty() && !haystack.contains(&q) {
                continue;
            }
            hits.push(BlueprintSearchHit {
                tap: tap_name.clone(),
                blueprint_id: bp_id,
                name: entry.name,
                version: if entry.version.trim().is_empty() {
                    "1.0.0".to_owned()
                } else {
                    entry.version
                },
                category: entry.category,
                description: entry.description,
                path: entry.path,
                permission_mode: entry.permission_mode,
                requires_packs: entry.requires_packs,
            });
        }
    }
    hits.sort_by(|a, b| a.blueprint_id.cmp(&b.blueprint_id).then(a.tap.cmp(&b.tap)));
    Ok(hits)
}

/// Zero-trust fetch & install a specialist AgentBlueprint from a configured Tap repository.
/// Spec format: `<blueprint_id>` or `<tap>/<blueprint_id>`.
/// Enforces YAML validation, downward-only permission validation, privacy sanitization, and Pass-1
/// static security scan before materializing into `capabilities/blueprints/<id>.yaml` and recording
/// in `packs.lock.yaml`. Does not auto-install missing dependency packs (use
/// [`blueprint_install_from_tap_with_deps`] for cascading zero-trust dependency installation).
pub fn blueprint_install_from_tap(
    caps_root: &Path,
    spec: &str,
    auditor: &str,
) -> Result<BlueprintInstallReport, DomainError> {
    blueprint_install_from_tap_with_deps(caps_root, spec, auditor, false)
}

/// Zero-trust fetch & install a specialist AgentBlueprint from a configured Tap repository,
/// optionally cascading zero-trust staging + static-scan + lock installation for any missing
/// `capability_packs` declared by the blueprint (preserving `@version` constraints while stripping
/// `[skill]` subsets).
pub fn blueprint_install_from_tap_with_deps(
    caps_root: &Path,
    spec: &str,
    auditor: &str,
    auto_install_packs: bool,
) -> Result<BlueprintInstallReport, DomainError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidInput("empty blueprint spec".into()));
    }
    let (tap_filter, bp_id) = match trimmed.split_once('/') {
        Some((tap, rest)) => (Some(tap.trim()), rest.trim()),
        None => (None, trimmed),
    };
    validate_id(bp_id)?;

    let taps = load_taps(caps_root)?;
    let indices = load_cached_tap_indices(caps_root)?;
    let mut chosen: Option<(TapEntry, TapRegistryIndex, RegistryBlueprintEntry)> = None;
    for (tap_name, idx) in indices {
        if let Some(tf) = tap_filter {
            if tap_name != tf {
                continue;
            }
        }
        let Some(entry) = idx.blueprints.get(bp_id).cloned() else {
            continue;
        };
        let Some(tap_entry) = taps.taps.iter().find(|t| t.name == tap_name).cloned() else {
            continue;
        };
        chosen = Some((tap_entry, idx, entry));
        break;
    }

    let Some((tap_entry, idx, entry)) = chosen else {
        return Err(DomainError::InvalidInput(format!(
            "blueprint '{spec}' not found in configured taps (run tap_update first)"
        )));
    };

    let rel_path_raw = if entry.path.trim().is_empty() {
        format!("blueprints/{bp_id}.yaml")
    } else {
        entry.path.trim().to_owned()
    };
    let rel_path = validate_repo_rel_path(&rel_path_raw)?;
    validate_tap_url(&tap_entry.url)?;
    if !tap_entry.branch.trim().is_empty() {
        validate_git_ref(&tap_entry.branch)?;
    }

    let (raw_yaml, git_commit) = if let Some(repo_dir) = resolve_local_repo_path(&tap_entry.url) {
        let repo_str = repo_dir.display().to_string();
        let src_file = ensure_path_within_dir(&repo_dir, &rel_path)?;
        let content = if src_file.is_file() {
            std::fs::read_to_string(&src_file)?
        } else {
            let br = if tap_entry.branch.trim().is_empty() {
                "HEAD"
            } else {
                tap_entry.branch.trim()
            };
            run_git(&["-C", &repo_str, "show", &format!("{br}:{rel_path}")], None).map_err(|_| {
                DomainError::InvalidInput(format!(
                    "blueprint file missing in tap repo (working tree & branch '{br}'): {rel_path}"
                ))
            })?
        };
        let commit = run_git(&["-C", &repo_str, "rev-parse", &tap_entry.branch], None)
            .or_else(|_| run_git(&["-C", &repo_str, "rev-parse", "HEAD"], None))
            .unwrap_or_else(|_| idx.git_commit.clone())
            .trim()
            .to_owned();
        (content, commit)
    } else {
        let mirror = tap_cache_dir(caps_root).join(&tap_entry.name).join("repo");
        if !mirror.is_dir() {
            let _ = fetch_tap_index(caps_root, &tap_entry)?;
        }
        let _ = run_git(
            &[
                "-C",
                &mirror.display().to_string(),
                "sparse-checkout",
                "add",
                "--",
                &rel_path,
            ],
            None,
        );
        let src_file = ensure_path_within_dir(&mirror, &rel_path)?;
        if !src_file.is_file() {
            return Err(DomainError::InvalidInput(format!(
                "blueprint file missing in tap cache: {}",
                src_file.display()
            )));
        }
        let commit = run_git(&["-C", &mirror.display().to_string(), "rev-parse", "HEAD"], None)
            .unwrap_or_else(|_| idx.git_commit.clone())
            .trim()
            .to_owned();
        (std::fs::read_to_string(&src_file)?, commit)
    };

    // Parse & validate Blueprint YAML (including downward-only permission_mode check).
    let mut bp: AgentBlueprint = serde_yaml_ng::from_str(&raw_yaml)
        .map_err(|e| DomainError::InvalidInput(format!("invalid blueprint YAML '{bp_id}': {e}")))?;
    if bp.id.trim().is_empty() {
        bp.id = bp_id.to_owned();
    }
    validate_id(&bp.id)?;
    bp.permission_mode =
        super::blueprint::normalize_blueprint_permission_mode(bp.permission_mode.as_deref())?;
    let bp_version = bp.effective_version().to_owned();

    // Enforce Pass-1 sanitization & blueprint-specific static security scan.
    let san_findings = sanitize_text_check(&rel_path, &raw_yaml);
    if !san_findings.is_empty() {
        return Err(DomainError::InvalidInput(format!(
            "blueprint '{bp_id}' failed sanitization gate: {san_findings:?}"
        )));
    }
    let static_scan = static_scan_blueprint_yaml(&rel_path, &raw_yaml);
    if static_scan.blocked || !static_scan.passed {
        return Err(DomainError::InvalidInput(format!(
            "blueprint '{bp_id}' blocked by static security scan: {:?}",
            static_scan.findings
        )));
    }

    let sha256 = sha256_text_normalized(&raw_yaml);
    let dest_dir = caps_root.join("blueprints");
    std::fs::create_dir_all(&dest_dir)?;
    let dest_file = dest_dir.join(format!("{}.yaml", bp.id));
    atomic_write_bytes(&dest_file, raw_yaml.as_bytes())?;

    // Check which required packs are not yet locally available (deduplicated by base pack ID).
    let reg = CapabilityRegistry::new(caps_root);
    let mut missing_specs: Vec<(String, String)> = Vec::new();
    for raw_pack in &bp.capability_packs {
        let pid = super::pack::parse_capability_id(raw_pack).unwrap_or(raw_pack.as_str());
        if missing_specs.iter().any(|(existing, _)| existing == pid) {
            continue;
        }
        if reg.load_pack(pid)?.is_none() {
            let install_spec = super::pack::strip_pack_subset(raw_pack);
            missing_specs.push((pid.to_owned(), install_spec.to_owned()));
        }
    }

    let mut auto_installed_packs = Vec::new();
    let mut warnings = Vec::new();
    let mut missing_packs = Vec::new();

    if auto_install_packs {
        for (pid, install_spec) in missing_specs {
            let preferred = if install_spec.contains('/') {
                install_spec.clone()
            } else {
                format!("{}/{}", tap_entry.name, install_spec)
            };
            let staged_res = pack_fetch_to_staging(caps_root, &preferred).or_else(|first_err| {
                if preferred != install_spec {
                    pack_fetch_to_staging(caps_root, &install_spec).map_err(|_| first_err)
                } else {
                    Err(first_err)
                }
            });
            match staged_res {
                Ok(receipt) => {
                    if !receipt.hash_matched {
                        let _ = pack_reject_staging(caps_root, &receipt.staging_id);
                        warnings.push(format!(
                            "required pack '{pid}' rejected: tree_sha256 mismatch (expected={:?}, actual={:?})",
                            receipt.expected_tree_sha256, receipt.actual_tree_sha256
                        ));
                        missing_packs.push(pid);
                        continue;
                    }
                    if receipt.static_scan.blocked || !receipt.static_scan.passed {
                        let _ = pack_reject_staging(caps_root, &receipt.staging_id);
                        warnings.push(format!(
                            "required pack '{pid}' blocked by Pass 1 static security scan ({} findings)",
                            receipt.static_scan.findings.len()
                        ));
                        missing_packs.push(pid);
                        continue;
                    }
                    let rep_id = format!(
                        "bp_dep_{}_{}",
                        bp.id,
                        &Uuid::new_v4().simple().to_string()[..6]
                    );
                    match pack_approve_staging(
                        caps_root,
                        &receipt.staging_id,
                        &receipt.source_tap,
                        &receipt.git_tag,
                        &receipt.git_commit,
                        auditor,
                        &rep_id,
                        false,
                    ) {
                        Ok(locked) => auto_installed_packs.push(locked),
                        Err(e) => {
                            let _ = pack_reject_staging(caps_root, &receipt.staging_id);
                            warnings.push(format!("failed approving required pack '{pid}': {e}"));
                            missing_packs.push(pid);
                        }
                    }
                }
                Err(e) => {
                    warnings.push(format!(
                        "failed fetching required pack '{pid}' (spec='{install_spec}'): {e}"
                    ));
                    missing_packs.push(pid);
                }
            }
        }
    } else {
        missing_packs = missing_specs.into_iter().map(|(pid, _)| pid).collect();
    }

    let mut locks = load_locks(caps_root)?;
    locks.blueprints.insert(
        bp.id.clone(),
        LockedBlueprint {
            source_tap: tap_entry.name.clone(),
            version: bp_version.clone(),
            git_commit: git_commit.clone(),
            path: format!("blueprints/{}.yaml", bp.id),
            sha256: sha256.clone(),
            permission_mode: bp.permission_mode.clone(),
            requires_packs: bp.capability_packs.clone(),
            audit: LockAuditInfo {
                decision: "approved".into(),
                auditor: auditor.to_owned(),
                audited_at: Utc::now().to_rfc3339(),
                risk_level: static_scan.risk_level,
                report_id: format!("bp-{}", &Uuid::new_v4().simple().to_string()[..8]),
            },
        },
    );
    save_locks(caps_root, &mut locks)?;

    Ok(BlueprintInstallReport {
        blueprint_id: bp.id.clone(),
        name: bp.name.clone(),
        version: bp_version,
        category: bp.effective_category(),
        permission_mode: bp.permission_mode,
        source_tap: tap_entry.name,
        git_commit,
        installed_path: dest_file.display().to_string(),
        sha256,
        requires_packs: bp.capability_packs,
        missing_packs,
        auto_installed_packs,
        warnings,
        static_scan,
    })
}

/// Publish a sanitized, statically verified AgentBlueprint into a local Git Tap repository:
/// sanitize -> static scan -> write `blueprints/<id>.yaml` -> rebuild `registry.json` -> git commit.
pub fn blueprint_publish_to_tap(
    registry: &CapabilityRegistry,
    blueprint_id: &str,
    tap_name: &str,
    commit_note: Option<&str>,
) -> Result<BlueprintPublishReport, DomainError> {
    validate_id(blueprint_id)?;
    let caps_root = registry.root();
    let taps = load_taps(caps_root)?;
    let tap = taps
        .taps
        .iter()
        .find(|t| t.name == tap_name)
        .ok_or_else(|| DomainError::InvalidInput(format!("tap not found: {tap_name}")))?;
    let tap_repo = resolve_local_repo_path(&tap.url).ok_or_else(|| {
        DomainError::InvalidInput(format!(
            "direct publish requires a local git tap checkout (url={})",
            tap.url
        ))
    })?;

    let mut bp = registry
        .load_blueprint(blueprint_id)?
        .ok_or_else(|| DomainError::InvalidInput(format!("blueprint not found: {blueprint_id}")))?;
    bp.source_path = String::new();
    let raw_yaml = serde_yaml_ng::to_string(&bp)
        .map_err(|e| DomainError::Storage(format!("serialize blueprint yaml: {e}")))?;

    let rel_path = format!("blueprints/{}.yaml", bp.id);
    let san_findings = sanitize_text_check(&rel_path, &raw_yaml);
    if !san_findings.is_empty() {
        return Err(DomainError::InvalidInput(format!(
            "blueprint publish blocked by sanitizer: {san_findings:?}"
        )));
    }
    let scan = static_scan_blueprint_yaml(&rel_path, &raw_yaml);
    if scan.blocked || !scan.passed {
        return Err(DomainError::InvalidInput(format!(
            "blueprint publish blocked by static security scan: {:?}",
            scan.findings
        )));
    }

    let tap_bp_dir = tap_repo.join("blueprints");
    std::fs::create_dir_all(&tap_bp_dir)?;
    let _ = save_blueprint(&tap_bp_dir, bp.clone())?;
    let saved_raw = std::fs::read_to_string(tap_bp_dir.join(format!("{}.yaml", bp.id)))?;
    let sha256 = sha256_text_normalized(&saved_raw);

    let py_builder = tap_repo.join("tools/build_registry.py");
    if py_builder.is_file() {
        let out = Command::new("python3")
            .args([
                &py_builder.display().to_string(),
                "--repo-root",
                &tap_repo.display().to_string(),
                "--tap-name",
                tap_name,
            ])
            .output()
            .map_err(|e| DomainError::Storage(format!("run build_registry.py: {e}")))?;
        if !out.status.success() {
            return Err(DomainError::Storage(format!(
                "build_registry.py failed: {}",
                String::from_utf8_lossy(&out.stderr)
            )));
        }
    } else {
        rebuild_tap_registry_native(&tap_repo, tap_name, &tap.url)?;
    }

    let repo_str = tap_repo.display().to_string();
    let status_out = run_git(&["-C", &repo_str, "status", "--porcelain"], None)?;
    if !status_out.trim().is_empty() {
        let _ = run_git(&["-C", &repo_str, "add", "-A"], None)?;
        let msg = commit_note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| format!("chore(blueprint): publish {}", bp.id));
        let _ = run_git(&["-C", &repo_str, "commit", "-m", &msg], None)?;
    }
    let git_commit = run_git(&["-C", &repo_str, "rev-parse", "HEAD"], None)?
        .trim()
        .to_owned();
    let pushed = maybe_auto_push_tap(&tap_repo, &tap.branch, None)?;

    let _ = fetch_tap_index(caps_root, tap);

    Ok(BlueprintPublishReport {
        blueprint_id: bp.id.clone(),
        name: bp.name.clone(),
        category: bp.effective_category(),
        git_commit,
        tap_repo: repo_str,
        path: rel_path,
        sha256,
        requires_packs: bp.capability_packs,
        pushed,
    })
}

/// Optional cross-host Git Tap sync: when `ASTMORA_TAP_AUTO_PUSH` is enabled (`1`/`true`/`yes`)
/// and the local Tap checkout has an `origin` remote, automatically push branch + tag so remote
/// `astmora-app` instances immediately see newly published packs & blueprints.
fn maybe_auto_push_tap(
    tap_repo: &Path,
    branch: &str,
    git_tag: Option<&str>,
) -> Result<bool, DomainError> {
    let enabled = std::env::var("ASTMORA_TAP_AUTO_PUSH")
        .ok()
        .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    if !enabled {
        return Ok(false);
    }
    let repo_str = tap_repo.display().to_string();
    let has_origin = run_git(&["-C", &repo_str, "remote", "get-url", "origin"], None).is_ok();
    if !has_origin {
        return Ok(false);
    }
    let br = if branch.trim().is_empty() { "main" } else { branch.trim() };
    validate_git_ref(br)?;
    if let Some(tag) = git_tag {
        validate_git_ref(tag.trim())?;
    }
    let _ = run_git(&["-C", &repo_str, "push", "origin", br], None)?;
    if let Some(tag) = git_tag {
        let _ = run_git(&["-C", &repo_str, "push", "origin", tag, "--force"], None)?;
    }
    Ok(true)
}

fn rebuild_tap_registry_native(
    tap_repo: &Path,
    tap_name: &str,
    repo_url: &str,
) -> Result<(), DomainError> {
    let mut packs = BTreeMap::new();
    let packs_dir = tap_repo.join("packs");
    if packs_dir.is_dir() {
        for entry in std::fs::read_dir(&packs_dir)? {
            let entry = entry?;
            let pdir = entry.path();
            let mp = pdir.join("PACK.yaml");
            if !mp.is_file() {
                continue;
            }
            let manifest: PackManifest = serde_yaml_ng::from_str(&std::fs::read_to_string(&mp)?)
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let tree_sha = compute_tree_sha256(&pdir)?;
            let mut versions = BTreeMap::new();
            versions.insert(
                manifest.version.clone(),
                RegistryVersionEntry {
                    git_tag: format!("packs/{}/v{}", manifest.id, manifest.version),
                    path: format!("packs/{}", manifest.id),
                    tree_sha256: tree_sha,
                    min_core_version: manifest.compatibility.min_core_version.clone(),
                    trained_targets: Vec::new(),
                },
            );
            let category = if manifest.category.trim().is_empty() {
                super::pack::infer_pack_category(
                    &manifest.id,
                    &manifest.name,
                    &manifest.description,
                )
            } else {
                manifest.category.trim().to_owned()
            };
            packs.insert(
                manifest.id.clone(),
                RegistryPackEntry {
                    name: manifest.name,
                    latest: manifest.version,
                    category,
                    tags: manifest.tags,
                    description: manifest.description,
                    license: manifest.license,
                    required_tools: manifest.required_tools,
                    versions,
                },
            );
        }
    }
    let mut blueprints = BTreeMap::new();
    let bp_dir = tap_repo.join("blueprints");
    if bp_dir.is_dir() {
        for entry in std::fs::read_dir(&bp_dir)? {
            let entry = entry?;
            let path = entry.path();
            let ext = path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.to_ascii_lowercase());
            if !matches!(ext.as_deref(), Some("yaml") | Some("yml")) {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if let Ok(Some(bp)) = load_blueprint(&bp_dir, stem) {
                let fname = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(stem)
                    .to_owned();
                blueprints.insert(
                    bp.id.clone(),
                    RegistryBlueprintEntry {
                        name: bp.name.clone(),
                        version: bp.effective_version().to_owned(),
                        category: bp.effective_category(),
                        description: bp.description.clone(),
                        path: format!("blueprints/{fname}"),
                        permission_mode: bp.permission_mode.clone(),
                        requires_packs: bp.capability_packs,
                    },
                );
            }
        }
    }
    let idx = TapRegistryIndex {
        schema_version: 1,
        tap_name: tap_name.to_owned(),
        repo_url: repo_url.to_owned(),
        generated_at: Utc::now().to_rfc3339(),
        git_commit: run_git(&["-C", &tap_repo.display().to_string(), "rev-parse", "HEAD"], None)
            .unwrap_or_default()
            .trim()
            .to_owned(),
        publisher_pubkey: None,
        signature: None,
        packs,
        blueprints,
    };
    let json = serde_json::to_string_pretty(&idx)?;
    atomic_write_bytes(&tap_repo.join("registry.json"), format!("{json}\n").as_bytes())
}

fn parse_trained_frontmatter_only(raw: &str) -> Result<TrainedSkillFrontmatter, DomainError> {
    let trimmed = raw.trim_start_matches('\u{feff}');
    let rest = trimmed
        .strip_prefix("---\n")
        .or_else(|| trimmed.strip_prefix("---\r\n"))
        .ok_or_else(|| DomainError::InvalidInput("trained variant missing YAML frontmatter".into()))?;
    let end = rest
        .find("\n---")
        .ok_or_else(|| DomainError::InvalidInput("unterminated YAML frontmatter".into()))?;
    serde_yaml_ng::from_str(&rest[..end])
        .map_err(|e| DomainError::InvalidInput(format!("parse trained frontmatter: {e}")))
}

fn bump_semver(current: &str, bump: &str) -> Result<String, DomainError> {
    let mut ver = Version::parse(current.trim()).unwrap_or_else(|_| Version::new(0, 1, 0));
    match bump.trim().to_ascii_lowercase().as_str() {
        "" | "patch" => ver.patch += 1,
        "minor" => {
            ver.minor += 1;
            ver.patch = 0;
        }
        "major" => {
            ver.major += 1;
            ver.minor = 0;
            ver.patch = 0;
        }
        "none" | "keep" => {}
        explicit => {
            let parsed = Version::parse(explicit).map_err(|e| {
                DomainError::InvalidInput(format!("invalid bump/version '{explicit}': {e}"))
            })?;
            ver = parsed;
        }
    }
    Ok(ver.to_string())
}

fn resolve_version_in_entry(
    entry: &RegistryPackEntry,
    req_raw: Option<&str>,
) -> Result<String, DomainError> {
    let Some(req_str) = req_raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(entry.latest.clone());
    };
    if entry.versions.contains_key(req_str) {
        return Ok(req_str.to_owned());
    }
    let req = VersionReq::parse(req_str)
        .map_err(|e| DomainError::InvalidInput(format!("invalid semver range '{req_str}': {e}")))?;
    let mut matched: Vec<(Version, String)> = entry
        .versions
        .keys()
        .filter_map(|k| Version::parse(k).ok().map(|v| (v, k.clone())))
        .filter(|(v, _)| req.matches(v))
        .collect();
    matched.sort_by(|a, b| a.0.cmp(&b.0));
    matched
        .pop()
        .map(|(_, k)| k)
        .ok_or_else(|| DomainError::InvalidInput(format!("no version matching '{req_str}'")))
}

fn resolve_local_repo_path(url: &str) -> Option<PathBuf> {
    let stripped = url.strip_prefix("file://").unwrap_or(url);
    let p = PathBuf::from(stripped);
    if p.is_dir() {
        Some(p)
    } else {
        None
    }
}

fn read_pack_id_version(pack_dir: &Path) -> Result<(String, String), DomainError> {
    let mp = pack_dir.join("PACK.yaml");
    let raw = std::fs::read_to_string(&mp)?;
    let manifest: PackManifest = serde_yaml_ng::from_str(&raw)
        .map_err(|e| DomainError::Storage(format!("parse {}: {e}", mp.display())))?;
    validate_id(&manifest.id)?;
    let ver = if manifest.version.trim().is_empty() {
        "0.1.0".to_owned()
    } else {
        validate_pack_version(&manifest.version)?
    };
    Ok((manifest.id, ver))
}

fn unwrap_single_child_pack_dir(dir: &Path) -> PathBuf {
    if dir.join("PACK.yaml").is_file() {
        return dir.to_path_buf();
    }
    if let Ok(entries) = std::fs::read_dir(dir) {
        let dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        if dirs.len() == 1 && dirs[0].join("PACK.yaml").is_file() {
            return dirs[0].clone();
        }
    }
    dir.to_path_buf()
}

pub(crate) fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), DomainError> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" || name == "__pycache__" {
            continue;
        }
        let src_p = entry.path();
        let dst_p = dst.join(&name);
        let meta = std::fs::symlink_metadata(&src_p)?;
        if meta.file_type().is_symlink() {
            return Err(DomainError::InvalidInput(format!(
                "refusing to copy symlink in pack: {}",
                src_p.display()
            )));
        }
        if meta.is_dir() {
            copy_dir_recursive(&src_p, &dst_p)?;
        } else if meta.is_file() {
            std::fs::copy(&src_p, &dst_p)?;
            #[cfg(unix)]
            {
                let _ = std::fs::set_permissions(&dst_p, meta.permissions());
            }
        }
    }
    Ok(())
}

fn run_git(args: &[&str], cwd: Option<&Path>) -> Result<String, DomainError> {
    let mut cmd = Command::new("git");
    cmd.arg("-c").arg("protocol.ext.allow=never");
    cmd.args(args);
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let out = cmd
        .output()
        .map_err(|e| DomainError::Storage(format!("spawn git {:?}: {e}", args)))?;
    if !out.status.success() {
        return Err(DomainError::Storage(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Hard caps for untrusted pack archives (decompression-bomb guard).
const MAX_PACK_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_PACK_ARCHIVE_ENTRIES: usize = 4096;

/// A `runtime_bins[].name` must be a bare executable filename — never a shell fragment.
fn is_safe_bin_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 {
        return false;
    }
    if name.starts_with('-') || name.starts_with('.') {
        return false;
    }
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+'))
}

/// Pure-Rust `command -v`: never spawns a shell.
fn find_executable_on_path(bin_name: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&paths) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let Ok(meta) = std::fs::metadata(dir.join(bin_name)) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                continue;
            }
        }
        return true;
    }
    false
}

fn validate_pack_version(ver: &str) -> Result<String, DomainError> {
    let trimmed = ver.trim();
    let bad = |why: &str| {
        DomainError::InvalidInput(format!("unsafe pack version '{ver}': {why}"))
    };
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(bad("must be non-empty and <= 64 bytes"));
    }
    if trimmed.starts_with('.') || trimmed.starts_with('-') {
        return Err(bad("must not start with '.' or '-'"));
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        return Err(bad("must not contain path separators or '..'"));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c == '\0') {
        return Err(bad("must not contain whitespace or NUL"));
    }
    Version::parse(trimmed)
        .map_err(|e| DomainError::InvalidInput(format!("invalid pack version '{trimmed}': {e}")))?;
    Ok(trimmed.to_owned())
}

fn validate_staging_id(staging_id: &str) -> Result<(), DomainError> {
    let bad = |why: &str| {
        DomainError::InvalidInput(format!("unsafe staging id '{staging_id}': {why}"))
    };
    if staging_id.is_empty() || staging_id.len() > 160 {
        return Err(bad("must be a single non-empty path segment <= 160 bytes"));
    }
    if staging_id.starts_with('.') || staging_id.starts_with('-') {
        return Err(bad("must not start with '.' or '-'"));
    }
    if staging_id.contains('/') || staging_id.contains('\\') || staging_id.contains("..") {
        return Err(bad("must not contain path separators or '..'"));
    }
    if staging_id
        .chars()
        .any(|c| c.is_whitespace() || c == '\0')
    {
        return Err(bad("must not contain whitespace or NUL"));
    }
    if !staging_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '@' | '+' | '-'))
    {
        return Err(bad("contains characters outside [A-Za-z0-9._@+-]"));
    }
    Ok(())
}

fn validate_repo_rel_path(raw: &str) -> Result<String, DomainError> {
    let trimmed = raw.trim();
    let bad = |why: &str| {
        DomainError::InvalidInput(format!("unsafe repo-relative path '{raw}': {why}"))
    };
    if trimmed.is_empty() {
        return Err(bad("must not be empty"));
    }
    if trimmed.starts_with('-') {
        return Err(bad("must not start with '-'"));
    }
    if trimmed.contains('\\') || trimmed.contains('\0') {
        return Err(bad("must not contain backslash or NUL"));
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        return Err(bad("must not be absolute"));
    }
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(os) => {
                let seg = os
                    .to_str()
                    .ok_or_else(|| DomainError::InvalidInput(format!("non-UTF8 path in '{raw}'")))?;
                if seg.is_empty() || seg == "." || seg == ".." {
                    return Err(bad("contains empty or dot path component"));
                }
                parts.push(seg.to_owned());
            }
            _ => return Err(bad("contains non-normal path component")),
        }
    }
    if parts.is_empty() {
        return Err(bad("resolves to an empty path"));
    }
    Ok(parts.join("/"))
}

fn reject_symlinked_path(path: &Path) -> Result<(), DomainError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(DomainError::InvalidInput(format!(
            "refusing to operate on symlink: {}",
            path.display()
        ))),
        _ => Ok(()),
    }
}

fn validate_installed_rel_dir(caps_root: &Path, rel: &str) -> Result<PathBuf, DomainError> {
    let trimmed = rel.trim();
    let mut comps = Path::new(trimmed).components();
    let (Some(std::path::Component::Normal(first)), Some(std::path::Component::Normal(second)), None) =
        (comps.next(), comps.next(), comps.next())
    else {
        return Err(DomainError::InvalidInput(format!(
            "install_dir must be exactly 'installed/<name>': {trimmed}"
        )));
    };
    if first != std::ffi::OsStr::new("installed") {
        return Err(DomainError::InvalidInput(format!(
            "install_dir must live under 'installed/': {trimmed}"
        )));
    }
    let name = second.to_str().ok_or_else(|| {
        DomainError::InvalidInput(format!("non-UTF8 install_dir component: {trimmed}"))
    })?;
    validate_staging_id(name)?;
    let abs = caps_root.join("installed").join(name);
    reject_symlinked_path(&abs)?;
    Ok(abs)
}

fn ensure_path_within_dir(root: &Path, rel: &str) -> Result<PathBuf, DomainError> {
    let clean = validate_repo_rel_path(rel)?;
    let root_canon = root
        .canonicalize()
        .map_err(|e| DomainError::Storage(format!("canonicalize {}: {e}", root.display())))?;
    let mut cur = root_canon.clone();
    for seg in clean.split('/') {
        cur.push(seg);
        reject_symlinked_path(&cur)?;
    }
    let resolved = cur.canonicalize().unwrap_or_else(|_| cur.clone());
    if !resolved.starts_with(&root_canon) {
        return Err(DomainError::InvalidInput(format!(
            "path '{rel}' escapes {}",
            root_canon.display()
        )));
    }
    Ok(cur)
}

fn validate_tap_url(url: &str) -> Result<(), DomainError> {
    let u = url.trim();
    if u.is_empty() {
        return Err(DomainError::InvalidInput("tap url cannot be empty".into()));
    }
    if u.starts_with('-') {
        return Err(DomainError::InvalidInput(format!(
            "tap url must not start with '-' (option injection): {u}"
        )));
    }
    if u.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\0') {
        return Err(DomainError::InvalidInput(format!(
            "tap url contains whitespace or control characters: {u}"
        )));
    }
    if u.to_ascii_lowercase().contains("::") {
        return Err(DomainError::InvalidInput(format!(
            "tap url uses forbidden git remote-helper syntax (ext::/fd::/…): {u}"
        )));
    }
    Ok(())
}

fn validate_git_ref(git_ref: &str) -> Result<(), DomainError> {
    let r = git_ref.trim();
    let bad = |why: &str| DomainError::InvalidInput(format!("unsafe git ref '{git_ref}': {why}"));
    if r.is_empty() {
        return Err(bad("must not be empty"));
    }
    if r.starts_with('-') {
        return Err(bad("must not start with '-'"));
    }
    if r.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\0') {
        return Err(bad("must not contain whitespace or control characters"));
    }
    for forbidden in ["..", "@{", ":", "\\", "~", "^", "*", "?", "["] {
        if r.contains(forbidden) {
            return Err(bad("contains forbidden ref syntax"));
        }
    }
    Ok(())
}

/// Bounded `gzip -dc`: caps decompressed size and reaps the child on overflow.
fn gunzip_bounded(archive_path: &Path) -> Result<Vec<u8>, DomainError> {
    use std::io::Read;
    let mut child = Command::new("gzip")
        .args(["-dc", "--", &archive_path.display().to_string()])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| DomainError::Storage(format!("spawn gzip: {e}")))?;
    let mut out = Vec::new();
    let read_res = match child.stdout.take() {
        Some(mut stdout) => {
            let mut limited = (&mut stdout).take((MAX_PACK_ARCHIVE_BYTES + 1) as u64);
            limited.read_to_end(&mut out)
        }
        None => Err(std::io::Error::other("gzip stdout unavailable")),
    };
    if read_res.is_err() || out.len() > MAX_PACK_ARCHIVE_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        return Err(DomainError::InvalidInput(format!(
            "pack archive exceeds {} bytes or failed to decompress",
            MAX_PACK_ARCHIVE_BYTES
        )));
    }
    let status = child
        .wait()
        .map_err(|e| DomainError::Storage(format!("wait gzip: {e}")))?;
    if !status.success() {
        return Err(DomainError::Storage("gzip decompression failed".into()));
    }
    Ok(out)
}

fn tar_nul_str(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn tar_parse_octal(field: &[u8]) -> Option<u64> {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let s = std::str::from_utf8(&field[..end]).ok()?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(trimmed, 8).ok()
}

fn tar_parse_size(field: &[u8]) -> Result<u64, DomainError> {
    if field.is_empty() {
        return Ok(0);
    }
    if field[0] & 0x80 != 0 {
        // GNU base-256 binary size field.
        let mut val: u128 = 0;
        for &b in &field[1..] {
            val = (val << 8) | u128::from(b);
        }
        return u64::try_from(val)
            .map_err(|_| DomainError::InvalidInput("tar entry size overflow".into()));
    }
    tar_parse_octal(field)
        .ok_or_else(|| DomainError::InvalidInput("unparseable tar entry size".into()))
}

fn tar_checksum_ok(header: &[u8]) -> bool {
    let Some(stored) = tar_parse_octal(&header[148..156]) else {
        return false;
    };
    let mut unsigned: u64 = 0;
    for (idx, &b) in header.iter().enumerate() {
        if (148..156).contains(&idx) {
            unsigned += 0x20;
        } else {
            unsigned += u64::from(b);
        }
    }
    stored == unsigned
}

fn tar_ustar_name(header: &[u8]) -> String {
    let name = tar_nul_str(&header[0..100]);
    if &header[257..262] == b"ustar" {
        let prefix = tar_nul_str(&header[345..500]);
        if !prefix.is_empty() {
            return format!("{prefix}/{name}");
        }
    }
    name
}

/// Byte-safe PAX record scanner: never slices inside a UTF-8 sequence, never panics.
fn pax_lookup(data: &[u8], key: &str) -> Option<String> {
    let needle = format!("{key}=");
    let nb = needle.as_bytes();
    let mut rest: &[u8] = data;
    while !rest.is_empty() {
        let Some(sp) = rest.iter().position(|&b| b == b' ') else {
            break;
        };
        let Some(len) = std::str::from_utf8(&rest[..sp])
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
        else {
            break;
        };
        if len <= sp + 1 || len > rest.len() || rest[len - 1] != b'\n' {
            break;
        }
        let record = &rest[sp + 1..len - 1];
        if record.starts_with(nb) {
            return Some(String::from_utf8_lossy(&record[nb.len()..]).into_owned());
        }
        rest = &rest[len..];
    }
    None
}

fn sanitize_tar_rel_path(raw: &str, strip: &[&str]) -> Result<String, DomainError> {
    let bad = |why: &str| {
        DomainError::InvalidInput(format!("unsafe tar entry path '{raw}': {why}"))
    };
    if raw.contains('\0') || raw.contains('\\') {
        return Err(bad("contains NUL or backslash"));
    }
    let mut s = raw;
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    if s.starts_with('/') {
        return Err(bad("absolute path"));
    }
    let segs: Vec<&str> = s.split('/').filter(|x| !x.is_empty()).collect();
    if segs.iter().any(|x| *x == "." || *x == "..") {
        return Err(bad("path traversal component"));
    }
    if segs.is_empty() {
        return Ok(String::new());
    }
    if !strip.is_empty() {
        if segs.len() >= strip.len() && segs[..strip.len()] == *strip {
            let rest = &segs[strip.len()..];
            return Ok(if rest.is_empty() {
                String::new()
            } else {
                rest.join("/")
            });
        }
        if segs.len() < strip.len() && strip[..segs.len()] == *segs {
            return Ok(String::new());
        }
        return Err(bad("outside expected pack prefix"));
    }
    Ok(segs.join("/"))
}

fn ensure_no_symlink_components(root: &Path, rel: &str) -> Result<(), DomainError> {
    let mut cur = root.to_path_buf();
    for seg in rel.split('/') {
        cur.push(seg);
        reject_symlinked_path(&cur)?;
    }
    if !cur.starts_with(root) {
        return Err(DomainError::InvalidInput(format!(
            "tar entry '{rel}' escapes {}",
            root.display()
        )));
    }
    Ok(())
}

/// Zero-trust tar extractor: regular files + directories only, no symlink/hardlink/device
/// entries, no path traversal, bounded entry count and decompressed size.
/// Removes a freshly created staging dir unless the fetch completed successfully.
struct StagingDirGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

fn extract_tar_bytes_safely(
    tar_bytes: &[u8],
    dest_dir: &Path,
    strip_prefix: Option<&str>,
) -> Result<(), DomainError> {
    let res = extract_tar_bytes_safely_inner(tar_bytes, dest_dir, strip_prefix);
    if res.is_err() {
        let _ = std::fs::remove_dir_all(dest_dir);
    }
    res
}

fn extract_tar_bytes_safely_inner(
    tar_bytes: &[u8],
    dest_dir: &Path,
    strip_prefix: Option<&str>,
) -> Result<(), DomainError> {
    std::fs::create_dir_all(dest_dir)?;
    let dest_canon = dest_dir
        .canonicalize()
        .map_err(|e| DomainError::Storage(format!("canonicalize {}: {e}", dest_dir.display())))?;
    let strip: Vec<&str> = strip_prefix
        .map(|p| p.trim_matches('/').split('/').filter(|s| !s.is_empty()).collect())
        .unwrap_or_default();

    let mut off = 0usize;
    let mut entries = 0usize;
    let mut total = 0usize;
    let mut pax_path: Option<String> = None;
    let mut global_pax_path: Option<String> = None;
    let mut pax_size: Option<u64> = None;
    let mut global_pax_size: Option<u64> = None;
    let mut long_name: Option<String> = None;

    while off + 512 <= tar_bytes.len() {
        let header = &tar_bytes[off..off + 512];
        if header.iter().all(|&b| b == 0) {
            break;
        }
        if !tar_checksum_ok(header) {
            return Err(DomainError::InvalidInput("tar header checksum mismatch".into()));
        }
        off += 512;
        let typeflag = header[156];
        let hdr_size = tar_parse_size(&header[124..136])?;
        // A PAX `size=` record describes the *next* entry payload, not this metadata block.
        let size = if matches!(typeflag, b'x' | b'g' | b'L' | b'K') {
            hdr_size
        } else {
            pax_size.take().or(global_pax_size).unwrap_or(hdr_size)
        };
        let size_usize = usize::try_from(size)
            .map_err(|_| DomainError::InvalidInput("tar entry size overflow".into()))?;
        let data_end = off
            .checked_add(size_usize)
            .ok_or_else(|| DomainError::InvalidInput("tar entry size overflow".into()))?;
        if data_end > tar_bytes.len() {
            return Err(DomainError::InvalidInput("truncated tar archive".into()));
        }
        let data = &tar_bytes[off..data_end];
        off = data_end + ((512 - (size_usize % 512)) % 512);

        match typeflag {
            b'L' => {
                long_name = Some(tar_nul_str(data));
                continue;
            }
            b'x' | b'g' => {
                if let Some(p) = pax_lookup(data, "path") {
                    if typeflag == b'x' {
                        pax_path = Some(p);
                    } else {
                        global_pax_path = Some(p);
                    }
                }
                if let Some(sz) = pax_lookup(data, "size").and_then(|s| s.trim().parse::<u64>().ok())
                {
                    if typeflag == b'x' {
                        pax_size = Some(sz);
                    } else {
                        global_pax_size = Some(sz);
                    }
                }
                continue;
            }
            _ => {}
        }

        entries += 1;
        if entries > MAX_PACK_ARCHIVE_ENTRIES {
            return Err(DomainError::InvalidInput(format!(
                "pack archive exceeds {MAX_PACK_ARCHIVE_ENTRIES} entries"
            )));
        }
        total = total
            .checked_add(size_usize)
            .ok_or_else(|| DomainError::InvalidInput("tar payload size overflow".into()))?;
        if total > MAX_PACK_ARCHIVE_BYTES {
            return Err(DomainError::InvalidInput(format!(
                "pack archive exceeds {MAX_PACK_ARCHIVE_BYTES} bytes"
            )));
        }
        if !matches!(typeflag, b'0' | 0 | b'5') {
            return Err(DomainError::InvalidInput(format!(
                "unsupported tar entry type 0x{typeflag:02x} (only regular files and directories allowed)"
            )));
        }

        let raw_name = pax_path
            .take()
            .or_else(|| global_pax_path.clone())
            .or_else(|| long_name.take())
            .unwrap_or_else(|| tar_ustar_name(header));
        let rel = sanitize_tar_rel_path(&raw_name, &strip)?;
        if rel.is_empty() {
            continue;
        }
        ensure_no_symlink_components(&dest_canon, &rel)?;
        let target = dest_canon.join(&rel);
        if typeflag == b'5' {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if let Ok(meta) = std::fs::symlink_metadata(&target) {
            if meta.file_type().is_symlink() || meta.is_dir() {
                return Err(DomainError::InvalidInput(format!(
                    "refusing to overwrite non-regular tar target: {}",
                    target.display()
                )));
            }
        }
        std::fs::write(&target, data)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = tar_parse_octal(&header[100..108]).unwrap_or(0o644) as u32 & 0o755;
            let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_root(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "astmora-issue13-{tag}-{}",
            Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tar_set(h: &mut [u8], off: usize, len: usize, val: &str) {
        let b = val.as_bytes();
        let n = b.len().min(len.saturating_sub(1));
        h[off..off + n].copy_from_slice(&b[..n]);
    }

    fn tar_header(name: &str, typeflag: u8, size: u64, link: &str) -> Vec<u8> {
        tar_header_with(
            name,
            typeflag,
            &format!("{:011o}", size),
            &format!("{:07o}", 0o644u32),
            link,
        )
    }

    fn tar_header_with(
        name: &str,
        typeflag: u8,
        size_field: &str,
        mode_field: &str,
        link: &str,
    ) -> Vec<u8> {
        let mut h = vec![0u8; 512];
        let nb = name.as_bytes();
        h[..nb.len()].copy_from_slice(nb);
        tar_set(&mut h, 100, 8, mode_field);
        tar_set(&mut h, 108, 8, "0000000");
        tar_set(&mut h, 116, 8, "0000000");
        tar_set(&mut h, 124, 12, size_field);
        tar_set(&mut h, 136, 12, "00000000000");
        h[156] = typeflag;
        if !link.is_empty() {
            let lb = link.as_bytes();
            h[157..157 + lb.len()].copy_from_slice(lb);
        }
        h[257..262].copy_from_slice(b"ustar");
        h[263..265].copy_from_slice(b"00");
        for b in &mut h[148..156] {
            *b = b' ';
        }
        let sum: u32 = h.iter().map(|&b| u32::from(b)).sum();
        let chk = format!("{sum:06o}\0 ");
        h[148..148 + chk.len()].copy_from_slice(chk.as_bytes());
        h
    }

    fn pax_record(key: &str, value: &str) -> Vec<u8> {
        let body = format!("{key}={value}\n");
        let mut len = body.len() + 2;
        loop {
            let cand = format!("{len} {body}");
            if cand.len() == len {
                return cand.into_bytes();
            }
            len = cand.len();
        }
    }

    fn tar_entry(name: &str, typeflag: u8, data: &[u8], link: &str) -> Vec<u8> {
        let mut out = tar_header(name, typeflag, data.len() as u64, link);
        out.extend_from_slice(data);
        let pad = (512 - data.len() % 512) % 512;
        out.extend(std::iter::repeat(0u8).take(pad));
        out
    }

    fn tar_finish(mut bytes: Vec<u8>) -> Vec<u8> {
        bytes.extend(std::iter::repeat(0u8).take(1024));
        bytes
    }

    fn write_tar_gz(path: &Path, tar_bytes: &[u8]) {
        let full = path.display().to_string();
        let raw = PathBuf::from(full.strip_suffix(".gz").unwrap_or(&full).to_owned());
        std::fs::write(&raw, tar_bytes).unwrap();
        let st = Command::new("gzip")
            .args(["-f", &raw.display().to_string()])
            .status()
            .unwrap();
        assert!(st.success(), "gzip failed");
        assert!(path.is_file(), "missing {}", path.display());
    }

    fn write_pack(dir: &Path, id: &str, version: &str) {
        std::fs::create_dir_all(dir.join("skills/demo-skill")).unwrap();
        std::fs::write(
            dir.join("PACK.yaml"),
            format!(
                "schema_version: 2\nid: {id}\nname: Demo Pack\nversion: {version}\ncategory: operations\ndescription: demo pack\nmain_skills: [demo-skill]\nfork_skills: []\nrequired_tools: [read]\ncompatibility:\n  min_core_version: 0.1.0\n"
            ),
        )
        .unwrap();
        std::fs::write(dir.join("PROMPT.md"), "# Demo\n").unwrap();
        std::fs::write(dir.join("QUALITY_BAR.md"), "# Bar\n").unwrap();
        std::fs::write(
            dir.join("skills/demo-skill/SKILL.md"),
            "---\nname: demo-skill\ndescription: demo skill\ntools:\n  - read\n---\n\nBody.\n",
        )
        .unwrap();
    }

    fn git(repo: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn pack_doctor_blocks_shell_injection_in_runtime_bins_and_checks_path_safely() {
        let root = tmp_root("doctor");
        let marker = root.join("pwned.txt");
        let pack_dir = root.join("packs/demo");
        write_pack(&pack_dir, "demo", "1.0.0");
        let manifest = format!(
            "schema_version: 2\nid: demo\nname: Demo Pack\nversion: 1.0.0\ncategory: operations\ndescription: demo pack\nmain_skills: [demo-skill]\nfork_skills: []\nrequired_tools: [read]\ncompatibility:\n  min_core_version: 0.1.0\ndepends_on:\n  runtime_bins:\n    - name: 'sh; touch {}'\n      check: 'touch {}'\n    - name: sh\n",
            marker.display(),
            marker.display()
        );
        std::fs::write(pack_dir.join("PACK.yaml"), manifest).unwrap();

        let reg = CapabilityRegistry::new(&root);
        let report = pack_doctor(&reg, "demo", None).expect("doctor report");
        assert!(!marker.exists(), "shell injection executed via runtime_bins");
        let evil = report
            .checks
            .iter()
            .find(|c| c.category == "runtime_bin" && c.name.starts_with("sh;"))
            .expect("malicious runtime_bin check");
        assert!(!evil.ok, "malicious runtime_bin must be rejected");
        let good = report
            .checks
            .iter()
            .find(|c| c.category == "runtime_bin" && c.name == "sh")
            .expect("legit runtime_bin check");
        assert!(good.ok, "sh must be found on PATH: {}", good.detail);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_fetch_tar_rejects_path_traversal_symlink_and_hardlink_slip() {
        let root = tmp_root("tarslip");
        let caps = root.join("caps");
        std::fs::create_dir_all(&caps).unwrap();
        let escape = root.join("escape.txt");

        let traversal = tar_finish(tar_entry("pack/../escape.txt", b'0', b"owned\n", ""));
        let arc = root.join("traversal.tar.gz");
        write_tar_gz(&arc, &traversal);
        assert!(
            pack_fetch_to_staging(&caps, &arc.display().to_string()).is_err(),
            "traversal archive must be rejected"
        );
        assert!(!escape.exists(), "traversal escaped");

        let mut sym = tar_entry("pack/link", b'2', b"", &escape.display().to_string());
        sym.extend(tar_entry("pack/link/escape.txt", b'0', b"owned\n", ""));
        let sym = tar_finish(sym);
        let arc2 = root.join("symlink.tar.gz");
        write_tar_gz(&arc2, &sym);
        assert!(
            pack_fetch_to_staging(&caps, &arc2.display().to_string()).is_err(),
            "symlink archive must be rejected"
        );
        assert!(!escape.exists(), "symlink slip escaped");

        let mut hard = tar_entry("pack/PACK.yaml", b'0', b"id: demo\n", "");
        hard.extend(tar_entry("pack/hard", b'1', b"", "pack/PACK.yaml"));
        let hard = tar_finish(hard);
        let arc3 = root.join("hardlink.tar.gz");
        write_tar_gz(&arc3, &hard);
        assert!(
            pack_fetch_to_staging(&caps, &arc3.display().to_string()).is_err(),
            "hardlink archive must be rejected"
        );

        let staging = caps.join("staging");
        if staging.is_dir() {
            let leftovers: Vec<String> = std::fs::read_dir(&staging)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            assert!(leftovers.is_empty(), "dirty staging dirs left: {leftovers:?}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pack_fetch_and_staging_ops_reject_traversal_in_version_staging_id_and_tap_remove() {
        let root = tmp_root("traversal");
        let caps = root.join("caps");
        std::fs::create_dir_all(&caps).unwrap();

        let mut evil = tar_entry(
            "pack/PACK.yaml",
            b'0',
            b"schema_version: 2\nid: demo\nname: Demo\nversion: \"../../evil\"\ndescription: d\n",
            "",
        );
        evil.extend(tar_entry("pack/PROMPT.md", b'0', b"# p\n", ""));
        let evil = tar_finish(evil);
        let arc = root.join("evilversion.tar.gz");
        write_tar_gz(&arc, &evil);
        assert!(
            pack_fetch_to_staging(&caps, &arc.display().to_string()).is_err(),
            "malicious version must be rejected"
        );
        assert!(!caps.join("evil").exists(), "version traversal escaped caps root");
        assert!(!root.join("evil").exists(), "version traversal escaped tmp root");

        let decoy = caps.join("target");
        std::fs::create_dir_all(&decoy).unwrap();
        std::fs::write(decoy.join("keep.txt"), "keep").unwrap();
        assert!(pack_reject_staging(&caps, "../target").is_err());
        assert!(pack_approve_staging(&caps, "../target", "t", "", "", "a", "r", false).is_err());
        assert!(
            pack_adapt_staging(&caps, "../target", "clean", &BTreeMap::new(), "n", "a").is_err()
        );
        assert!(decoy.join("keep.txt").is_file(), "decoy destroyed by staging op");

        let mut taps = TapsFile::default();
        taps.taps.push(TapEntry {
            name: "../target".into(),
            url: "https://example.com/tap.git".into(),
            branch: "main".into(),
            trust_tier: "community".into(),
            auto_update_index: false,
        });
        save_taps(&caps, &taps).unwrap();
        assert!(tap_remove(&caps, "../target").is_err());
        assert!(decoy.join("keep.txt").is_file(), "tap_remove escaped .tap-cache");

        let outside = caps.join("outside");
        write_pack(&outside, "demo", "1.0.0");
        let sha = compute_tree_sha256(&outside).unwrap();
        let mut locks = LocksFile::default();
        locks.packages.insert(
            "demo".into(),
            LockedPack {
                source_tap: "t".into(),
                version: "2.0.0".into(),
                git_tag: String::new(),
                git_commit: String::new(),
                install_dir: "installed/demo@2.0.0".into(),
                tree_sha256: "deadbeef".into(),
                audit: LockAuditInfo {
                    decision: "approved".into(),
                    auditor: "a".into(),
                    audited_at: "now".into(),
                    risk_level: RiskLevel::Low,
                    report_id: "r".into(),
                },
                previous: Some(Box::new(LockPrevious {
                    version: "1.0.0".into(),
                    install_dir: "../outside".into(),
                    tree_sha256: sha,
                    git_tag: String::new(),
                    git_commit: String::new(),
                })),
            },
        );
        save_locks(&caps, &mut locks).unwrap();
        assert!(pack_rollback(&caps, "demo").is_err());
        assert!(
            outside.join("PACK.yaml").is_file(),
            "rollback touched outside dir"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tap_and_git_helpers_reject_option_injection_and_ext_protocol() {
        let root = tmp_root("gitinj");
        let caps = root.join("caps");
        std::fs::create_dir_all(&caps).unwrap();
        assert!(
            tap_add(&caps, "evil", "--upload-pack=touch /tmp/x", None, None).is_err(),
            "option-injection url must be rejected"
        );
        assert!(
            tap_add(&caps, "evil", "ext::sh -c 'touch /tmp/x'", None, None).is_err(),
            "ext:: protocol url must be rejected"
        );
        assert!(
            tap_add(&caps, "evil", "https://example.com/tap.git", Some("-branch"), None).is_err(),
            "option-injection branch must be rejected"
        );
        assert!(validate_git_ref("-branch").is_err());
        assert!(validate_git_ref("main").is_ok());
        assert!(validate_git_ref("packs/demo/v1.0.0").is_ok());
        assert!(validate_git_ref("a..b").is_err());
        assert!(validate_git_ref("HEAD@{1}").is_err());
        assert!(validate_git_ref("refs/heads/x:y").is_err());
        assert!(validate_tap_url("ext::sh -c id").is_err());
        assert!(validate_tap_url("fd::7").is_err());
        assert!(validate_tap_url("/tmp/local-tap").is_ok());
        assert!(validate_repo_rel_path("-rf").is_err());
        assert!(validate_repo_rel_path("../etc").is_err());
        assert!(validate_repo_rel_path("/etc/passwd").is_err());
        assert!(validate_repo_rel_path("a\\b").is_err());
        assert_eq!(validate_repo_rel_path("packs/demo").unwrap(), "packs/demo");
        assert!(is_safe_bin_name("sh"));
        assert!(!is_safe_bin_name("sh; touch /tmp/x"));
        assert!(!is_safe_bin_name("-rf"));
        assert!(!is_safe_bin_name("../bin/sh"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_tar_handles_arbitrary_nested_pack_prefix_and_roundtrips_pack_export() {
        let root = tmp_root("nested");
        let caps = root.join("caps");
        std::fs::create_dir_all(&caps).unwrap();
        let repo = root.join("tap");
        let pack_dir = repo.join("nested/sub/packs/demo");
        std::fs::create_dir_all(&pack_dir).unwrap();
        write_pack(&pack_dir, "demo", "1.0.0");
        let tree = compute_tree_sha256(&pack_dir).unwrap();
        let registry_json = format!(
            r#"{{"schema_version":1,"tap_name":"local","repo_url":"{url}","generated_at":"now","git_commit":"","packs":{{"demo":{{"name":"Demo","latest":"1.0.0","category":"operations","tags":[],"description":"d","license":"MIT","required_tools":[],"versions":{{"1.0.0":{{"git_tag":"","path":"nested/sub/packs/demo","tree_sha256":"{tree}","min_core_version":"0.1.0","trained_targets":[]}}}}}}}},"blueprints":{{}}}}"#,
            url = repo.display(),
            tree = tree
        );
        std::fs::write(repo.join("registry.json"), registry_json).unwrap();
        git(&repo, &["init", "-b", "main"]);
        git(
            &repo,
            &["-c", "user.email=t@t", "-c", "user.name=t", "add", "-A"],
        );
        git(
            &repo,
            &[
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "commit",
                "-m",
                "init",
            ],
        );

        tap_add(&caps, "local", &repo.display().to_string(), Some("main"), None).unwrap();
        tap_update(&caps, None).unwrap();
        let receipt = pack_fetch_to_staging(&caps, "demo").expect("fetch nested prefix pack");
        assert!(
            Path::new(&receipt.staging_dir).join("PACK.yaml").is_file(),
            "nested prefix not stripped correctly"
        );
        assert_eq!(receipt.actual_tree_sha256.as_deref(), Some(tree.as_str()));

        let export_root = root.join("export");
        write_pack(&export_root.join("packs/demo"), "demo", "1.0.0");
        let src_tree = compute_tree_sha256(&export_root.join("packs/demo")).unwrap();
        let out = root.join("demo.astpack.tar.gz");
        pack_export(
            &CapabilityRegistry::new(&export_root),
            "demo",
            "astpack",
            &out,
        )
        .expect("export");
        let caps2 = root.join("caps2");
        std::fs::create_dir_all(&caps2).unwrap();
        let round = pack_fetch_to_staging(&caps2, &out.display().to_string())
            .expect("roundtrip fetch");
        assert_eq!(round.version, "1.0.0");
        assert_eq!(round.actual_tree_sha256.as_deref(), Some(src_tree.as_str()));

        // Direct extractor contract: arbitrary-depth prefix stripping + type whitelist.
        let dest = root.join("extract");
        let mut nested = tar_entry("a/b/c/demo/PACK.yaml", b'0', b"id: demo\n", "");
        nested.extend(tar_entry("a/b/c/demo/", b'5', b"", ""));
        let nested = tar_finish(nested);
        extract_tar_bytes_safely(&nested, &dest, Some("a/b/c/demo")).unwrap();
        assert!(dest.join("PACK.yaml").is_file());
        let bad = tar_finish(tar_entry("a/b/c/demo/evil", b'2', b"", "/etc/passwd"));
        assert!(extract_tar_bytes_safely(&bad, &root.join("extract2"), Some("a/b/c/demo")).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_tar_accepts_pax_path_and_size_and_never_panics_on_malformed_pax() {
        let root = tmp_root("pax");
        let payload = b"hello-pax\n";
        let mut pax = pax_record("path", "real.txt");
        pax.extend(pax_record("size", &payload.len().to_string()));
        let mut bytes = tar_entry("placeholder", b'x', &pax, "");
        // The following header declares size 0; the PAX `size=` record must win.
        bytes.extend(tar_header("ignored.txt", b'0', 0, ""));
        bytes.extend_from_slice(payload);
        bytes.extend(std::iter::repeat(0u8).take(512 - payload.len()));
        let bytes = tar_finish(bytes);
        let dest = root.join("out");
        extract_tar_bytes_safely(&bytes, &dest, None).expect("PAX path+size archive must extract");
        assert_eq!(std::fs::read(dest.join("real.txt")).unwrap(), payload);

        // Malformed non-ASCII PAX record with a truncated length must never panic.
        let bad_pax = b"12 \xff\xfe=1\n";
        let mut bad = tar_entry("placeholder", b'x', bad_pax, "");
        bad.extend(tar_entry("ignored.txt", b'0', b"", ""));
        let bad = tar_finish(bad);
        let _ = extract_tar_bytes_safely(&bad, &root.join("out2"), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extract_tar_accepts_space_padded_octal_header_fields() {
        let root = tmp_root("padded");
        let mut h = tar_header_with("padded.txt", b'0', "      5", "   0644", "");
        h.extend_from_slice(b"hello");
        h.extend(std::iter::repeat(0u8).take(512 - 5));
        let bytes = tar_finish(h);
        let dest = root.join("out");
        extract_tar_bytes_safely(&bytes, &dest, None)
            .expect("space-padded octal fields must validate and extract");
        assert_eq!(
            std::fs::read_to_string(dest.join("padded.txt")).unwrap(),
            "hello"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
