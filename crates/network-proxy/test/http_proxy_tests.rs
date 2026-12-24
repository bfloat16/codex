use super::*;

use crate::config::NetworkMode;
use crate::config::NetworkProxyConfig;
use crate::runtime::network_proxy_state_for_policy;
use pretty_assertions::assert_eq;
use rama_http::Method;
use rama_http::Request;
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::net::TcpListener as StdTcpListener;
use std::sync::Arc;
use std::sync::Mutex;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener as TokioTcpListener;
use tokio::time::Duration;
use tokio::time::timeout;

#[tokio::test]
async fn http_connect_accept_blocks_in_limited_mode() {
    let policy = {
        let mut policy = NetworkProxyConfig::default();
        policy.set_allowed_domains(vec!["example.com".to_string()]);
        policy
    };
    let state = Arc::new(network_proxy_state_for_policy(policy));
    state.set_network_mode(NetworkMode::Limited).await.unwrap();

    let mut req = Request::builder()
        .method(Method::CONNECT)
        .uri("https://example.com:443")
        .header("host", "example.com:443")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(state);

    let response = http_connect_accept(
        /*policy_decider*/ None, /*environment_id*/ None, req,
    )
    .await
    .unwrap_err();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.headers().get("x-proxy-error").unwrap(),
        "blocked-by-mitm-required"
    );
}

#[tokio::test]
async fn http_connect_accept_allows_allowlisted_host_in_full_mode() {
    let policy = {
        let mut policy = NetworkProxyConfig {
            allow_local_binding: true,
            ..NetworkProxyConfig::default()
        };
        policy.set_allowed_domains(vec!["example.com".to_string()]);
        policy
    };
    let state = Arc::new(network_proxy_state_for_policy(policy));

    let mut req = Request::builder()
        .method(Method::CONNECT)
        .uri("https://example.com:443")
        .header("host", "example.com:443")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(state);

    let (response, _request) = http_connect_accept(
        /*policy_decider*/ None, /*environment_id*/ None, req,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[tokio::test]
async fn http_connect_accept_passes_environment_id_to_decider() {
    let state = Arc::new(network_proxy_state_for_policy(NetworkProxyConfig::default()));
    let seen_environment_id = Arc::new(Mutex::new(None));
    let decider: Arc<dyn NetworkPolicyDecider> = Arc::new({
        let seen_environment_id = seen_environment_id.clone();
        move |request: NetworkPolicyRequest| {
            *seen_environment_id
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = request.environment_id;
            async { NetworkDecision::Allow }
        }
    });

    let mut req = Request::builder()
        .method(Method::CONNECT)
        .uri("https://example.com:443")
        .header("host", "example.com:443")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(state);

    let (response, _request) = http_connect_accept(Some(decider), Some("remote".to_string()), req)
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        seen_environment_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_deref(),
        Some("remote")
    );
}

#[tokio::test]
async fn http_connect_accept_defers_brokered_host_mitm_until_protocol_detection() {
    let mut policy = NetworkProxyConfig {
        credential_broker: true,
        mitm: true,
        ..NetworkProxyConfig::default()
    };
    policy.set_allowed_domains(vec!["github.com".to_string()]);
    let state = Arc::new(network_proxy_state_for_policy(policy));
    let mut env = HashMap::from([("GH_TOKEN".to_string(), "ghp-real".to_string())]);
    state.virtualize_child_credentials(&mut env);

    let mut req = Request::builder()
        .method(Method::CONNECT)
        .uri("https://github.com:22")
        .header("host", "github.com:22")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(state);

    let (response, request) = http_connect_accept(
        /*policy_decider*/ None, /*environment_id*/ None, req,
    )
    .await
    .expect("brokered credentials should defer MITM until protocol detection");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        request.extensions().get::<ConnectMitmMode>().copied(),
        Some(ConnectMitmMode::DetectTls)
    );
}

#[tokio::test]
async fn plaintext_credential_injection_requires_explicit_opt_in() {
    let real_token = "ghp-real";
    let mut disabled_network = NetworkProxyConfig {
        credential_broker: true,
        mitm: true,
        ..NetworkProxyConfig::default()
    };
    disabled_network.set_allowed_domains(vec!["api.github.com".to_string()]);
    let disabled_state = Arc::new(network_proxy_state_for_policy(disabled_network));
    let mut disabled_env = HashMap::from([("GH_TOKEN".to_string(), real_token.to_string())]);
    disabled_state.virtualize_child_credentials(&mut disabled_env);
    let dummy_token = disabled_env.get("GH_TOKEN").expect("dummy GitHub token");
    let mut disabled_headers = HeaderMap::from_iter([(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {dummy_token}"))
            .expect("valid authorization header"),
    )]);

    inject_plaintext_credentials_if_enabled(
        disabled_state.as_ref(),
        "api.github.com",
        &mut disabled_headers,
    )
    .await
    .expect("disabled plaintext injection check should succeed");
    assert_eq!(
        disabled_headers.get(header::AUTHORIZATION),
        Some(&HeaderValue::from_str(&format!("Bearer {dummy_token}")).unwrap())
    );

    let mut enabled_network = NetworkProxyConfig {
        credential_broker: true,
        dangerously_allow_plaintext_credential_injection: true,
        mitm: true,
        ..NetworkProxyConfig::default()
    };
    enabled_network.set_allowed_domains(vec!["api.github.com".to_string()]);
    let enabled_state = Arc::new(network_proxy_state_for_policy(enabled_network));
    let mut enabled_env = HashMap::from([("GH_TOKEN".to_string(), real_token.to_string())]);
    enabled_state.virtualize_child_credentials(&mut enabled_env);
    let enabled_dummy = enabled_env.get("GH_TOKEN").expect("dummy GitHub token");
    let mut enabled_headers = HeaderMap::from_iter([(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {enabled_dummy}"))
            .expect("valid authorization header"),
    )]);

    inject_plaintext_credentials_if_enabled(
        enabled_state.as_ref(),
        "api.github.com",
        &mut enabled_headers,
    )
    .await
    .expect("enabled plaintext injection check should succeed");
    assert_eq!(
        enabled_headers.get(header::AUTHORIZATION),
        Some(&HeaderValue::from_str(&format!("Bearer {real_token}")).unwrap())
    );
}

#[tokio::test]
async fn http_connect_accept_blocks_hooked_host_in_full_mode_without_mitm_state() {
    let mut policy = NetworkProxyConfig {
        mitm: true,
        mitm_hooks: vec![crate::mitm_hook::MitmHookConfig {
            host: "api.github.com".to_string(),
            matcher: crate::mitm_hook::MitmHookMatchConfig {
                methods: vec!["POST".to_string()],
                path_prefixes: vec!["/repos/openai/".to_string()],
                ..crate::mitm_hook::MitmHookMatchConfig::default()
            },
            actions: crate::mitm_hook::MitmHookActionsConfig::default(),
        }],
        ..Default::default()
    };
    policy.set_allowed_domains(vec!["api.github.com".to_string()]);
    let state = Arc::new(network_proxy_state_for_policy(policy));

    let mut req = Request::builder()
        .method(Method::CONNECT)
        .uri("https://api.github.com:8443")
        .header("host", "api.github.com:8443")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(state);

    let response = http_connect_accept(
        /*policy_decider*/ None, /*environment_id*/ None, req,
    )
    .await
    .unwrap_err();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.headers().get("x-proxy-error").unwrap(),
        "blocked-by-mitm-required"
    );
}

#[tokio::test]
async fn brokered_connect_forwards_server_first_opaque_protocol_without_mitm() {
    let server_banner = b"SSH-2.0-server\r\n";
    let target_listener = TokioTcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("target listener should bind");
    let target_addr = target_listener
        .local_addr()
        .expect("target listener should expose local addr");
    let target_task = tokio::spawn(async move {
        let (mut stream, _) = target_listener
            .accept()
            .await
            .expect("target listener should accept");
        stream
            .write_all(server_banner)
            .await
            .expect("target should write opaque server bytes");
    });

    let state = Arc::new(network_proxy_state_for_policy({
        let mut network = NetworkProxyConfig {
            credential_broker: true,
            mitm: true,
            ..NetworkProxyConfig::default()
        };
        network.set_allowed_domains(vec!["127.0.0.1".to_string()]);
        network.allow_local_binding = true;
        network
    }));
    let mut env = HashMap::from([
        ("GH_HOST".to_string(), "127.0.0.1".to_string()),
        (
            "GH_ENTERPRISE_TOKEN".to_string(),
            "ghp-enterprise-real".to_string(),
        ),
    ]);
    state.virtualize_child_credentials(&mut env);
    let listener =
        StdTcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("proxy listener should bind");
    let proxy_addr = listener
        .local_addr()
        .expect("proxy listener should expose local addr");
    let proxy_task = tokio::spawn(run_http_proxy_with_std_listener(
        state, listener, /*policy_decider*/ None, /*environment_id*/ None,
    ));

    let mut stream = tokio::net::TcpStream::connect(proxy_addr)
        .await
        .expect("client should connect to proxy");
    let request = format!(
        "CONNECT 127.0.0.1:{port} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n",
        port = target_addr.port()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("client should write CONNECT request");

    let mut buf = [0_u8; 256];
    let bytes_read = timeout(Duration::from_secs(2), stream.read(&mut buf))
        .await
        .expect("proxy should respond before timeout")
        .expect("client should read proxy response");
    let response = String::from_utf8_lossy(&buf[..bytes_read]);
    assert!(
        response.starts_with("HTTP/1.1 200 OK\r\n"),
        "unexpected proxy response: {response:?}"
    );

    let mut buf = vec![0_u8; server_banner.len()];
    timeout(Duration::from_secs(2), stream.read_exact(&mut buf))
        .await
        .expect("opaque server bytes should arrive before timeout")
        .expect("client should read opaque server bytes");
    assert_eq!(buf, server_banner);

    drop(stream);
    proxy_task.abort();
    let _ = proxy_task.await;
    target_task.await.expect("target task should finish");
}

#[tokio::test]
async fn http_proxy_blocks_absolute_form_https_for_hooked_host() {
    let target_listener = TokioTcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("target listener should bind");
    let target_addr = target_listener
        .local_addr()
        .expect("target listener should expose local addr");
    let target_task = tokio::spawn(async move {
        timeout(Duration::from_secs(1), target_listener.accept())
            .await
            .is_ok()
    });

    let state = Arc::new(network_proxy_state_for_policy({
        let mut network = NetworkProxyConfig {
            allow_local_binding: true,
            mitm: true,
            mitm_hooks: vec![crate::mitm_hook::MitmHookConfig {
                host: "127.0.0.1".to_string(),
                matcher: crate::mitm_hook::MitmHookMatchConfig {
                    methods: vec!["GET".to_string()],
                    path_prefixes: vec!["/repos/openai/ALLOWED".to_string()],
                    ..crate::mitm_hook::MitmHookMatchConfig::default()
                },
                actions: crate::mitm_hook::MitmHookActionsConfig::default(),
            }],
            ..NetworkProxyConfig::default()
        };
        network.set_allowed_domains(vec!["127.0.0.1".to_string()]);
        network
    }));
    let listener =
        StdTcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("proxy listener should bind");
    let proxy_addr = listener
        .local_addr()
        .expect("proxy listener should expose local addr");
    let proxy_task = tokio::spawn(run_http_proxy_with_std_listener(
        state.clone(),
        listener,
        /*policy_decider*/ None,
        /*environment_id*/ None,
    ));

    let mut stream = tokio::net::TcpStream::connect(proxy_addr)
        .await
        .expect("client should connect to proxy");
    let request = format!(
        "GET https://127.0.0.1:{port}/repos/openai/UNAUTHORIZED HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n",
        port = target_addr.port()
    );
    stream
        .write_all(request.as_bytes())
        .await
        .expect("client should write absolute-form HTTPS request");

    let mut buf = [0_u8; 512];
    let bytes_read = timeout(Duration::from_secs(2), stream.read(&mut buf))
        .await
        .expect("proxy should respond before timeout")
        .expect("client should read proxy response");
    let response = String::from_utf8_lossy(&buf[..bytes_read]);
    assert!(
        response.starts_with("HTTP/1.1 403 Forbidden\r\n"),
        "unexpected proxy response: {response:?}"
    );
    assert!(response.contains("x-proxy-error: blocked-by-mitm-required\r\n"));
    assert!(
        !target_task.await.expect("target task should finish"),
        "blocked request must not reach upstream"
    );

    let blocked = state.drain_blocked().await.unwrap();
    assert_eq!(blocked.len(), 1);
    assert_eq!(blocked[0].reason, REASON_MITM_REQUIRED);

    drop(stream);
    proxy_task.abort();
    let _ = proxy_task.await;
}

#[tokio::test(flavor = "current_thread")]
async fn http_plain_proxy_blocks_unix_socket_when_method_not_allowed() {
    let state = Arc::new(network_proxy_state_for_policy(NetworkProxyConfig::default()));
    state
        .set_network_mode(NetworkMode::Limited)
        .await
        .expect("network mode should update");

    let mut req = Request::builder()
        .method(Method::POST)
        .uri("http://example.com")
        .header("x-unix-socket", "/tmp/test.sock")
        .body(Body::empty())
        .expect("request should build");
    req.extensions_mut().insert(state);

    let response = http_plain_proxy(
        /*policy_decider*/ None, /*environment_id*/ None, req,
    )
    .await
    .unwrap();

    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.headers().get("x-proxy-error").unwrap(),
        "blocked-by-method-policy"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn http_plain_proxy_rejects_unix_socket_when_not_allowlisted() {
    let state = Arc::new(network_proxy_state_for_policy(NetworkProxyConfig::default()));

    let mut req = Request::builder()
        .method(Method::GET)
        .uri("http://example.com")
        .header("x-unix-socket", "/tmp/test.sock")
        .body(Body::empty())
        .expect("request should build");
    req.extensions_mut().insert(state);

    let response = http_plain_proxy(
        /*policy_decider*/ None, /*environment_id*/ None, req,
    )
    .await
    .unwrap();

    if cfg!(target_os = "macos") {
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            response.headers().get("x-proxy-error").unwrap(),
            "blocked-by-allowlist"
        );
    } else {
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
    }
}

#[cfg(target_os = "macos")]
#[tokio::test(flavor = "current_thread")]
async fn http_plain_proxy_attempts_allowed_unix_socket_proxy() {
    let state = Arc::new(network_proxy_state_for_policy({
        let mut network = NetworkProxyConfig::default();
        network.set_allow_unix_sockets(vec!["/tmp/test.sock".to_string()]);
        network
    }));

    let mut req = Request::builder()
        .method(Method::GET)
        .uri("http://example.com")
        .header("x-unix-socket", "/tmp/test.sock")
        .body(Body::empty())
        .expect("request should build");
    req.extensions_mut().insert(state);

    let response = http_plain_proxy(
        /*policy_decider*/ None, /*environment_id*/ None, req,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn http_connect_accept_denies_denylisted_host() {
    let policy = {
        let mut policy = NetworkProxyConfig::default();
        policy.set_allowed_domains(vec!["**.openai.com".to_string()]);
        policy.set_denied_domains(vec!["api.openai.com".to_string()]);
        policy
    };
    let state = Arc::new(network_proxy_state_for_policy(policy));

    let mut req = Request::builder()
        .method(Method::CONNECT)
        .uri("https://api.openai.com:443")
        .header("host", "api.openai.com:443")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(state);

    let response = http_connect_accept(
        /*policy_decider*/ None, /*environment_id*/ None, req,
    )
    .await
    .unwrap_err();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(
        response.headers().get("x-proxy-error").unwrap(),
        "blocked-by-denylist"
    );
}

#[tokio::test]
async fn http_plain_proxy_rejects_absolute_uri_host_header_mismatch() {
    let state = Arc::new(network_proxy_state_for_policy(NetworkProxyConfig::default()));
    let mut req = Request::builder()
        .method(Method::GET)
        .uri("http://raw.githubusercontent.com/openai/codex/main/README.md")
        .header(header::HOST, "api.github.com")
        .body(Body::empty())
        .unwrap();
    req.extensions_mut().insert(state);

    let response = http_plain_proxy(
        /*policy_decider*/ None, /*environment_id*/ None, req,
    )
    .await;
    assert_eq!(response.unwrap().status(), StatusCode::BAD_REQUEST);
}

#[test]
fn validate_absolute_form_host_header_allows_matching_default_port() {
    let req = Request::builder()
        .method(Method::GET)
        .uri("http://example.com/")
        .header("host", "example.com")
        .body(Body::empty())
        .unwrap();

    assert_eq!(
        validate_absolute_form_host_header(&req, &RequestContext::try_from(&req).unwrap(),),
        Ok(())
    );
}

#[test]
fn validate_absolute_form_host_header_rejects_mismatched_host() {
    let req = Request::builder()
        .method(Method::GET)
        .uri("http://raw.githubusercontent.com/")
        .header("host", "api.github.com")
        .body(Body::empty())
        .unwrap();

    assert_eq!(
        validate_absolute_form_host_header(&req, &RequestContext::try_from(&req).unwrap(),),
        Err("Host header does not match request target")
    );
}

#[test]
fn validate_absolute_form_host_header_rejects_missing_non_default_port() {
    let req = Request::builder()
        .method(Method::GET)
        .uri("http://example.com:8080/")
        .header("host", "example.com")
        .body(Body::empty())
        .unwrap();

    assert_eq!(
        validate_absolute_form_host_header(&req, &RequestContext::try_from(&req).unwrap(),),
        Err("Host header does not match request target")
    );
}

#[test]
fn remove_hop_by_hop_request_headers_keeps_forwarding_headers() {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONNECTION,
        HeaderValue::from_static("x-hop, keep-alive"),
    );
    headers.insert("x-hop", HeaderValue::from_static("1"));
    headers.insert(
        header::PROXY_AUTHORIZATION,
        HeaderValue::from_static("Basic abc"),
    );
    headers.insert(
        &header::X_FORWARDED_FOR,
        HeaderValue::from_static("127.0.0.1"),
    );
    headers.insert(header::HOST, HeaderValue::from_static("example.com"));

    remove_hop_by_hop_request_headers(&mut headers);

    assert_eq!(headers.get(header::CONNECTION), None);
    assert_eq!(headers.get("x-hop"), None);
    assert_eq!(headers.get(header::PROXY_AUTHORIZATION), None);
    assert_eq!(
        headers.get(&header::X_FORWARDED_FOR),
        Some(&HeaderValue::from_static("127.0.0.1"))
    );
    assert_eq!(
        headers.get(header::HOST),
        Some(&HeaderValue::from_static("example.com"))
    );
}
