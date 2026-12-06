use std::{
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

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
