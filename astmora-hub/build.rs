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
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let dist_dir = manifest_dir.join("web/dist");
    println!("cargo:rerun-if-changed={}", dist_dir.display());

    let mut files = Vec::new();
    if dist_dir.join("index.html").is_file() {
        collect_files(&dist_dir, &dist_dir, &mut files);
    }

    let mut code = String::from("pub static EMBEDDED_ADMIN_DIST: &[(&str, &[u8])] = &[\n");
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

    fs::write(out_dir.join("embedded_admin_dist.rs"), code)
        .expect("write embedded_admin_dist.rs");
}
