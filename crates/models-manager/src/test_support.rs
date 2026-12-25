//! Test-only helpers exposed for dependent crate tests.
//!
//! Production code should not depend on this module.

use std::path::Path;
use std::path::PathBuf;

use crate::MODELS_CATALOG_FILENAME;
use crate::ModelsManagerConfig;
use crate::load_models_response_from_path;
use crate::manager::construct_model_info_from_candidates;
use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelPreset;
use codex_protocol::openai_models::ModelsResponse;

/// Path to the repository reference `models.json` file (read from disk, never embedded in binaries).
pub fn repo_models_json_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(MODELS_CATALOG_FILENAME)
}

/// Loads the repository reference `models.json` from disk for tests.
pub fn repo_models_response() -> std::io::Result<ModelsResponse> {
    load_models_response_from_path(&repo_models_json_path())
}

/// Get model identifier without consulting remote state or cache.
pub fn get_model_offline_for_tests(model: Option<&str>) -> String {
    if let Some(model) = model {
        return model.to_string();
    }
    let mut response = repo_models_response().unwrap_or_default();
    response.models.sort_by_key(|model| model.priority);
    let presets: Vec<ModelPreset> = response.models.into_iter().map(Into::into).collect();
    presets
        .iter()
        .find(|preset| preset.show_in_picker)
        .or_else(|| presets.first())
        .map(|preset| preset.model.clone())
        .unwrap_or_default()
}

/// Build `ModelInfo` without consulting remote state or cache.
pub fn construct_model_info_offline_for_tests(
    model: &str,
    config: &ModelsManagerConfig,
) -> ModelInfo {
    let candidates: &[ModelInfo] = if let Some(model_catalog) = config.model_catalog.as_ref() {
        &model_catalog.models
    } else {
        &[]
    };
    construct_model_info_from_candidates(model, candidates, config)
}
