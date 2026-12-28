//! User-scoped `CODEX_HOME/models_modified.json` overlay for `models.json`.
//!
//! Entries whose `slug` matches an existing model recursively merge onto that model's JSON object
//! (overriding existing fields and adding missing fields while preserving unspecified siblings).
//! Entries with a new `slug` start from a visible default `ModelInfo` template and apply the user's
//! fields on top.

use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;

use codex_protocol::openai_models::ModelInfo;
use codex_protocol::openai_models::ModelVisibility;
use codex_protocol::openai_models::ModelsResponse;
use serde_json::Map;
use serde_json::Value;

/// Filename for the optional user model-catalog overlay under `CODEX_HOME`.
pub const MODELS_MODIFIED_FILENAME: &str = "models_modified.json";

/// Returns the user-scoped model-catalog overlay path (`<codex_home>/models_modified.json`).
pub fn codex_home_models_modified_path(codex_home: &Path) -> PathBuf {
    codex_home.join(MODELS_MODIFIED_FILENAME)
}

/// Applies `<codex_home>/models_modified.json` to an optional base catalog if the file exists.
///
/// Missing `models_modified.json` files are ignored. Existing files that cannot be read, parsed,
/// or deserialized into valid model metadata return an error.
pub fn apply_models_modified_from_codex_home(
    base: Option<ModelsResponse>,
    codex_home: &Path,
) -> std::io::Result<Option<ModelsResponse>> {
    let modified_path = codex_home_models_modified_path(codex_home);
    apply_models_modified_from_path(base, &modified_path)
}

/// Applies a `models_modified.json` overlay file at `modified_path` to an optional base catalog.
pub fn apply_models_modified_from_path(
    base: Option<ModelsResponse>,
    modified_path: &Path,
) -> std::io::Result<Option<ModelsResponse>> {
    let contents = match std::fs::read_to_string(modified_path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(base),
        Err(err) => return Err(err),
    };

    let entries = parse_models_modified_entries(&contents, modified_path)?;
    if entries.is_empty() {
        return Ok(base);
    }

    let base_models = base.map(|catalog| catalog.models).unwrap_or_default();
    let merged = merge_models_with_entries(base_models, entries, modified_path)?;
    if merged.is_empty() {
        return Ok(None);
    }
    Ok(Some(ModelsResponse { models: merged }))
}

/// Applies `<codex_home>/models_modified.json` directly onto an in-memory model list.
pub(crate) fn apply_models_modified_to_vec(
    models: Vec<ModelInfo>,
    codex_home: &Path,
) -> std::io::Result<Vec<ModelInfo>> {
    let base = (!models.is_empty()).then_some(ModelsResponse { models });
    Ok(apply_models_modified_from_codex_home(base, codex_home)?
        .map(|catalog| catalog.models)
        .unwrap_or_default())
}

fn parse_models_modified_entries(
    contents: &str,
    path: &Path,
) -> std::io::Result<Vec<(String, Map<String, Value>)>> {
    let root: Value = serde_json::from_str(contents).map_err(|err| {
        invalid_data(
            path,
            format!("failed to parse model overrides as JSON: {err}"),
        )
    })?;

    match root {
        Value::Array(items) => parse_entry_array(items, path),
        Value::Object(mut map) => {
            map.remove("$schema");
            if let Some(models_value) = map.remove("models") {
                let Value::Array(items) = models_value else {
                    return Err(invalid_data(
                        path,
                        "`models` must be a JSON array of model override objects",
                    ));
                };
                return parse_entry_array(items, path);
            }
            if map.is_empty() {
                return Ok(Vec::new());
            }
            let mut entries = Vec::with_capacity(map.len());
            for (slug_key, value) in map {
                let trimmed_key = slug_key.trim();
                if trimmed_key.is_empty() {
                    return Err(invalid_data(path, "model slug key must not be empty"));
                }
                let Value::Object(mut patch) = value else {
                    return Err(invalid_data(
                        path,
                        format!(
                            "override for `{slug_key}` must be a JSON object (or wrap entries in a top-level `models` array)"
                        ),
                    ));
                };
                match patch.get("slug") {
                    Some(Value::String(slug)) if slug == &slug_key => {}
                    Some(_) => {
                        return Err(invalid_data(
                            path,
                            format!(
                                "override for `{slug_key}` has a mismatched or non-string `slug` field"
                            ),
                        ));
                    }
                    None => {
                        patch.insert("slug".to_string(), Value::String(slug_key.clone()));
                    }
                }
                entries.push((slug_key, patch));
            }
            Ok(entries)
        }
        _ => Err(invalid_data(
            path,
            "root value must be a JSON object (e.g. `{\"models\": [...]}` or `{\"<slug>\": {...}}`) or a JSON array",
        )),
    }
}

fn parse_entry_array(
    items: Vec<Value>,
    path: &Path,
) -> std::io::Result<Vec<(String, Map<String, Value>)>> {
    let mut entries = Vec::with_capacity(items.len());
    for (index, item) in items.into_iter().enumerate() {
        let Value::Object(patch) = item else {
            return Err(invalid_data(
                path,
                format!("entry at index {index} must be a JSON object"),
            ));
        };
        let slug = patch
            .get("slug")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|slug| !slug.is_empty())
            .ok_or_else(|| {
                invalid_data(
                    path,
                    format!("entry at index {index} must include a non-empty string `slug`"),
                )
            })?
            .to_string();
        entries.push((slug, patch));
    }
    Ok(entries)
}

fn merge_models_with_entries(
    base_models: Vec<ModelInfo>,
    entries: Vec<(String, Map<String, Value>)>,
    path: &Path,
) -> std::io::Result<Vec<ModelInfo>> {
    let mut model_values: Vec<(String, Value)> = Vec::with_capacity(base_models.len());
    for model in base_models {
        let slug = model.slug.clone();
        let value = serde_json::to_value(model).map_err(|err| {
            invalid_data(
                path,
                format!("failed to serialize base model `{slug}` for override merge: {err}"),
            )
        })?;
        model_values.push((slug, value));
    }

    for (slug, mut patch) in entries {
        normalize_legacy_base_instructions_patch(&mut patch);
        if let Some((_, existing)) = model_values
            .iter_mut()
            .find(|(existing_slug, _)| *existing_slug == slug)
        {
            deep_merge_json(existing, Value::Object(patch));
        } else {
            let mut template = default_new_model_value(&slug, path)?;
            deep_merge_json(&mut template, Value::Object(patch));
            model_values.push((slug, template));
        }
    }

    let merged_root = Value::Object(Map::from_iter([(
        "models".to_string(),
        Value::Array(model_values.into_iter().map(|(_, value)| value).collect()),
    )]));
    let catalog: ModelsResponse = serde_json::from_value(merged_root).map_err(|err| {
        invalid_data(
            path,
            format!("failed to deserialize merged model catalog: {err}"),
        )
    })?;
    Ok(catalog.models)
}

/// Maps a legacy top-level `base_instructions` override into `model_messages.instructions_template`
/// when `model_messages.instructions_template` is not also explicitly supplied.
fn normalize_legacy_base_instructions_patch(patch: &mut Map<String, Value>) {
    let Some(base_instructions) = patch.remove("base_instructions") else {
        return;
    };
    let has_explicit_template = patch
        .get("model_messages")
        .and_then(Value::as_object)
        .is_some_and(|messages| messages.contains_key("instructions_template"));
    if has_explicit_template {
        return;
    }
    let messages_entry = patch
        .entry("model_messages".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if let Value::Object(messages) = messages_entry {
        messages.insert("instructions_template".to_string(), base_instructions);
    }
}

fn default_new_model_value(slug: &str, path: &Path) -> std::io::Result<Value> {
    let mut model = crate::model_info::default_catalog_model_info(slug);
    model.visibility = ModelVisibility::List;
    model.max_context_window = None;
    serde_json::to_value(model).map_err(|err| {
        invalid_data(
            path,
            format!("failed to initialize default metadata for new model `{slug}`: {err}"),
        )
    })
}

fn deep_merge_json(base: &mut Value, patch: Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (key, patch_value) in patch_map {
                if let Some(base_value) = base_map.get_mut(&key) {
                    deep_merge_json(base_value, patch_value);
                } else {
                    base_map.insert(key, patch_value);
                }
            }
        }
        (base_slot, patch_value) => {
            *base_slot = patch_value;
        }
    }
}

fn invalid_data(path: &Path, message: impl Into<String>) -> std::io::Error {
    std::io::Error::new(
        ErrorKind::InvalidData,
        format!("invalid `{}`: {}", path.display(), message.into()),
    )
}

#[cfg(test)]
#[path = "../test/models_modified_tests.rs"]
mod tests;
