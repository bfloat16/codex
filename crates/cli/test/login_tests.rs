use codex_config::types::AuthCredentialsStoreMode;
use codex_login::AuthKeyringBackendKind;
use codex_login::load_auth_dot_json;
use codex_login::login_with_api_key;
use pretty_assertions::assert_eq;
use tempfile::tempdir;

use super::clear_existing_auth_before_login;
use super::safe_format_key;

#[tokio::test]
async fn clears_existing_auth_before_login() {
    let codex_home = tempdir().expect("create temporary Codex home");
    login_with_api_key(
        codex_home.path(),
        "sk-existing",
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::default(),
    )
    .expect("save existing auth");

    clear_existing_auth_before_login(
        codex_home.path(),
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::default(),
        &codex_login::test_support::transport_default_auth_route_config(),
    )
    .await;

    let auth = load_auth_dot_json(
        codex_home.path(),
        AuthCredentialsStoreMode::File,
        AuthKeyringBackendKind::default(),
    )
    .expect("load auth after cleanup");
    assert_eq!(auth, None);
}

#[test]
fn formats_long_key() {
    let key = "sk-proj-1234567890ABCDE";
    assert_eq!(safe_format_key(key), "sk-proj-***ABCDE");
}

#[test]
fn short_key_returns_stars() {
    let key = "sk-proj-12345";
    assert_eq!(safe_format_key(key), "***");
}
