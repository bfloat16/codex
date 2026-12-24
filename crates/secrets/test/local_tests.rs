use super::*;
use codex_keyring_store::tests::MockKeyringStore;
use keyring::Error as KeyringError;
use pretty_assertions::assert_eq;

static MCP_OAUTH_CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn load_file_rejects_newer_schema_versions() -> Result<()> {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let keyring = Arc::new(MockKeyringStore::default());
    let backend = LocalSecretsBackend::new(codex_home.path().to_path_buf(), keyring);

    let file = SecretsFile {
        version: SECRETS_VERSION + 1,
        secrets: BTreeMap::new(),
    };
    backend.save_file(&file)?;

    let error = backend
        .load_file()
        .expect_err("must reject newer schema version");
    assert!(
        error.to_string().contains("newer than supported version"),
        "unexpected error: {error:#}"
    );
    Ok(())
}

#[test]
fn set_fails_when_keyring_is_unavailable() -> Result<()> {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let keyring = Arc::new(MockKeyringStore::default());
    let account = compute_keyring_account(codex_home.path());
    keyring.set_error(
        &account,
        KeyringError::Invalid("error".into(), "load".into()),
    );

    let backend = LocalSecretsBackend::new(codex_home.path().to_path_buf(), keyring);
    let scope = SecretScope::Global;
    let name = SecretName::new("TEST_SECRET")?;
    let error = backend
        .set(&scope, &name, "secret-value")
        .expect_err("must fail when keyring load fails");
    assert!(
        error
            .to_string()
            .contains("failed to load secrets key from keyring"),
        "unexpected error: {error:#}"
    );
    Ok(())
}

#[test]
fn save_file_does_not_leave_temp_files() -> Result<()> {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let keyring = Arc::new(MockKeyringStore::default());
    let backend = LocalSecretsBackend::new(codex_home.path().to_path_buf(), keyring);

    let scope = SecretScope::Global;
    let name = SecretName::new("TEST_SECRET")?;
    backend.set(&scope, &name, "one")?;
    backend.set(&scope, &name, "two")?;

    let secrets_dir = backend.secrets_dir();
    let entries = fs::read_dir(&secrets_dir)
        .with_context(|| format!("failed to read {}", secrets_dir.display()))?
        .collect::<std::io::Result<Vec<_>>>()
        .with_context(|| format!("failed to enumerate {}", secrets_dir.display()))?;

    let filenames: Vec<String> = entries
        .into_iter()
        .filter_map(|entry| entry.file_name().to_str().map(ToString::to_string))
        .collect();
    assert_eq!(filenames, vec![LOCAL_SECRETS_FILENAME.to_string()]);
    assert_eq!(backend.get(&scope, &name)?, Some("two".to_string()));
    assert!(
        MCP_OAUTH_CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_none_or(|cached| cached.path != backend.secrets_path())
    );
    Ok(())
}

#[test]
fn local_namespaces_write_separate_files() -> Result<()> {
    let _cache_lock = MCP_OAUTH_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let codex_home = tempfile::tempdir().expect("tempdir");
    let keyring = Arc::new(MockKeyringStore::default());
    let codex_auth_backend = LocalSecretsBackend::new_with_namespace(
        codex_home.path().to_path_buf(),
        keyring.clone(),
        LocalSecretsNamespace::CodexAuth,
    );
    let mcp_backend = LocalSecretsBackend::new_with_namespace(
        codex_home.path().to_path_buf(),
        keyring,
        LocalSecretsNamespace::McpOAuth,
    );
    let scope = SecretScope::Global;
    let name = SecretName::new("TEST_SECRET")?;

    codex_auth_backend.set(&scope, &name, "codex-auth-value")?;
    mcp_backend.set(&scope, &name, "mcp-value")?;

    assert_eq!(
        codex_auth_backend.get(&scope, &name)?,
        Some("codex-auth-value".to_string())
    );
    assert!(
        MCP_OAUTH_CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_none_or(|cached| cached.path != codex_auth_backend.secrets_path())
    );
    assert_eq!(
        mcp_backend.get(&scope, &name)?,
        Some("mcp-value".to_string())
    );
    assert!(
        codex_home
            .path()
            .join("secrets")
            .join("codex_auth.age")
            .exists()
    );
    assert!(
        codex_home
            .path()
            .join("secrets")
            .join("mcp_oauth.age")
            .exists()
    );
    assert!(!codex_home.path().join("secrets").join("local.age").exists());
    Ok(())
}

#[test]
fn mcp_oauth_cache_reuses_plaintext_and_invalidates_when_ciphertext_changes() -> Result<()> {
    let _cache_lock = MCP_OAUTH_CACHE_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let codex_home = tempfile::tempdir().expect("tempdir");
    let keyring = Arc::new(MockKeyringStore::default());
    let first = LocalSecretsBackend::new_with_namespace(
        codex_home.path().to_path_buf(),
        keyring.clone(),
        LocalSecretsNamespace::McpOAuth,
    );
    let second = LocalSecretsBackend::new_with_namespace(
        codex_home.path().to_path_buf(),
        keyring,
        LocalSecretsNamespace::McpOAuth,
    );
    let scope = SecretScope::Global;
    let name = SecretName::new("TEST_SECRET")?;
    let cached_file = || {
        Arc::clone(
            &MCP_OAUTH_CACHE
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .expect("MCP OAuth credentials should be cached")
                .file,
        )
    };

    first.set(&scope, &name, "one")?;
    let (first_cached, second_cached) = std::thread::scope(|threads| {
        let first_reader = threads.spawn(|| {
            assert_eq!(first.get(&scope, &name)?, Some("one".to_string()));
            Ok::<_, anyhow::Error>(cached_file())
        });
        let second_reader = threads.spawn(|| {
            assert_eq!(second.get(&scope, &name)?, Some("one".to_string()));
            Ok::<_, anyhow::Error>(cached_file())
        });
        Ok::<_, anyhow::Error>((
            first_reader.join().expect("first credential reader")?,
            second_reader.join().expect("second credential reader")?,
        ))
    })?;
    assert!(Arc::ptr_eq(&first_cached, &second_cached));

    assert_eq!(second.get(&scope, &name)?, Some("one".to_string()));
    assert!(Arc::ptr_eq(&first_cached, &cached_file()));

    first.set(&scope, &name, "two")?;
    assert!(
        MCP_OAUTH_CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_none_or(|cached| cached.path != first.secrets_path())
    );
    assert_eq!(second.get(&scope, &name)?, Some("two".to_string()));
    assert!(!Arc::ptr_eq(&first_cached, &cached_file()));

    assert!(first.delete(&scope, &name)?);
    assert!(
        MCP_OAUTH_CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_none_or(|cached| cached.path != first.secrets_path())
    );
    assert_eq!(second.get(&scope, &name)?, None);

    Ok(())
}
