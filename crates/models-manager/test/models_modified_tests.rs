use std::io::ErrorKind;

use codex_protocol::openai_models::ModelMessages;
use codex_protocol::openai_models::ModelVisibility;
use codex_protocol::openai_models::ModelsResponse;
use codex_protocol::openai_models::PersistentTurnBudget;
use codex_protocol::openai_models::ReasoningEffort;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::MODELS_MODIFIED_FILENAME;
use super::apply_models_modified_from_codex_home;
use crate::MODELS_CATALOG_FILENAME;
use crate::load_models_response_from_codex_home;

fn base_catalog() -> ModelsResponse {
    let mut astra = crate::model_info::default_catalog_model_info("gpt-6.3-astra");
    astra.display_name = "GPT-6.3-Astra".to_string();
    astra.context_window = Some(272_000);
    astra.max_context_window = Some(872_000);
    astra.default_reasoning_level = Some(ReasoningEffort::Low);
    astra.model_messages = Some(ModelMessages {
        instructions_template: Some("original instructions".to_string()),
        persistent_instructions: Some("original persistent".to_string()),
        persistent_turn_budget: Some(PersistentTurnBudget {
            instructions: "original budget instructions".to_string(),
            deadline_template: "The task deadline is {{ deadline }}.".to_string(),
            budget_seconds: 86_400,
            refresh_interval_seconds: Some(43_200),
        }),
        ..Default::default()
    });
    ModelsResponse {
        models: vec![astra],
    }
}

#[test]
fn models_modified_deep_merges_existing_and_adds_missing_fields_and_models() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path();
    std::fs::write(
        codex_home.join(MODELS_CATALOG_FILENAME),
        serde_json::to_string(&base_catalog()).expect("serialize base"),
    )
    .expect("write models.json");

    std::fs::write(
        codex_home.join(MODELS_MODIFIED_FILENAME),
        r#"{
  "models": [
    {
      "slug": "gpt-6.3-astra",
      "context_window": 500000,
      "auto_compact_token_limit": 420000,
      "open_source": false,
      "model_messages": {
        "persistent_turn_budget": {
          "budget_seconds": 172800
        }
      }
    },
    {
      "slug": "custom/qwen-3-coder",
      "display_name": "Qwen 3 Coder",
      "open_source": true,
      "context_window": 131072,
      "default_reasoning_level": "medium",
      "supported_reasoning_levels": [
        { "effort": "low", "description": "Fast" },
        { "effort": "medium", "description": "Balanced" }
      ]
    }
  ]
}"#,
    )
    .expect("write models_modified.json");

    let catalog = load_models_response_from_codex_home(codex_home)
        .expect("load merged catalog")
        .expect("catalog should exist");
    assert_eq!(catalog.models.len(), 2);

    let astra = &catalog.models[0];
    assert_eq!(astra.slug, "gpt-6.3-astra");
    assert_eq!(astra.display_name, "GPT-6.3-Astra");
    assert_eq!(astra.context_window, Some(500_000));
    assert_eq!(astra.max_context_window, Some(872_000));
    assert_eq!(astra.auto_compact_token_limit, Some(420_000));
    assert_eq!(astra.default_reasoning_level, Some(ReasoningEffort::Low));
    let messages = astra
        .model_messages
        .as_ref()
        .expect("model_messages preserved");
    assert_eq!(
        messages.instructions_template.as_deref(),
        Some("original instructions")
    );
    assert_eq!(
        messages.persistent_instructions.as_deref(),
        Some("original persistent")
    );
    assert_eq!(
        messages.persistent_turn_budget,
        Some(PersistentTurnBudget {
            instructions: "original budget instructions".to_string(),
            deadline_template: "The task deadline is {{ deadline }}.".to_string(),
            budget_seconds: 172_800,
            refresh_interval_seconds: Some(43_200),
        })
    );

    let custom = &catalog.models[1];
    assert_eq!(custom.slug, "custom/qwen-3-coder");
    assert_eq!(custom.display_name, "Qwen 3 Coder");
    assert!(custom.open_source);
    assert_eq!(custom.visibility, ModelVisibility::List);
    assert_eq!(custom.context_window, Some(131_072));
    assert_eq!(custom.max_context_window, None);
    assert_eq!(custom.resolved_context_window(), Some(131_072));
    assert_eq!(
        custom.default_reasoning_level,
        Some(ReasoningEffort::Medium)
    );
    assert_eq!(custom.supported_reasoning_levels.len(), 2);
    assert!(!custom.used_fallback_model_metadata);
}

#[test]
fn models_modified_supports_slug_map_and_null_clearing_and_legacy_base_instructions() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path();
    std::fs::write(
        codex_home.join(MODELS_MODIFIED_FILENAME),
        r#"{
  "gpt-6.3-astra": {
    "base_instructions": "overridden prompt",
    "model_messages": {
      "persistent_turn_budget": null
    }
  }
}"#,
    )
    .expect("write models_modified.json");

    let merged = apply_models_modified_from_codex_home(Some(base_catalog()), codex_home)
        .expect("apply slug map")
        .expect("catalog should exist");
    let messages = merged.models[0]
        .model_messages
        .as_ref()
        .expect("model_messages present");
    assert_eq!(
        messages.instructions_template.as_deref(),
        Some("overridden prompt")
    );
    assert_eq!(messages.persistent_turn_budget, None);
    assert_eq!(
        messages.persistent_instructions.as_deref(),
        Some("original persistent")
    );
}

#[test]
fn models_modified_supports_top_level_array_and_empty_object() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path();

    std::fs::write(codex_home.join(MODELS_MODIFIED_FILENAME), "{}").expect("write empty");
    let unchanged = apply_models_modified_from_codex_home(Some(base_catalog()), codex_home)
        .expect("empty object is a no-op")
        .expect("catalog present");
    assert_eq!(unchanged, base_catalog());

    std::fs::write(
        codex_home.join(MODELS_MODIFIED_FILENAME),
        r#"[{"slug": "gpt-6.3-astra", "priority": 0}]"#,
    )
    .expect("write array");
    let updated = apply_models_modified_from_codex_home(Some(base_catalog()), codex_home)
        .expect("array overlay works")
        .expect("catalog present");
    assert_eq!(updated.models[0].priority, 0);
}

#[test]
fn models_modified_works_without_base_catalog() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path();
    std::fs::write(
        codex_home.join(MODELS_MODIFIED_FILENAME),
        r#"{"models": [{"slug": "only-in-modified", "open_source": true}]}"#,
    )
    .expect("write models_modified.json");

    let catalog = apply_models_modified_from_codex_home(/*base*/ None, codex_home)
        .expect("load standalone models_modified.json")
        .expect("catalog should be created");
    assert_eq!(catalog.models.len(), 1);
    assert_eq!(catalog.models[0].slug, "only-in-modified");
    assert!(catalog.models[0].open_source);
}

#[test]
fn models_modified_rejects_malformed_json_and_invalid_shapes() {
    let tmp = TempDir::new().expect("tempdir");
    let codex_home = tmp.path();

    for invalid in [
        "{not valid json",
        r#"{"models": "not-an-array"}"#,
        r#"{"models": [{"context_window": 123}]}"#,
        r#"{"model": [{"slug": "typo-key"}]}"#,
        r#"{"gpt-6.3-astra": {"slug": "wrong-slug"}}"#,
        r#"{"models": [{"slug": "gpt-6.3-astra", "context_window": "not-a-number"}]}"#,
    ] {
        std::fs::write(codex_home.join(MODELS_MODIFIED_FILENAME), invalid)
            .expect("write invalid models_modified.json");
        let err = apply_models_modified_from_codex_home(Some(base_catalog()), codex_home)
            .expect_err(&format!("expected invalid error for: {invalid}"));
        assert_eq!(err.kind(), ErrorKind::InvalidData);
    }
}
