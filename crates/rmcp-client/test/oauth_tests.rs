use super::*;
use anyhow::Result;
use codex_keyring_store::tests::MockKeyringStore;
use codex_secrets::compute_keyring_account;
use keyring::Error as KeyringError;
use pretty_assertions::assert_eq;
use std::sync::Arc;
#[path = "oauth/tests/credential_store_tests.rs"]
mod credential_store_tests;
#[path = "oauth/tests/persistor_tests.rs"]
mod persistor_tests;

use super::test_support::TempCodexHome;

#[test]
fn stored_oauth_credentials_ignore_derived_expiration_and_track_token_changes() -> Result<()> {
    let _env = TempCodexHome::new();
    let mut tokens = sample_tokens();
    let credentials = super::normalized_oauth_credentials(Some(&tokens));
    tokens
        .token_response
        .0
        .set_expires_in(Some(&Duration::from_secs(1)));
    assert_eq!(
        credentials,
        super::normalized_oauth_credentials(Some(&tokens))
    );
    super::save_oauth_tokens_to_file(&tokens)?;
    assert_eq!(
        credentials,
        super::stored_oauth_credentials(
            &tokens.server_name,
            &tokens.url,
            OAuthCredentialsStoreMode::File,
            AuthKeyringBackendKind::Direct,
        )?
    );

    tokens
        .token_response
        .0
        .set_access_token(AccessToken::new("new-access-token".to_string()));
    super::save_oauth_tokens_to_file(&tokens)?;
    assert_ne!(
        credentials,
        super::stored_oauth_credentials(
            &tokens.server_name,
            &tokens.url,
            OAuthCredentialsStoreMode::File,
            AuthKeyringBackendKind::Direct,
        )?
    );
    Ok(())
}

#[test]
fn resolve_oauth_tokens_from_store_policy_uses_keyring_when_available() -> Result<()> {
    let _env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let expected = tokens.clone();
    let serialized = serde_json::to_string(&tokens)?;
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;
    store.save(KEYRING_SERVICE, &key, &serialized)?;

    let resolved = super::resolve_oauth_tokens_from_store_policy(
        &store,
        &tokens.server_name,
        &tokens.url,
        OAuthCredentialsStoreMode::Auto,
        AuthKeyringBackendKind::Direct,
    )?
    .expect("tokens should load from keyring");
    assert_eq!(
        resolved.store,
        ResolvedOAuthCredentialStore::Keyring(AuthKeyringBackendKind::Direct)
    );
    assert_tokens_match_without_expiry(&resolved.tokens, &expected);
    Ok(())
}

#[test]
fn load_oauth_tokens_falls_back_when_missing_in_keyring() -> Result<()> {
    let _env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let expected = tokens.clone();

    super::save_oauth_tokens_to_file(&tokens)?;

    let resolved = super::resolve_oauth_tokens_from_store_policy(
        &store,
        &tokens.server_name,
        &tokens.url,
        OAuthCredentialsStoreMode::Auto,
        AuthKeyringBackendKind::Direct,
    )?
    .expect("tokens should load from fallback");
    assert_eq!(resolved.store, ResolvedOAuthCredentialStore::File);
    assert_tokens_match_without_expiry(&resolved.tokens, &expected);
    Ok(())
}

#[test]
fn load_oauth_tokens_falls_back_when_keyring_errors() -> Result<()> {
    let _env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let expected = tokens.clone();
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;
    store.set_error(&key, KeyringError::Invalid("error".into(), "load".into()));

    super::save_oauth_tokens_to_file(&tokens)?;

    let resolved = super::resolve_oauth_tokens_from_store_policy(
        &store,
        &tokens.server_name,
        &tokens.url,
        OAuthCredentialsStoreMode::Auto,
        AuthKeyringBackendKind::Direct,
    )?
    .expect("tokens should load from fallback");
    assert_eq!(resolved.store, ResolvedOAuthCredentialStore::File);
    assert_tokens_match_without_expiry(&resolved.tokens, &expected);
    Ok(())
}

#[test]
fn exact_store_operations_do_not_adopt_or_mutate_the_other_store() -> Result<()> {
    let _env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let file_tokens = sample_tokens();
    let mut keyring_tokens = file_tokens.clone();
    keyring_tokens
        .token_response
        .0
        .set_access_token(AccessToken::new("keyring-access-token".to_string()));

    super::save_oauth_tokens_to_file(&file_tokens)?;
    let fallback_path = super::fallback_file_path()?;
    let fallback_before = fs::read(&fallback_path)?;
    super::save_oauth_tokens_with_keyring(
        &store,
        AuthKeyringBackendKind::Direct,
        &keyring_tokens.server_name,
        &keyring_tokens,
    )?;

    assert_eq!(fs::read(fallback_path)?, fallback_before);
    let loaded = ResolvedOAuthCredentialStore::Keyring(AuthKeyringBackendKind::Direct)
        .load(&store, &keyring_tokens.server_name, &keyring_tokens.url)?
        .expect("tokens should load from the selected keyring store");
    assert_tokens_match_without_expiry(&loaded, &keyring_tokens);
    Ok(())
}

#[test]
fn save_oauth_tokens_prefers_keyring_when_available() -> Result<()> {
    let _env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;

    super::save_oauth_tokens_to_file(&tokens)?;

    super::save_oauth_tokens_with_keyring_with_fallback_to_file(
        &store,
        AuthKeyringBackendKind::Direct,
        &tokens.server_name,
        &tokens,
    )?;

    let fallback_path = super::fallback_file_path()?;
    assert!(!fallback_path.exists(), "fallback file should be removed");
    let stored = store.saved_value(&key).expect("value saved to keyring");
    assert_eq!(serde_json::from_str::<StoredOAuthTokens>(&stored)?, tokens);
    Ok(())
}

#[test]
fn save_oauth_tokens_writes_fallback_when_keyring_fails() -> Result<()> {
    let _env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;
    store.set_error(&key, KeyringError::Invalid("error".into(), "save".into()));

    super::save_oauth_tokens_with_keyring_with_fallback_to_file(
        &store,
        AuthKeyringBackendKind::Direct,
        &tokens.server_name,
        &tokens,
    )?;

    let fallback_path = super::fallback_file_path()?;
    assert!(fallback_path.exists(), "fallback file should be created");
    let saved = super::read_fallback_file_unlocked()?.expect("fallback file should load");
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;
    let entry = saved.get(&key).expect("entry for key");
    assert_eq!(entry.server_name, tokens.server_name);
    assert_eq!(entry.server_url, tokens.url);
    assert_eq!(entry.client_id, tokens.client_id);
    assert_eq!(
        entry.access_token,
        tokens.token_response.0.access_token().secret().as_str()
    );
    assert!(store.saved_value(&key).is_none());
    Ok(())
}

#[cfg(unix)]
#[test]
fn fallback_file_is_private_at_creation() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    const CHILD: &str = "CODEX_TEST_OAUTH_PERMISSIVE_UMASK";

    if std::env::var_os(CHILD).is_none() {
        // Change umask only in the child running this one test.
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", "umask 000; exec \"$@\"", "sh"])
            .arg(std::env::current_exe()?)
            .args([
                "--exact",
                "oauth::tests::fallback_file_is_private_at_creation",
            ])
            .env(CHILD, "1")
            .status()?;
        anyhow::ensure!(status.success(), "creation-permissions test failed");
        return Ok(());
    }

    let _env = TempCodexHome::new();
    let path = fallback_file_path()?;
    let file = open_fallback_file_for_write(&path)?;
    assert_eq!(file.metadata()?.permissions().mode() & 0o777, 0o600);
    Ok(())
}

#[test]
fn fallback_file_updates_the_existing_file() -> Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let env = TempCodexHome::new();
    save_oauth_tokens_to_file(&sample_tokens())?;
    let path = fallback_file_path()?;
    let original = env.path().join("original-file");
    fs::hard_link(&path, &original)?;
    #[cfg(unix)]
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;

    let mut store = read_fallback_file_unlocked()?.expect("saved credentials");
    store.values_mut().next().unwrap().access_token = "new".to_string();
    write_fallback_file(&store)?;

    let expected = serde_json::to_vec(&store)?;
    assert_eq!(
        [fs::read(original)?, fs::read(&path)?],
        [expected.clone(), expected]
    );
    #[cfg(unix)]
    assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn fallback_file_write_does_not_follow_symlinks() -> Result<()> {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as symlink;

    let env = TempCodexHome::new();
    let path = fallback_file_path()?;
    let target = env.path().join("symlink-target");
    fs::write(&target, "synthetic credentials")?;
    let linked = symlink(&target, &path);
    #[cfg(windows)]
    if linked
        .as_ref()
        .is_err_and(|error| error.raw_os_error() == Some(1314))
    {
        eprintln!("Skipping symlink test: Windows symlink privilege unavailable");
        return Ok(());
    }
    linked?;

    assert!(open_fallback_file_for_write(&path).is_err());

    assert_eq!(fs::read_to_string(target)?, "synthetic credentials");
    assert!(fs::symlink_metadata(path)?.file_type().is_symlink());
    Ok(())
}

#[test]
fn save_oauth_tokens_with_secrets_backend_writes_encrypted_storage() -> Result<()> {
    let env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;
    let serialized = serde_json::to_string(&tokens)?;
    store.save(KEYRING_SERVICE, &key, &serialized)?;
    super::save_oauth_tokens_to_file(&tokens)?;

    super::save_oauth_tokens_with_keyring_with_fallback_to_file(
        &store,
        AuthKeyringBackendKind::Secrets,
        &tokens.server_name,
        &tokens,
    )?;

    let manager = SecretsManager::new_with_keyring_store_and_namespace(
        env.path().to_path_buf(),
        SecretsBackendKind::Local,
        Arc::new(store.clone()),
        LocalSecretsNamespace::McpOAuth,
    );
    let secret_name = super::compute_secret_name(&tokens.server_name, &tokens.url)?;
    let stored = manager
        .get(&SecretScope::Global, &secret_name)?
        .expect("tokens should be saved to encrypted storage");
    assert_eq!(serde_json::from_str::<StoredOAuthTokens>(&stored)?, tokens);
    assert_eq!(store.saved_value(&key), Some(serialized));
    assert!(env.path().join("secrets").join("mcp_oauth.age").exists());
    assert!(!env.path().join("secrets").join("local.age").exists());
    assert!(!super::fallback_file_path()?.exists());
    Ok(())
}

#[test]
fn load_oauth_tokens_with_secrets_backend_reads_encrypted_storage() -> Result<()> {
    let _env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let expected = tokens.clone();

    super::save_oauth_tokens_with_keyring(
        &store,
        AuthKeyringBackendKind::Secrets,
        &tokens.server_name,
        &tokens,
    )?;

    let loaded = super::load_oauth_tokens_from_keyring(
        &store,
        AuthKeyringBackendKind::Secrets,
        &tokens.server_name,
        &tokens.url,
    )?
    .expect("tokens should load from encrypted storage");
    assert_tokens_match_without_expiry(&loaded, &expected);
    Ok(())
}

#[test]
fn load_oauth_tokens_with_secrets_backend_ignores_direct_entry() -> Result<()> {
    let _env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;
    let serialized = serde_json::to_string(&tokens)?;
    store.save(KEYRING_SERVICE, &key, &serialized)?;

    let loaded = super::load_oauth_tokens_from_keyring(
        &store,
        AuthKeyringBackendKind::Secrets,
        &tokens.server_name,
        &tokens.url,
    )?;

    assert!(loaded.is_none());
    Ok(())
}

#[test]
fn save_oauth_tokens_with_secrets_backend_falls_back_to_file_when_keyring_fails() -> Result<()> {
    let env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    store.set_error(
        &compute_keyring_account(env.path()),
        KeyringError::Invalid("error".into(), "save".into()),
    );
    let tokens = sample_tokens();

    super::save_oauth_tokens_with_keyring_with_fallback_to_file(
        &store,
        AuthKeyringBackendKind::Secrets,
        &tokens.server_name,
        &tokens,
    )?;

    let saved = super::read_fallback_file_unlocked()?.expect("fallback file should load");
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;
    assert!(saved.contains_key(&key));
    Ok(())
}

#[test]
fn delete_oauth_tokens_with_secrets_backend_removes_secrets_and_file() -> Result<()> {
    let env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let serialized = serde_json::to_string(&tokens)?;
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;
    store.save(KEYRING_SERVICE, &key, &serialized)?;
    super::save_oauth_tokens_with_keyring(
        &store,
        AuthKeyringBackendKind::Secrets,
        &tokens.server_name,
        &tokens,
    )?;
    store.save(KEYRING_SERVICE, &key, &serialized)?;
    super::save_oauth_tokens_to_file(&tokens)?;

    let removed = super::delete_oauth_tokens_from_keyring_and_file(
        &store,
        OAuthCredentialsStoreMode::Auto,
        AuthKeyringBackendKind::Secrets,
        &tokens.server_name,
        &tokens.url,
    )?;

    let manager = SecretsManager::new_with_keyring_store_and_namespace(
        env.path().to_path_buf(),
        SecretsBackendKind::Local,
        Arc::new(store.clone()),
        LocalSecretsNamespace::McpOAuth,
    );
    let secret_name = super::compute_secret_name(&tokens.server_name, &tokens.url)?;
    assert!(removed);
    assert!(manager.get(&SecretScope::Global, &secret_name)?.is_none());
    assert!(store.saved_value(&key).is_none());
    assert!(!super::fallback_file_path()?.exists());
    Ok(())
}

#[test]
fn delete_oauth_tokens_removes_all_storage() -> Result<()> {
    let _env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let serialized = serde_json::to_string(&tokens)?;
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;
    store.save(KEYRING_SERVICE, &key, &serialized)?;
    super::save_oauth_tokens_to_file(&tokens)?;

    let removed = super::delete_oauth_tokens_from_keyring_and_file(
        &store,
        OAuthCredentialsStoreMode::Auto,
        AuthKeyringBackendKind::Direct,
        &tokens.server_name,
        &tokens.url,
    )?;
    assert!(removed);
    assert!(!store.contains(&key));
    assert!(!super::fallback_file_path()?.exists());
    Ok(())
}

#[test]
fn delete_oauth_tokens_file_mode_removes_keyring_only_entry() -> Result<()> {
    let _env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let serialized = serde_json::to_string(&tokens)?;
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;
    store.save(KEYRING_SERVICE, &key, &serialized)?;
    assert!(store.contains(&key));

    let removed = super::delete_oauth_tokens_from_keyring_and_file(
        &store,
        OAuthCredentialsStoreMode::Auto,
        AuthKeyringBackendKind::Direct,
        &tokens.server_name,
        &tokens.url,
    )?;
    assert!(removed);
    assert!(!store.contains(&key));
    assert!(!super::fallback_file_path()?.exists());
    Ok(())
}

#[test]
fn delete_oauth_tokens_propagates_keyring_errors() -> Result<()> {
    let _env = TempCodexHome::new();
    let store = MockKeyringStore::default();
    let tokens = sample_tokens();
    let key = super::compute_store_key(&tokens.server_name, &tokens.url)?;
    store.set_error(&key, KeyringError::Invalid("error".into(), "delete".into()));
    super::save_oauth_tokens_to_file(&tokens).unwrap();

    let result = super::delete_oauth_tokens_from_keyring_and_file(
        &store,
        OAuthCredentialsStoreMode::Auto,
        AuthKeyringBackendKind::Direct,
        &tokens.server_name,
        &tokens.url,
    );
    assert!(result.is_err());
    assert!(super::fallback_file_path().unwrap().exists());
    Ok(())
}

#[test]
fn refresh_expires_in_from_timestamp_restores_future_durations() {
    let mut tokens = sample_tokens();
    let expires_at = tokens.expires_at.expect("expires_at should be set");

    tokens.token_response.0.set_expires_in(None);
    super::refresh_expires_in_from_timestamp(&mut tokens);

    let actual = tokens
        .token_response
        .0
        .expires_in()
        .expect("expires_in should be restored")
        .as_secs();
    let expected = super::expires_in_from_timestamp(expires_at)
        .expect("expires_at should still be in the future");
    let diff = actual.abs_diff(expected);
    assert!(diff <= 1, "expires_in drift too large: diff={diff}");
}

#[test]
fn refresh_expires_in_from_timestamp_marks_expired_tokens() {
    let mut tokens = sample_tokens();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_secs(0));
    let expired_at = now.as_millis() as u64;
    tokens.expires_at = Some(expired_at.saturating_sub(1000));

    let duration = Duration::from_secs(600);
    tokens.token_response.0.set_expires_in(Some(&duration));

    super::refresh_expires_in_from_timestamp(&mut tokens);

    assert_eq!(tokens.token_response.0.expires_in(), Some(Duration::ZERO));
}

#[test]
fn oauth_tokens_are_usable_when_expiry_is_unknown() {
    let mut tokens = sample_tokens();
    tokens.expires_at = None;
    tokens.token_response.0.set_refresh_token(None);

    assert!(super::oauth_tokens_are_usable(&tokens));
}

#[test]
fn oauth_tokens_are_usable_when_unexpired_without_refresh_token() {
    let mut tokens = sample_tokens();
    tokens.token_response.0.set_refresh_token(None);

    assert!(super::oauth_tokens_are_usable(&tokens));
}

#[test]
fn oauth_tokens_are_usable_when_expired_but_refreshable() {
    let mut tokens = sample_tokens();
    tokens.expires_at = Some(0);

    assert!(super::oauth_tokens_are_usable(&tokens));
}

#[test]
fn oauth_tokens_are_not_usable_when_expired_and_unrefreshable() {
    let mut tokens = sample_tokens();
    tokens.expires_at = Some(0);
    tokens.token_response.0.set_refresh_token(None);

    assert!(!super::oauth_tokens_are_usable(&tokens));
}

#[test]
fn oauth_tokens_are_not_usable_when_near_expiry_and_unrefreshable() {
    let mut tokens = sample_tokens();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_secs(0))
        .as_millis() as u64;
    tokens.expires_at = Some(now.saturating_add(REFRESH_SKEW_MILLIS - 1));
    tokens.token_response.0.set_refresh_token(None);

    assert!(!super::oauth_tokens_are_usable(&tokens));
}

#[test]
fn oauth_tokens_are_not_usable_when_client_id_is_blank() {
    let mut tokens = sample_tokens();
    tokens.client_id = " ".to_string();

    assert!(!super::oauth_tokens_are_usable(&tokens));
}

#[test]
fn oauth_tokens_are_not_usable_when_access_token_is_blank() {
    let mut tokens = sample_tokens();
    tokens
        .token_response
        .0
        .set_access_token(AccessToken::new(" ".to_string()));

    assert!(!super::oauth_tokens_are_usable(&tokens));
}

#[test]
fn oauth_tokens_are_not_usable_when_required_refresh_token_is_blank() {
    let mut tokens = sample_tokens();
    tokens.expires_at = Some(0);
    tokens
        .token_response
        .0
        .set_refresh_token(Some(RefreshToken::new(" ".to_string())));

    assert!(!super::oauth_tokens_are_usable(&tokens));
}

fn assert_tokens_match_without_expiry(actual: &StoredOAuthTokens, expected: &StoredOAuthTokens) {
    assert_eq!(actual.server_name, expected.server_name);
    assert_eq!(actual.url, expected.url);
    assert_eq!(actual.issuer, expected.issuer);
    assert_eq!(actual.client_id, expected.client_id);
    assert_eq!(actual.expires_at, expected.expires_at);
    assert_token_response_match_without_expiry(&actual.token_response, &expected.token_response);
}

fn assert_token_response_match_without_expiry(
    actual: &WrappedOAuthTokenResponse,
    expected: &WrappedOAuthTokenResponse,
) {
    let actual_response = &actual.0;
    let expected_response = &expected.0;

    assert_eq!(
        actual_response.access_token().secret(),
        expected_response.access_token().secret()
    );
    assert_eq!(actual_response.token_type(), expected_response.token_type());
    assert_eq!(
        actual_response.refresh_token().map(RefreshToken::secret),
        expected_response.refresh_token().map(RefreshToken::secret),
    );
    assert_eq!(actual_response.scopes(), expected_response.scopes());
    assert_eq!(
        actual_response.extra_fields().0,
        expected_response.extra_fields().0
    );
    assert_eq!(
        actual_response.expires_in().is_some(),
        expected_response.expires_in().is_some()
    );
}

fn sample_tokens() -> StoredOAuthTokens {
    let mut response = OAuthTokenResponse::new(
        AccessToken::new("access-token".to_string()),
        BasicTokenType::Bearer,
        VendorExtraTokenFields::default(),
    );
    response.set_refresh_token(Some(RefreshToken::new("refresh-token".to_string())));
    response.set_scopes(Some(vec![
        Scope::new("scope-a".to_string()),
        Scope::new("scope-b".to_string()),
    ]));
    let expires_in = Duration::from_secs(3600);
    response.set_expires_in(Some(&expires_in));
    let expires_at = super::compute_expires_at_millis(&response);

    StoredOAuthTokens {
        server_name: "test-server".to_string(),
        url: "https://example.test".to_string(),
        issuer: Some("https://issuer.example.test".to_string()),
        client_id: "client-id".to_string(),
        token_response: WrappedOAuthTokenResponse(response),
        expires_at,
    }
}
