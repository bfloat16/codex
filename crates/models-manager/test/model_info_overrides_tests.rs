use super::static_manager_for_tests;
use crate::ModelsManagerConfig;
use crate::manager::ModelsManager;
use codex_protocol::openai_models::TruncationMode;
use codex_protocol::openai_models::TruncationPolicyConfig;
use pretty_assertions::assert_eq;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_model_info_with_tool_output_override() {
    let config = ModelsManagerConfig {
        tool_output_token_limit: Some(123),
        ..Default::default()
    };
    let manager = static_manager_for_tests(
        crate::test_support::repo_models_response().expect("bundled models should parse"),
    );

    // Pick a model that ships in the bundled catalog so the override takes the token
    // truncation branch instead of falling back to byte-based metadata.
    let slug = crate::test_support::repo_models_response()
        .expect("bundled models.json should parse")
        .models
        .into_iter()
        .find(|model| model.truncation_policy.mode == TruncationMode::Tokens)
        .map(|model| model.slug)
        .expect("bundled catalog should contain a token-truncated model");

    let model_info = manager.get_model_info(&slug, &config).await;

    assert_eq!(
        model_info.truncation_policy,
        TruncationPolicyConfig::tokens(/*limit*/ 123)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn per_model_auto_compact_limit_overrides_global_and_zero_disables() {
    let models = crate::test_support::repo_models_response().expect("bundled models should parse");
    let first_slug = models.models[0].slug.clone();
    let second_slug = models.models[1].slug.clone();
    let manager = static_manager_for_tests(models);

    let mut per_model = std::collections::BTreeMap::new();
    per_model.insert(first_slug.clone(), 120_000);
    per_model.insert(second_slug.clone(), 0);
    let config = ModelsManagerConfig {
        model_auto_compact_token_limit: Some(180_000),
        model_auto_compact_token_limits: per_model,
        ..Default::default()
    };

    let first_info = manager.get_model_info(&first_slug, &config).await;
    assert_eq!(first_info.auto_compact_token_limit(), Some(120_000));

    let second_info = manager.get_model_info(&second_slug, &config).await;
    assert_eq!(second_info.auto_compact_token_limit(), None);

    // Unconfigured model falls back to global model_auto_compact_token_limit.
    let fallback_info = manager
        .get_model_info("unconfigured-test-model", &config)
        .await;
    assert_eq!(fallback_info.auto_compact_token_limit(), Some(180_000));
}
