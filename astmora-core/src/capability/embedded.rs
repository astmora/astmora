//! Compiled-in built-in capabilities (`astmora-core/capabilities/`) embedded into the binary
//! so every standalone desktop/server/CLI installation automatically ships official built-in
//! plugins (such as `astmora-app-dev` and `harness-*`) and built-in blueprints (`app-builder.yaml`)
//! without relying on the source repository existing on disk.

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

include!(concat!(env!("OUT_DIR"), "/embedded_capabilities.rs"));

const STAMP_FILENAME: &str = ".embedded-stamp";

/// Default fallback directory used when no explicit `data_dir` is provided.
pub fn default_embedded_capabilities_dir() -> PathBuf {
    std::env::temp_dir().join(format!(
        "astmora-builtin-capabilities-{EMBEDDED_CORE_CAPABILITIES_HASH}"
    ))
}

/// Idempotently materialize compiled-in core capabilities into `dest_dir`.
///
/// - Fast path: if `dest_dir/.embedded-stamp` already matches `EMBEDDED_CORE_CAPABILITIES_HASH`
///   and the expected files exist, performs zero writes and returns immediately.
/// - Upgrade path: writes all embedded files atomically, removes any stale files left by an
///   older binary version, and updates `.embedded-stamp`.
pub fn materialize_embedded_capabilities(dest_dir: &Path) -> io::Result<PathBuf> {
    if EMBEDDED_CORE_CAPABILITIES.is_empty() {
        return Ok(dest_dir.to_path_buf());
    }

    let stamp_path = dest_dir.join(STAMP_FILENAME);
    if let Ok(existing) = fs::read_to_string(&stamp_path) {
        if existing.trim() == EMBEDDED_CORE_CAPABILITIES_HASH
            && EMBEDDED_CORE_CAPABILITIES
                .iter()
                .all(|(rel, _)| dest_dir.join(rel).is_file())
        {
            return Ok(dest_dir.to_path_buf());
        }
    }

    fs::create_dir_all(dest_dir)?;

    let mut expected_rels = HashSet::with_capacity(EMBEDDED_CORE_CAPABILITIES.len());
    for (rel, bytes) in EMBEDDED_CORE_CAPABILITIES {
        if rel.is_empty() || rel.contains("..") || rel.starts_with('/') {
            continue;
        }
        expected_rels.insert((*rel).to_owned());
        let target = dest_dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let unchanged = fs::read(&target).ok().as_deref() == Some(*bytes);
        if !unchanged {
            let tmp = target.with_extension("embedded.tmp");
            fs::write(&tmp, bytes)?;
            if let Err(err) = fs::rename(&tmp, &target) {
                let _ = fs::remove_file(&tmp);
                return Err(err);
            }
        }
    }

    prune_stale_files(dest_dir, dest_dir, &expected_rels);

    let tmp_stamp = dest_dir.join(".embedded-stamp.tmp");
    fs::write(&tmp_stamp, format!("{EMBEDDED_CORE_CAPABILITIES_HASH}\n"))?;
    if let Err(err) = fs::rename(&tmp_stamp, &stamp_path) {
        let _ = fs::remove_file(&tmp_stamp);
        return Err(err);
    }

    Ok(dest_dir.to_path_buf())
}

fn prune_stale_files(root: &Path, dir: &Path, expected_rels: &HashSet<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.file_name().and_then(|n| n.to_str()) == Some(STAMP_FILENAME) && dir == root {
            continue;
        }
        if path.is_dir() {
            prune_stale_files(root, &path, expected_rels);
            if fs::read_dir(&path)
                .map(|mut it| it.next().is_none())
                .unwrap_or(false)
            {
                let _ = fs::remove_dir(&path);
            }
        } else if path.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                let rel_str = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                if !expected_rels.contains(&rel_str) {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::CapabilityRegistry;

    #[test]
    fn embedded_capabilities_include_astmora_app_dev_and_app_builder_blueprint() {
        assert!(!EMBEDDED_CORE_CAPABILITIES.is_empty());
        assert!(EMBEDDED_CORE_CAPABILITIES
            .iter()
            .any(|(rel, _)| *rel == "plugins/astmora-app-dev/PLUGIN.yaml"));
        assert!(EMBEDDED_CORE_CAPABILITIES
            .iter()
            .any(|(rel, _)| *rel == "plugins/astmora-app-dev/SKILL.md"));
        assert!(EMBEDDED_CORE_CAPABILITIES
            .iter()
            .any(|(rel, _)| *rel == "blueprints/app-builder.yaml"));

        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("builtin-capabilities");
        let stale = dest.join("plugins/old-removed/SKILL.md");
        fs::create_dir_all(stale.parent().unwrap()).unwrap();
        fs::write(&stale, "stale").unwrap();

        materialize_embedded_capabilities(&dest).unwrap();
        assert!(!stale.exists(), "stale file should be pruned on materialize");
        assert!(dest.join("plugins/astmora-app-dev/PLUGIN.yaml").is_file());
        assert!(dest.join("blueprints/app-builder.yaml").is_file());

        // Fast-path idempotent re-run succeeds cleanly
        materialize_embedded_capabilities(&dest).unwrap();

        // Registry backed solely by materialized embedded dir discovers & trusts astmora-app-dev
        let reg = CapabilityRegistry::with_roots(tmp.path().join("empty-primary"), vec![dest]);
        let plugin = reg
            .load_plugin("astmora-app-dev")
            .unwrap()
            .expect("embedded astmora-app-dev plugin should load and pass zero-trust scan");
        assert_eq!(plugin.manifest.id, "astmora-app-dev");
        assert!(!plugin.skills.is_empty());

        let bp = reg
            .load_blueprint("app-builder")
            .unwrap()
            .expect("embedded app-builder blueprint should load");
        assert_eq!(bp.id, "app-builder");
        assert!(bp.plugins.iter().any(|p| p == "astmora-app-dev"));
    }
}
