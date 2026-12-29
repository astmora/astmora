use std::{
    env, fs,
    path::{Path, PathBuf},
};

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            println!("cargo:rerun-if-changed={}", path.display());
            collect_files(root, &path, out);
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

fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_EMBED_WEB");
    println!("cargo:rerun-if-env-changed=ASTMORA_RELEASES_CHANNEL");
    println!("cargo:rerun-if-env-changed=ASTMORA_APP_VERSION_NAME");
    println!("cargo:rerun-if-env-changed=ASTMORA_APP_VERSION_CODE");
    let build_channel = match env::var("ASTMORA_RELEASES_CHANNEL")
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "dev" | "develop" | "development" | "nightly" | "canary" => "dev",
        _ => "stable",
    };
    let build_ver_name = env::var("ASTMORA_APP_VERSION_NAME")
        .ok()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let build_ver_code = env::var("ASTMORA_APP_VERSION_CODE")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| s.chars().all(|c| c.is_ascii_digit()))
        .unwrap_or_default();
    println!("cargo:rustc-env=ASTMORA_BUILD_RELEASES_CHANNEL={build_channel}");
    println!("cargo:rustc-env=ASTMORA_BUILD_APP_VERSION_NAME={build_ver_name}");
    println!("cargo:rustc-env=ASTMORA_BUILD_APP_VERSION_CODE={build_ver_code}");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    if env::var_os("CARGO_FEATURE_EMBED_WEB").is_none() {
        fs::write(
            out_dir.join("embedded_web_dist.rs"),
            "pub static EMBEDDED_WEB_DIST: &[(&str, &[u8])] = &[];\n",
        )
        .expect("write empty embedded_web_dist.rs");
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let dist_dir = manifest_dir.join("../clients/app/dist");
    println!("cargo:rerun-if-changed={}", dist_dir.display());

    let mut files = Vec::new();
    if dist_dir.join("index.html").is_file() {
        collect_files(&dist_dir, &dist_dir, &mut files);
    }

    let mut code = String::from("pub static EMBEDDED_WEB_DIST: &[(&str, &[u8])] = &[\n");
    for (rel, abs) in &files {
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

    fs::write(out_dir.join("embedded_web_dist.rs"), code).expect("write embedded_web_dist.rs");
}
