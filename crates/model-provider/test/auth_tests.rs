use codex_login::AuthCredentialsStoreMode;
use codex_login::AuthDotJson;
use codex_login::AuthKeyringBackendKind;
use codex_login::save_auth;
use codex_model_provider_info::WireApi;
use codex_protocol::config_types::ModelProviderAuthInfo;
use http::HeaderValue;
use http::header::AUTHORIZATION;
use pretty_assertions::assert_eq;
use std::num::NonZeroU64;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use super::*;

static NEXT_CODEX_HOME_ID: AtomicUsize = AtomicUsize::new(0);

fn test_codex_home() -> PathBuf {
    let id = NEXT_CODEX_HOME_ID.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!(
        "codex-model-provider-auth-{pid}-{id}",
        pid = std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).expect("create temp codex home");
    path
}

fn save_ephemeral_chatgpt_auth(codex_home: &Path, access_token: &str, account_id: &str) {
    let auth_dot_json: AuthDotJson = serde_json::from_value(serde_json::json!({
        "auth_mode": "chatgpt",
        "OPENAI_API_KEY": null,
        "tokens": {
            "id_token": "eyJhbGciOiJub25lIn0.e30.c2ln",
            "access_token": access_token,
            "refresh_token": "test-refresh-token",
            "account_id": account_id,
        },
        "last_refresh": "2099-01-01T00:00:00Z",
    }))
    .expect("deserialize ephemeral chatgpt auth");
    save_auth(
        codex_home,
        &auth_dot_json,
        AuthCredentialsStoreMode::Ephemeral,
        AuthKeyringBackendKind::default(),
    )
    .expect("save ephemeral chatgpt auth");
}

fn custom_provider_with_base_url(base_url: &str) -> ModelProviderInfo {
    ModelProviderInfo {
        name: "custom".into(),
        base_url: Some(base_url.into()),
        wire_api: WireApi::Responses,
        ..ModelProviderInfo::default()
    }
}

#[test]
fn unauthenticated_auth_provider_adds_no_headers() {
    let provider = custom_provider_with_base_url("http://localhost:11434/v1");
    let auth = resolve_provider_auth(/*auth*/ None, &provider).expect("auth should resolve");

    assert!(auth.to_auth_headers().is_empty());
}

#[test]
fn custom_provider_uses_explicit_bearer_instead_of_ambient_auth() {
    let mut provider = custom_provider_with_base_url("http://localhost:11434/v1");
    provider.experimental_bearer_token = Some("provider-token".into());
    let ambient_auth = CodexAuth::from_api_key("ambient-openai-key");

    let headers = resolve_provider_auth(Some(&ambient_auth), &provider)
        .expect("auth should resolve")
        .to_auth_headers();

    assert_eq!(
        headers.get(AUTHORIZATION),
        Some(&HeaderValue::from_static("Bearer provider-token"))
    );
    assert_eq!(headers.len(), 1);
}

#[test]
fn custom_provider_uses_command_resolved_auth() {
    let mut provider = custom_provider_with_base_url("http://localhost:11434/v1");
    provider.auth = Some(ModelProviderAuthInfo {
        command: "print-token".to_string(),
        args: Vec::new(),
        timeout_ms: NonZeroU64::new(5_000).expect("timeout should be non-zero"),
        refresh_interval_ms: 300_000,
        cwd: std::env::current_dir()
            .expect("current directory should be available")
            .try_into()
            .expect("current directory should be absolute"),
    });
    let command_auth = CodexAuth::from_api_key("command-token");

    let headers = resolve_provider_auth(Some(&command_auth), &provider)
        .expect("auth should resolve")
        .to_auth_headers();

    assert_eq!(
        headers.get(AUTHORIZATION),
        Some(&HeaderValue::from_static("Bearer command-token"))
    );
}

#[test]
fn anthropic_style_provider_uses_x_api_key_header() {
    let mut provider = custom_provider_with_base_url("https://api.anthropic.com/v1");
    provider.api_style = codex_model_provider_info::ModelProviderApiStyle::AnthropicStyle;
    provider.experimental_bearer_token = Some("sk-ant-test".into());

    let headers = resolve_provider_auth(/*auth*/ None, &provider)
        .expect("auth should resolve")
        .to_auth_headers();

    assert_eq!(
        headers.get("x-api-key"),
        Some(&HeaderValue::from_static("sk-ant-test"))
    );
    assert_eq!(headers.get(AUTHORIZATION), None);
    assert_eq!(headers.len(), 1);
}

#[tokio::test]
async fn auth_manager_provider_follows_refreshes_but_not_account_switches() {
    let codex_home = test_codex_home();
    save_ephemeral_chatgpt_auth(&codex_home, "header.e30.first", "test-account");
    let auth_manager = Arc::new(
        AuthManager::new(
            codex_home.clone(),
            /*enable_codex_api_key_env*/ false,
            AuthCredentialsStoreMode::Ephemeral,
            /*forced_chatgpt_workspace_id*/ None,
            /*chatgpt_base_url*/ None,
            AuthKeyringBackendKind::default(),
            codex_login::test_support::transport_default_auth_route_config(),
        )
        .await,
    );
    let expected_auth = auth_manager
        .auth_cached()
        .expect("initial auth should be cached");
    let provider = auth_provider_from_auth_manager(Arc::clone(&auth_manager), &expected_auth);

    assert_eq!(
        provider.to_auth_headers().get(AUTHORIZATION),
        Some(&HeaderValue::from_static("Bearer header.e30.first"))
    );

    save_ephemeral_chatgpt_auth(&codex_home, "header.e30.reloaded", "test-account");
    auth_manager.reload().await;

    let resolved_headers = provider
        .resolve_auth_headers()
        .await
        .expect("managed auth headers should resolve");
    assert_eq!(
        resolved_headers.get(AUTHORIZATION),
        Some(&HeaderValue::from_static("Bearer header.e30.reloaded"))
    );

    save_ephemeral_chatgpt_auth(&codex_home, "header.e30.other-account", "other-account");
    auth_manager.reload().await;

    assert!(provider.to_auth_headers().is_empty());
}
