use super::*;
use crate::manager::construct_model_info_from_candidates;
use pretty_assertions::assert_eq;

#[test]
fn unknown_models_keep_generic_defaults_and_accept_an_explicit_larger_window() {
    let config = ModelsManagerConfig {
        model_context_window: Some(1_000_000),
        ..Default::default()
    };
    for slug in [
        "open-source-model",
        "claude-opus-4-7",
        "oss-1M",
        "custom/not-claude-opus-5",
        "claude-sonnet-4-5-distill",
        "claude-opus-5-60",
    ] {
        let mut expected = ModelInfo {
            visibility: ModelVisibility::None,
            used_fallback_model_metadata: true,
            max_context_window: None,
            ..default_catalog_model_info(slug)
        };
        assert_eq!(model_info_from_slug(slug), expected);
        expected.context_window = config.model_context_window;
        assert_eq!(
            construct_model_info_from_candidates(slug, &[], &config),
            expected
        );
    }
}

#[test]
fn catalog_limit_caps_the_configured_window() {
    let mut entry = default_catalog_model_info("claude-opus-5");
    entry.max_context_window = Some(320_000);
    let config = ModelsManagerConfig {
        model_context_window: Some(1_000_000),
        ..Default::default()
    };
    let info = construct_model_info_from_candidates(
        "custom/claude-opus-5",
        std::slice::from_ref(&entry),
        &config,
    );
    entry.slug = "custom/claude-opus-5".to_string();
    entry.context_window = entry.max_context_window;
    assert_eq!(info, entry);
}
