use super::*;
use codex_http_client::ClientRouteClass;
use codex_http_client::HttpClientFactory;
use codex_http_client::OutboundProxyPolicy;
use core_test_support::skip_if_no_network;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::ResponseTemplate;
use wiremock::matchers::method;
use wiremock::matchers::path;

#[test]
fn derives_revoke_url_from_refresh_token_override() {
    assert_eq!(
        derive_revoke_token_endpoint("http://127.0.0.1:1234/oauth/token?unified=true"),
        Some("http://127.0.0.1:1234/oauth/revoke".to_string())
    );
}

#[tokio::test]
async fn revoke_request_times_out() {
    skip_if_no_network!();

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/revoke"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(60)))
        .mount(&server)
        .await;

    let endpoint = format!("{}/oauth/revoke", server.uri());
    let client = HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault)
        .build_client(&endpoint, ClientRouteClass::Auth)
        .expect("test HTTP client should build");
    let error = revoke_oauth_token(
        &client,
        endpoint.as_str(),
        "refresh-token",
        RevokeTokenKind::Refresh,
        Duration::from_millis(20),
    )
    .await
    .expect_err("stalled revoke request should time out");

    let reqwest_error = error
        .get_ref()
        .and_then(|error| error.downcast_ref::<codex_http_client::HttpError>())
        .expect("timeout error should preserve HTTP client error");
    assert!(reqwest_error.is_timeout());
}
