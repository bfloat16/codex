use super::*;
use codex_model_provider_info::WireApi;
use pretty_assertions::assert_eq;

#[test]
fn collect_auth_env_telemetry_buckets_provider_env_key_name() {
    let provider = ModelProviderInfo {
        name: "Custom".to_string(),
        base_url: None,
        env_key: Some("sk-should-not-leak".to_string()),
        env_key_instructions: None,
        experimental_bearer_token: None,
        auth: None,
        api_style: Default::default(),
        wire_api: WireApi::Responses,
        compact: None,
        query_params: None,
        http_headers: None,
        env_http_headers: None,
        request_max_retries: None,
        stream_max_retries: None,
        stream_idle_timeout_ms: None,
        websocket_connect_timeout_ms: None,
        requires_openai_auth: false,
        supports_websockets: false,
        supports_standalone_web_search: false,
        disable_tool_search: false,
    };

    let telemetry = collect_auth_env_telemetry(&provider, /*codex_api_key_env_enabled*/ false);

    assert_eq!(
        telemetry.provider_env_key_name,
        Some("configured".to_string())
    );
}
