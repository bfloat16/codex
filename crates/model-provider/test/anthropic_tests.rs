use super::*;
use codex_api::ANTHROPIC_MESSAGES_PATH;
use pretty_assertions::assert_eq;

#[test]
fn anthropic_uses_on_demand_compaction_for_remote_overrides() {
    for mode in [CompactionMode::RemoteV1, CompactionMode::RemoteV2] {
        let provider = create_model_provider(
            ModelProviderInfo {
                api_style: ModelProviderApiStyle::AnthropicStyle,
                compact: Some(mode),
                ..Default::default()
            },
            /*auth_manager*/ None,
        );
        assert_eq!(provider.info().compact, Some(CompactionMode::RemoteV1));
        assert_eq!(
            provider.capabilities().remote_compaction,
            RemoteCompactionSupport::V1
        );
    }
}

#[tokio::test]
async fn anthropic_key_uses_the_messages_endpoint_even_with_chatgpt_auth() {
    let chatgpt =
        AuthManager::from_auth_for_testing(CodexAuth::create_dummy_chatgpt_auth_for_testing());
    for (base_url, auth_manager, expected_url) in [
        (None, None, "https://api.anthropic.com/v1/messages"),
        (None, Some(chatgpt), "https://api.anthropic.com/v1/messages"),
        (
            Some("https://proxy.example.test/custom/"),
            None,
            "https://proxy.example.test/custom/messages",
        ),
    ] {
        let provider = create_model_provider(
            ModelProviderInfo {
                api_style: ModelProviderApiStyle::AnthropicStyle,
                base_url: base_url.map(str::to_owned),
                experimental_bearer_token: Some("test-key".into()),
                ..Default::default()
            },
            auth_manager,
        );
        let api = provider.api_provider().await.expect("resolve provider");
        let auth = provider.api_auth().await.expect("resolve auth");
        let headers = auth.to_auth_headers();
        assert_eq!(api.url_for_path(ANTHROPIC_MESSAGES_PATH), expected_url);
        assert_eq!(headers["x-api-key"], "test-key");
    }
}
