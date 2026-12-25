use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::WireApi;
use pretty_assertions::assert_eq;

use super::*;

#[tokio::test]
async fn loader_returns_session_and_user_sources() {
    let loader = StaticThreadConfigLoader::new(vec![
        ThreadConfigSource::Session(SessionThreadConfig {
            model_provider: Some("local".to_string()),
            model_providers: HashMap::from([("local".to_string(), test_provider("local"))]),
            features: BTreeMap::from([("plugins".to_string(), false)]),
        }),
        ThreadConfigSource::User(UserThreadConfig::default()),
    ]);

    let sources = loader
        .load(ThreadConfigContext {
            thread_id: Some("thread-1".to_string()),
            ..Default::default()
        })
        .await
        .expect("thread config loads");

    assert_eq!(
        sources,
        vec![
            ThreadConfigSource::Session(SessionThreadConfig {
                model_provider: Some("local".to_string()),
                model_providers: HashMap::from([("local".to_string(), test_provider("local"))]),
                features: BTreeMap::from([("plugins".to_string(), false)]),
            }),
            ThreadConfigSource::User(UserThreadConfig::default()),
        ]
    );
}

#[tokio::test]
async fn loader_translates_sources_to_config_layers() {
    let loader = StaticThreadConfigLoader::new(vec![
        ThreadConfigSource::User(UserThreadConfig::default()),
        ThreadConfigSource::Session(SessionThreadConfig {
            model_provider: Some("local".to_string()),
            model_providers: HashMap::from([("local".to_string(), test_provider("local"))]),
            features: BTreeMap::from([("plugins".to_string(), false)]),
        }),
    ]);
    let layers = loader
        .load_config_layers(ThreadConfigContext {
            cwd: Some(
                AbsolutePathBuf::from_absolute_path_checked(std::env::temp_dir().join("project"))
                    .expect("absolute cwd"),
            ),
            ..Default::default()
        })
        .await
        .expect("thread config layers load");

    assert_eq!(
        layers,
        vec![ConfigLayerEntry::new(
            ConfigLayerSource::SessionFlags,
            toml::toml! {
                model_provider = "local"

                [model_providers.local]
                name = "local"
                base_url = "http://127.0.0.1:8061/api/codex"
                wire_api = "responses"
                requires_openai_auth = false
                supports_websockets = true
                supports_standalone_web_search = true
                disable_tool_search = false

                [features]
                plugins = false
            }
            .into()
        )]
    );
}

fn test_provider(name: &str) -> ModelProviderInfo {
    ModelProviderInfo {
        name: name.to_string(),
        base_url: Some("http://127.0.0.1:8061/api/codex".to_string()),
        env_key: None,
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
        supports_websockets: true,
        supports_standalone_web_search: true,
        disable_tool_search: false,
    }
}
