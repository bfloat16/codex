pub mod cache;
pub mod collaboration_mode_presets;
pub(crate) mod config;
pub mod manager;
pub mod model_info;
pub mod model_presets;
pub mod models_modified;
pub mod test_support;

use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;

pub use codex_protocol::auth::AuthMode;
use codex_protocol::openai_models::ModelsResponse;
pub use config::ModelsManagerConfig;
pub use manager::is_open_source_model;
pub use manager::is_open_source_preset;
pub use models_modified::MODELS_MODIFIED_FILENAME;
pub use models_modified::apply_models_modified_from_codex_home;
pub use models_modified::apply_models_modified_from_path;
pub use models_modified::codex_home_models_modified_path;

/// Default filename for the external model catalog located under `CODEX_HOME` or package roots.
pub const MODELS_CATALOG_FILENAME: &str = "models.json";

/// Returns the user-scoped external model catalog path (`<codex_home>/models.json`).
pub fn codex_home_models_path(codex_home: &Path) -> PathBuf {
    codex_home.join(MODELS_CATALOG_FILENAME)
}

/// Returns candidate paths searched when `model_catalog_json` is not explicitly configured.
///
/// Search order (first existing file wins):
/// 1. `<codex_home>/models.json` (user override)
/// 2. `<exe_dir>/models.json` (flat install next to the executable)
/// 3. `<exe_dir>/../models.json` (packaged release layout: `bin/codex` + `models.json`)
/// 4. `<exe_dir>/codex-resources/models.json`
/// 5. `<exe_dir>/../codex-resources/models.json`
/// 6. `<exe_dir>/../../crates/models-manager/models.json` (direct Cargo `target/{debug,release}` run)
pub fn default_models_catalog_candidates(
    codex_home: &Path,
    current_exe: Option<&Path>,
) -> Vec<PathBuf> {
    let mut candidates = Vec::with_capacity(6);
    push_unique_path(&mut candidates, codex_home_models_path(codex_home));

    if let Some(exe_dir) = current_exe.and_then(Path::parent) {
        push_unique_path(&mut candidates, exe_dir.join(MODELS_CATALOG_FILENAME));
        if let Some(parent) = exe_dir.parent() {
            push_unique_path(&mut candidates, parent.join(MODELS_CATALOG_FILENAME));
            push_unique_path(
                &mut candidates,
                parent.join("codex-resources").join(MODELS_CATALOG_FILENAME),
            );
            if let Some(grandparent) = parent.parent() {
                push_unique_path(
                    &mut candidates,
                    grandparent
                        .join("crates")
                        .join("models-manager")
                        .join(MODELS_CATALOG_FILENAME),
                );
            }
        }
        push_unique_path(
            &mut candidates,
            exe_dir
                .join("codex-resources")
                .join(MODELS_CATALOG_FILENAME),
        );
    }

    candidates
}

fn push_unique_path(paths: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !paths.contains(&candidate) {
        paths.push(candidate);
    }
}

/// Loads and validates a model catalog JSON file from disk.
pub fn load_models_response_from_path(path: &Path) -> std::io::Result<ModelsResponse> {
    let file_contents = std::fs::read_to_string(path)?;
    let catalog = serde_json::from_str::<ModelsResponse>(&file_contents).map_err(|err| {
        std::io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "failed to parse model catalog path `{}` as JSON: {err}",
                path.display()
            ),
        )
    })?;
    if catalog.models.is_empty() {
        return Err(std::io::Error::new(
            ErrorKind::InvalidData,
            format!(
                "model catalog path `{}` must contain at least one model",
                path.display()
            ),
        ));
    }
    Ok(catalog)
}

/// Loads the first existing model catalog from `candidates`.
///
/// Missing files are skipped; I/O or JSON validation errors on an existing file are propagated.
pub fn load_models_response_from_candidates(
    candidates: &[PathBuf],
) -> std::io::Result<Option<ModelsResponse>> {
    for path in candidates {
        match load_models_response_from_path(path) {
            Ok(catalog) => return Ok(Some(catalog)),
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(None)
}

/// Loads `models.json` from `<codex_home>/models.json` or default executable/package locations,
/// then applies `<codex_home>/models_modified.json` if present.
///
/// Returns `Ok(None)` when neither a base catalog nor a non-empty `models_modified.json` exists,
/// and propagates I/O or JSON validation errors when an existing catalog or override file cannot
/// be read or parsed.
pub fn load_models_response_from_codex_home(
    codex_home: &Path,
) -> std::io::Result<Option<ModelsResponse>> {
    let current_exe = std::env::current_exe().ok();
    let candidates = default_models_catalog_candidates(codex_home, current_exe.as_deref());
    let base = load_models_response_from_candidates(&candidates)?;
    apply_models_modified_from_codex_home(base, codex_home)
}

/// Convert the client version string to a whole version string (e.g. "1.2.3-alpha.4" -> "1.2.3").
pub fn client_version_to_whole() -> String {
    format!(
        "{}.{}.{}",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH")
    )
}

#[cfg(test)]
#[path = "../test/lib_tests.rs"]
mod tests;
