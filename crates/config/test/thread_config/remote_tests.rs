use std::collections::BTreeMap;
use std::collections::HashMap;
use std::num::NonZeroU64;

use codex_model_provider_info::ModelProviderInfo;
use codex_model_provider_info::WireApi;
use codex_protocol::config_types::ModelProviderAuthInfo;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use tonic::Request;
use tonic::Response;
use tonic::Status;
use tonic::transport::Server;

use super::proto::thread_config_loader_server;
use super::proto::thread_config_loader_server::ThreadConfigLoaderServer;
use super::*;
use crate::SessionThreadConfig;
use crate::UserThreadConfig;

struct TestServer {
    sources: Vec<proto::ThreadConfigSource>,
    expected_cwd: String,
}

impl TestServer {
    async fn load(
        &self,
        request: Request<proto::LoadThreadConfigRequest>,
    ) -> Result<Response<proto::LoadThreadConfigResponse>, Status> {
        assert_eq!(
            request.into_inner(),
            proto::LoadThreadConfigRequest {
                thread_id: Some("thread-1".to_string()),
                cwd: Some(self.expected_cwd.clone()),
            }
        );

        Ok(Response::new(proto::LoadThreadConfigResponse {
            sources: self.sources.clone(),
        }))
    }
}

impl thread_config_loader_server::ThreadConfigLoader for TestServer {
    fn load<'a, 'async_trait>(
        &'a self,
        request: Request<proto::LoadThreadConfigRequest>,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<Response<proto::LoadThreadConfigResponse>, Status>,
                > + Send
                + 'async_trait,
        >,
    >
    where
        'a: 'async_trait,
        Self: 'async_trait,
    {
        Box::pin(TestServer::load(self, request))
    }
}

#[tokio::test]
async fn load_thread_config_calls_remote_service() {
    let cwd = workspace_dir().join("project");
    let expected_cwd = cwd.to_string_lossy().into_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let addr = listener.local_addr().expect("test server addr");
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        Server::builder()
            .add_service(ThreadConfigLoaderServer::new(TestServer {
                sources: proto_sources(),
                expected_cwd,
            }))
            .serve_with_incoming_shutdown(
                tokio_stream::wrappers::TcpListenerStream::new(listener),
                async {
                    let _ = shutdown_rx.await;
                },
            )
            .await
    });

    let loader = RemoteThreadConfigLoader::new(format!("http://{addr}"));
    let loaded = loader
        .load(ThreadConfigContext {
            thread_id: Some("thread-1".to_string()),
            cwd: Some(cwd),
        })
        .await;

    let _ = shutdown_tx.send(());
    server.await.expect("join server").expect("server");

    assert_eq!(loaded.expect("load thread config"), expected_sources());
}

#[test]
fn load_thread_config_request_sets_timeout() {
    let request = load_thread_config_request(ThreadConfigContext::default());

    assert_eq!(
        request
            .metadata()
            .get("grpc-timeout")
            .and_then(|value| value.to_str().ok()),
        Some("5000000u")
    );
}

#[test]
fn model_provider_proto_roundtrips_through_domain_type() {
    let mut expected = expected_provider();
    expected.auth = None;
    expected.experimental_bearer_token = Some("synthetic-provider-token".into());
    expected.disable_tool_search = true;
    let proto = model_provider_to_proto("local", expected.clone());
    assert!(proto.supports_standalone_web_search);
    assert!(proto.disable_tool_search);
    let (id, actual) = model_provider_from_proto(proto).expect("model provider from proto");

    assert_eq!(id, "local");
    assert_eq!(actual, expected);
}

#[test]
fn model_provider_proto_defaults_standalone_web_search_to_false() {
    let expected = ModelProviderInfo {
        supports_standalone_web_search: false,
        ..expected_provider()
    };
    let proto = model_provider_to_proto("local", expected.clone());
    assert!(!proto.supports_standalone_web_search);
    let (id, actual) = model_provider_from_proto(proto).expect("model provider from proto");

    assert_eq!(id, "local");
    assert_eq!(actual, expected);
}

fn proto_sources() -> Vec<proto::ThreadConfigSource> {
    let workspace_cwd = workspace_dir().to_string_lossy().into_owned();
    vec![
        proto::ThreadConfigSource {
            source: Some(proto::thread_config_source::Source::Session(
                proto::SessionThreadConfig {
                    model_provider: Some("local".to_string()),
                    model_providers: vec![proto::ModelProvider {
                        id: "local".to_string(),
                        name: "Local".to_string(),
                        base_url: Some("http://127.0.0.1:8061/api/codex".to_string()),
                        env_key: None,
                        env_key_instructions: None,
                        experimental_bearer_token: None,
                        auth: Some(proto::ModelProviderAuthInfo {
                            command: "token-helper".to_string(),
                            args: vec!["--json".to_string()],
                            timeout_ms: 5_000,
                            refresh_interval_ms: 300_000,
                            cwd: workspace_cwd,
                        }),
                        wire_api: proto::WireApi::Responses.into(),
                        query_params: Some(proto::StringMap {
                            values: HashMap::from([(
                                "api-version".to_string(),
                                "2026-04-16".to_string(),
                            )]),
                        }),
                        http_headers: Some(proto::StringMap {
                            values: HashMap::from([("X-Test".to_string(), "enabled".to_string())]),
                        }),
                        env_http_headers: Some(proto::StringMap {
                            values: HashMap::from([(
                                "X-Env".to_string(),
                                "LOCAL_HEADER".to_string(),
                            )]),
                        }),
                        request_max_retries: Some(7),
                        stream_max_retries: Some(8),
                        stream_idle_timeout_ms: Some(9_000),
                        websocket_connect_timeout_ms: Some(10_000),
                        requires_openai_auth: false,
                        supports_websockets: true,
                        supports_standalone_web_search: true,
                        disable_tool_search: false,
                    }],
                    features: HashMap::from([
                        ("plugins".to_string(), false),
                        ("tools".to_string(), true),
                    ]),
                },
            )),
        },
        proto::ThreadConfigSource {
            source: Some(proto::thread_config_source::Source::User(
                proto::UserThreadConfig {},
            )),
        },
    ]
}

fn expected_sources() -> Vec<ThreadConfigSource> {
    vec![
        ThreadConfigSource::Session(SessionThreadConfig {
            model_provider: Some("local".to_string()),
            model_providers: HashMap::from([("local".to_string(), expected_provider())]),
            features: BTreeMap::from([("plugins".to_string(), false), ("tools".to_string(), true)]),
        }),
        ThreadConfigSource::User(UserThreadConfig::default()),
    ]
}

fn expected_provider() -> ModelProviderInfo {
    ModelProviderInfo {
        name: "Local".to_string(),
        base_url: Some("http://127.0.0.1:8061/api/codex".to_string()),
        env_key: None,
        env_key_instructions: None,
        experimental_bearer_token: None,
        auth: Some(ModelProviderAuthInfo {
            command: "token-helper".to_string(),
            args: vec!["--json".into()],
            timeout_ms: NonZeroU64::new(5_000).expect("non-zero timeout"),
            refresh_interval_ms: 300_000,
            cwd: workspace_dir(),
        }),
        wire_api: WireApi::Responses,
        compact: None,
        query_params: Some(HashMap::from([(
            "api-version".to_string(),
            "2026-04-16".into(),
        )])),
        http_headers: Some(HashMap::from([("X-Test".to_string(), "enabled".into())])),
        env_http_headers: Some(HashMap::from([(
            "X-Env".to_string(),
            "LOCAL_HEADER".to_string(),
        )])),
        request_max_retries: Some(7),
        stream_max_retries: Some(8),
        stream_idle_timeout_ms: Some(9_000),
        websocket_connect_timeout_ms: Some(10_000),
        requires_openai_auth: false,
        supports_websockets: true,
        supports_standalone_web_search: true,
        disable_tool_search: false,
    }
}

fn workspace_dir() -> AbsolutePathBuf {
    AbsolutePathBuf::current_dir()
        .expect("current dir")
        .join("workspace")
}
