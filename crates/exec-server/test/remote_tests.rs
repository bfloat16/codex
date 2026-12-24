use std::sync::Arc;

use codex_api::AuthProvider;
use codex_http_client::OutboundProxyPolicy;
use http::HeaderMap;
use http::HeaderValue;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::trace::SdkTracerProvider;
use pretty_assertions::assert_eq;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tracing::Instrument;
use tracing_subscriber::prelude::*;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_partial_json;
use wiremock::matchers::header;
use wiremock::matchers::header_regex;
use wiremock::matchers::method;
use wiremock::matchers::path;

use super::*;

#[derive(Debug)]
struct StaticRegistryAuthProvider;

impl AuthProvider for StaticRegistryAuthProvider {
    fn add_auth_headers(&self, _headers: &mut HeaderMap) {}

    fn resolve_auth_headers(&self) -> codex_api::AuthHeadersFuture<'_> {
        Box::pin(async {
            let mut headers = HeaderMap::new();
            let _ = headers.insert(
                http::header::AUTHORIZATION,
                HeaderValue::from_static("Bearer registry-token"),
            );
            let _ = headers.insert(
                "ChatGPT-Account-ID",
                HeaderValue::from_static("workspace-123"),
            );
            Ok(headers)
        })
    }
}

fn static_registry_auth_provider() -> SharedAuthProvider {
    Arc::new(StaticRegistryAuthProvider)
}

#[tokio::test(flavor = "current_thread")]
async fn register_environment_posts_with_auth_provider_headers() {
    let provider = SdkTracerProvider::builder().build();
    let tracer = provider.tracer("exec-server-test");
    let subscriber =
        tracing_subscriber::registry().with(tracing_opentelemetry::layer().with_tracer(tracer));
    let _guard = subscriber.set_default();
    tracing::callsite::rebuild_interest_cache();
    let server = MockServer::start().await;
    let executor_public_key = NoiseChannelIdentity::generate()
        .expect("identity")
        .public_key();
    Mock::given(method("POST"))
        .and(path("/cloud/environment/environment-requested/register"))
        .and(header("authorization", "Bearer registry-token"))
        .and(header("chatgpt-account-id", "workspace-123"))
        .and(header_regex(
            "traceparent",
            "^00-[0-9a-f]{32}-[0-9a-f]{16}-0[01]$",
        ))
        .and(body_partial_json(serde_json::json!({
            "security_profile": NOISE_RELAY_SECURITY_PROFILE,
            "executor_public_key": executor_public_key.clone(),
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "environment_id": "environment-requested",
            "url": "wss://rendezvous.test/cloud-agent/default/ws/environment/environment-requested?role=environment&sig=abc",
            "security_profile": NOISE_RELAY_SECURITY_PROFILE,
            "executor_registration_id": "registration-1",
        })))
        .mount(&server)
        .await;
    let client = EnvironmentRegistryClient::new(server.uri(), static_registry_auth_provider())
        .expect("client");

    let response = client
        .register_environment("environment-requested", &executor_public_key)
        .instrument(tracing::info_span!("remote-operation"))
        .await
        .expect("register environment");

    assert_eq!(
        response,
        EnvironmentRegistryRegistrationResponse {
            environment_id: "environment-requested".to_string(),
            url: "wss://rendezvous.test/cloud-agent/default/ws/environment/environment-requested?role=environment&sig=abc".to_string(),
            security_profile: NOISE_RELAY_SECURITY_PROFILE.to_string(),
            executor_registration_id: "registration-1".to_string(),
        }
    );
}

#[tokio::test]
async fn noise_connect_provider_requests_and_validates_a_full_bundle() {
    let server = MockServer::start().await;
    let harness_public_key = NoiseChannelIdentity::generate()
        .expect("identity")
        .public_key();
    let executor_public_key = NoiseChannelIdentity::generate()
        .expect("identity")
        .public_key();
    Mock::given(method("POST"))
        .and(path("/cloud/environment/environment-requested/connect"))
        .and(header("authorization", "Bearer registry-token"))
        .and(header("chatgpt-account-id", "workspace-123"))
        .and(body_partial_json(serde_json::json!({
            "harness_public_key": harness_public_key.clone(),
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "environment_id": "environment-requested",
            "url": "wss://rendezvous.test/cloud-agent/default/ws/environment/environment-requested?role=harness&sig=abc",
            "security_profile": NOISE_RELAY_SECURITY_PROFILE,
            "executor_registration_id": "registration-1",
            "executor_public_key": executor_public_key.clone(),
            "harness_key_authorization": "authorization-1",
        })))
        .mount(&server)
        .await;
    let config = NoiseRendezvousEnvironmentConfig::new(
        server.uri(),
        "environment-requested".to_string(),
        "registry-token".to_string(),
        Some("workspace-123".to_string()),
    )
    .expect("noise configuration");

    let bundle = config
        .into_connect_provider(HttpClientFactory::new(
            codex_http_client::OutboundProxyPolicy::ReqwestDefault,
        ))
        .expect("Noise connect provider")
        .connect_bundle(harness_public_key)
        .await
        .expect("Noise connect bundle");

    assert_eq!(
        bundle.websocket_url,
        "wss://rendezvous.test/cloud-agent/default/ws/environment/environment-requested?role=harness&sig=abc"
    );
    assert_eq!(bundle.environment_id, "environment-requested");
    assert_eq!(bundle.executor_registration_id, "registration-1");
    assert_eq!(bundle.executor_public_key, executor_public_key);
    assert_eq!(bundle.harness_key_authorization, "authorization-1");
}

#[tokio::test]
async fn connect_environment_times_out_when_registry_stalls() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/cloud/environment/environment-requested/connect"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(1)))
        .mount(&server)
        .await;
    let mut client = EnvironmentRegistryClient::new(server.uri(), static_registry_auth_provider())
        .expect("client");
    client.connect_timeout = Duration::from_millis(50);
    let harness_public_key = NoiseChannelIdentity::generate()
        .expect("identity")
        .public_key();

    let error = match client
        .connect_environment("environment-requested", harness_public_key)
        .await
    {
        Ok(_) => panic!("stalled connect response should time out"),
        Err(error) => error,
    };

    assert!(matches!(
        error,
        ExecServerError::EnvironmentRegistryRequest(error) if error.is_timeout()
    ));
}

#[tokio::test]
async fn connect_environment_times_out_when_registry_response_body_stalls() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("registry listener should bind");
    let registry_url = format!(
        "http://{}",
        listener
            .local_addr()
            .expect("registry listener should have an address")
    );
    tokio::spawn(async move {
        let (mut stream, _) = listener
            .accept()
            .await
            .expect("registry request should connect");
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 256\r\n\r\n{",
            )
            .await
            .expect("registry response headers should write");
        sleep(Duration::from_secs(1)).await;
    });
    let mut client = EnvironmentRegistryClient::new(registry_url, static_registry_auth_provider())
        .expect("client");
    client.connect_timeout = Duration::from_millis(50);
    let harness_public_key = NoiseChannelIdentity::generate()
        .expect("identity")
        .public_key();

    let error = match client
        .connect_environment("environment-requested", harness_public_key)
        .await
    {
        Ok(_) => panic!("stalled connect response body should time out"),
        Err(error) => error,
    };

    assert!(matches!(
        error,
        ExecServerError::EnvironmentRegistryRequest(error) if error.is_timeout()
    ));
}

#[tokio::test]
async fn connect_environment_retries_interrupted_registry_response_bodies() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("registry listener should bind");
    let registry_url = format!(
        "http://{}",
        listener
            .local_addr()
            .expect("registry listener should have an address")
    );
    tokio::spawn(async move {
        let (mut stream, _) = listener
            .accept()
            .await
            .expect("registry request should connect");
        let mut request = [0_u8; 4096];
        let bytes_read = stream
            .read(&mut request)
            .await
            .expect("registry request should arrive before the response");
        assert_ne!(bytes_read, 0, "registry request should not be empty");
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 256\r\n\r\n{",
            )
            .await
            .expect("registry response headers should write");
        stream
            .shutdown()
            .await
            .expect("registry connection should close");
    });
    let client = EnvironmentRegistryClient::new(registry_url, static_registry_auth_provider())
        .expect("client");
    let harness_public_key = NoiseChannelIdentity::generate()
        .expect("identity")
        .public_key();

    let error = client
        .connect_environment("environment-requested", harness_public_key)
        .await
        .err()
        .expect("interrupted response body must fail");

    assert!(
        crate::client::is_retryable_registry_error(&error),
        "interrupted registry response body should be retryable: {error:?}"
    );
    assert!(matches!(
        error,
        ExecServerError::EnvironmentRegistryRequest(_)
    ));
}

#[tokio::test]
async fn connect_environment_does_not_retry_malformed_successful_responses() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/cloud/environment/environment-requested/connect"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{"))
        .mount(&server)
        .await;
    let client = EnvironmentRegistryClient::new(server.uri(), static_registry_auth_provider())
        .expect("client");
    let harness_public_key = NoiseChannelIdentity::generate()
        .expect("identity")
        .public_key();

    let error = client
        .connect_environment("environment-requested", harness_public_key)
        .await
        .err()
        .expect("malformed response must fail");

    assert!(!crate::client::is_retryable_registry_error(&error));
    assert!(matches!(error, ExecServerError::Json(_)));
}

#[tokio::test]
async fn register_environment_does_not_follow_redirects_with_auth_headers() {
    let server = MockServer::start().await;
    let executor_public_key = NoiseChannelIdentity::generate()
        .expect("identity")
        .public_key();
    Mock::given(method("POST"))
        .and(path("/cloud/environment/environment-requested/register"))
        .and(header("authorization", "Bearer registry-token"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", format!("{}/redirect-target", server.uri())),
        )
        .mount(&server)
        .await;
    Mock::given(path("/redirect-target"))
        .and(header("authorization", "Bearer registry-token"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let client = EnvironmentRegistryClient::new(server.uri(), static_registry_auth_provider())
        .expect("client");

    let error = client
        .register_environment("environment-requested", &executor_public_key)
        .await
        .expect_err("redirect response should not be followed");

    assert!(matches!(
        error,
        ExecServerError::EnvironmentRegistryHttp {
            status: StatusCode::FOUND,
            ..
        }
    ));
}

#[test]
fn remote_environment_config_preserves_http_client_factory_policy() {
    let config = RemoteEnvironmentConfig::new(
        "https://registry.example".to_string(),
        "env-1".to_string(),
        static_registry_auth_provider(),
        HttpClientFactory::new(OutboundProxyPolicy::RespectSystemProxy),
    )
    .expect("config");

    assert_eq!(
        config.http_client_factory.outbound_proxy_policy(),
        OutboundProxyPolicy::RespectSystemProxy
    );
}

#[test]
fn remote_environment_config_new_defaults_to_noise_transport() {
    let config = RemoteEnvironmentConfig::new(
        "https://registry.example".to_string(),
        "env-1".to_string(),
        static_registry_auth_provider(),
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    )
    .expect("config");

    assert_eq!(config.transport, RemoteEnvironmentTransport::Noise);
}

#[test]
fn remote_environment_config_new_with_transport_preserves_direct_transport() {
    let config = RemoteEnvironmentConfig::new_with_transport(
        "https://registry.example".to_string(),
        "env-1".to_string(),
        RemoteEnvironmentTransport::Direct,
        static_registry_auth_provider(),
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    )
    .expect("config");

    assert_eq!(config.transport, RemoteEnvironmentTransport::Direct);
}

#[test]
fn debug_output_redacts_auth_provider() {
    let config = RemoteEnvironmentConfig::new(
        "https://registry.example".to_string(),
        "env-1".to_string(),
        static_registry_auth_provider(),
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    )
    .expect("config");

    let debug = format!("{config:?}");

    assert!(debug.contains("<redacted>"));
    assert!(!debug.contains("workspace-123"));
}
