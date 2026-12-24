use super::*;

use base64::Engine;
use chrono::Utc;
use codex_login::AuthDotJson;
use codex_login::save_auth;
use codex_login::token_data::TokenData;
use codex_protocol::auth::AuthMode;
use pretty_assertions::assert_eq;
use serde::Serialize;
use serde_json::json;
use tempfile::TempDir;

fn fake_jwt(email: &str, account_id: &str, plan_type: &str) -> String {
    #[derive(Serialize)]
    struct Header {
        alg: &'static str,
        typ: &'static str,
    }

    let header = Header {
        alg: "none",
        typ: "JWT",
    };
    let payload = json!({
        "email": email,
        "https://api.openai.com/auth": {
            "chatgpt_account_id": account_id,
            "chatgpt_plan_type": plan_type,
        },
    });
    let encode = |bytes: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let header_b64 = encode(&serde_json::to_vec(&header).expect("serialize header"));
    let payload_b64 = encode(&serde_json::to_vec(&payload).expect("serialize payload"));
    let signature_b64 = encode(b"sig");
    format!("{header_b64}.{payload_b64}.{signature_b64}")
}

fn write_chatgpt_auth(codex_home: &Path, plan_type: &str) {
    let id_token = fake_jwt("user@example.com", "workspace-1", plan_type);
    let access_token = fake_jwt("user@example.com", "workspace-1", plan_type);
    let auth = AuthDotJson {
        auth_mode: Some(AuthMode::Chatgpt),
        openai_api_key: None,
        tokens: Some(TokenData {
            id_token: codex_login::token_data::parse_chatgpt_jwt_claims(&id_token)
                .expect("id token should parse"),
            access_token,
            refresh_token: "refresh-token".to_string(),
            account_id: Some("workspace-1".to_string()),
        }),
        last_refresh: Some(Utc::now()),
    };
    save_auth(
        codex_home,
        &auth,
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::default(),
    )
    .expect("chatgpt auth should save");
}

#[test]
fn loads_local_chatgpt_auth_from_managed_auth() {
    let codex_home = TempDir::new().expect("tempdir");
    write_chatgpt_auth(codex_home.path(), "business");

    let auth = load_local_chatgpt_auth(
        codex_home.path(),
        AuthCredentialsStoreMode::File,
        Some(&["workspace-1".to_string()]),
    )
    .expect("chatgpt auth should load");

    assert_eq!(auth.chatgpt_account_id, "workspace-1");
    assert_eq!(auth.chatgpt_plan_type.as_deref(), Some("business"));
    assert!(!auth.access_token.is_empty());
}

#[test]
fn rejects_missing_local_auth() {
    let codex_home = TempDir::new().expect("tempdir");

    let err = load_local_chatgpt_auth(
        codex_home.path(),
        AuthCredentialsStoreMode::File,
        /*forced_chatgpt_workspace_id*/ None,
    )
    .expect_err("missing auth should fail");

    assert_eq!(err, "no local auth available");
}

#[test]
fn rejects_api_key_auth() {
    let codex_home = TempDir::new().expect("tempdir");
    save_auth(
        codex_home.path(),
        &AuthDotJson {
            auth_mode: Some(AuthMode::ApiKey),
            openai_api_key: Some("sk-test".to_string()),
            tokens: None,
            last_refresh: None,
        },
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::default(),
    )
    .expect("api key auth should save");

    let err = load_local_chatgpt_auth(
        codex_home.path(),
        AuthCredentialsStoreMode::File,
        /*forced_chatgpt_workspace_id*/ None,
    )
    .expect_err("api key auth should fail");

    assert_eq!(err, "local auth is not a ChatGPT login");
}

#[test]
fn preserves_usage_based_plan_type_wire_name() {
    let codex_home = TempDir::new().expect("tempdir");
    write_chatgpt_auth(codex_home.path(), "self_serve_business_usage_based");

    let auth = load_local_chatgpt_auth(
        codex_home.path(),
        AuthCredentialsStoreMode::File,
        Some(&["workspace-1".to_string()]),
    )
    .expect("chatgpt auth should load");

    assert_eq!(
        auth.chatgpt_plan_type.as_deref(),
        Some("self_serve_business_usage_based")
    );
}
