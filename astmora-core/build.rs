use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

fn collect_capability_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name == "__pycache__"
            || name == ".DS_Store"
            || name.starts_with('.')
            || name.ends_with(".pyc")
            || name.ends_with(".tmp")
        {
            continue;
        }
        if path.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            collect_capability_files(root, &path, out);
        } else if path.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
            if let Ok(rel) = path.strip_prefix(root) {
                let rel_str = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((rel_str, path));
            }
        }
    }
}

fn fnv1a_64_update(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn generate_embedded_capabilities() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let caps_dir = manifest_dir.join("capabilities");
    println!("cargo:rerun-if-changed={}", caps_dir.display());

    let mut files = Vec::new();
    if caps_dir.is_dir() {
        collect_capability_files(&caps_dir, &caps_dir, &mut files);
    }

    let mut hash: u64 = 0xcbf29ce484222325;
    let mut code = String::from("pub static EMBEDDED_CORE_CAPABILITIES: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
        hash = fnv1a_64_update(hash, rel.as_bytes());
        hash = fnv1a_64_update(hash, b"\0");
        if let Ok(bytes) = fs::read(abs) {
            hash = fnv1a_64_update(hash, &bytes);
        }
        hash = fnv1a_64_update(hash, b"\n");

        let abs_str = abs
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let rel_esc = rel.replace('\\', "\\\\").replace('"', "\\\"");
        code.push_str(&format!(
            "    (\"{rel_esc}\", include_bytes!(\"{abs_str}\")),\n"
        ));
    }
    code.push_str("];\n");
    code.push_str(&format!(
        "pub const EMBEDDED_CORE_CAPABILITIES_HASH: &str = \"{hash:016x}\";\n"
    ));

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    fs::write(out_dir.join("embedded_capabilities.rs"), code)
        .expect("write embedded_capabilities.rs");
}

fn main() {
    println!("cargo:rerun-if-env-changed=ASTMORA_NEXT_GIT_SHA");
    println!("cargo:rerun-if-env-changed=ASTMORA_GIT_SHA");
    println!("cargo:rerun-if-changed=.git/HEAD");

    let git_sha = std::env::var("ASTMORA_GIT_SHA")
        .or_else(|_| std::env::var("ASTMORA_NEXT_GIT_SHA"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(detect_git_sha)
        .unwrap_or_else(|| "unknown".to_owned());
    println!("cargo:rustc-env=ASTMORA_NEXT_GIT_SHA={git_sha}");

    let build_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    println!("cargo:rustc-env=ASTMORA_NEXT_BUILD_UNIX={build_unix}");

    generate_embedded_capabilities();
}

fn detect_git_sha() -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sha = String::from_utf8(output.stdout).ok()?.trim().to_owned();
    (!sha.is_empty()).then_some(sha)
}
