//! Embed the compilation target and fork release version at build time.

use std::path::Path;

fn main() -> Result<(), String> {
    let target = std::env::var("TARGET").map_err(|err| format!("TARGET not set: {err}"))?;
    println!("cargo:rustc-env=CODEX_BUILD_TARGET={target}");
    println!("cargo:rerun-if-changed=build.rs");

    let app_version = resolve_app_version()?;
    println!("cargo:rustc-env=CODEX_APP_VERSION={app_version}");
    Ok(())
}

fn resolve_app_version() -> Result<String, String> {
    println!("cargo:rerun-if-env-changed=CODEX_APP_VERSION");
    if let Ok(raw) = std::env::var("CODEX_APP_VERSION") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return normalize_version(trimmed, "CODEX_APP_VERSION");
        }
    }

    let manifest_dir =
        std::env::var("CARGO_MANIFEST_DIR").map_err(|err| format!("CARGO_MANIFEST_DIR: {err}"))?;
    let version_path = Path::new(&manifest_dir).join("../../VERSION");
    println!("cargo:rerun-if-changed=../../VERSION");
    let raw = std::fs::read_to_string(&version_path)
        .map_err(|err| format!("failed to read {}: {err}", version_path.display()))?;
    normalize_version(raw.trim(), "VERSION")
}

fn normalize_version(raw: &str, source: &str) -> Result<String, String> {
    let version = raw.strip_prefix('v').unwrap_or(raw);
    if version.is_empty() {
        return Err(format!("{source} must not be empty"));
    }
    if !version
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return Err(format!("invalid version `{raw}` in {source}"));
    }
    Ok(version.to_string())
}
