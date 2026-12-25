pub mod cache;
pub mod collaboration_mode_presets;
pub(crate) mod config;
pub mod manager;
pub mod model_info;
pub mod model_presets;
pub mod test_support;

use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;

pub use codex_protocol::auth::AuthMode;
use codex_protocol::openai_models::ModelsResponse;
pub use config::ModelsManagerConfig;
pub use manager::is_open_source_model;
pub use manager::is_open_source_preset;

/// Default filename for the external model catalog located under `CODEX_HOME`.
pub const MODELS_CATALOG_FILENAME: &str = "models.json";

/// Returns the default external model catalog path (`<codex_home>/models.json`).
pub fn codex_home_models_path(codex_home: &Path) -> PathBuf {
    codex_home.join(MODELS_CATALOG_FILENAME)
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

/// Loads `<codex_home>/models.json` when present.
///
/// Returns `Ok(None)` when the file does not exist, and propagates I/O or JSON
/// validation errors when the file exists but cannot be read or parsed.
pub fn load_models_response_from_codex_home(
    codex_home: &Path,
) -> std::io::Result<Option<ModelsResponse>> {
    let path = codex_home_models_path(codex_home);
    match load_models_response_from_path(&path) {
        Ok(catalog) => Ok(Some(catalog)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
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
