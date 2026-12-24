use super::*;
use codex_keyring_store::tests::MockKeyringStore;
use pretty_assertions::assert_eq;

#[test]
fn environment_id_fallback_has_cwd_prefix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let env_id = environment_id_from_cwd(dir.path());
    let canonical = dir
        .path()
        .canonicalize()
        .expect("tempdir canonical path should exist")
        .to_string_lossy()
        .into_owned();
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    let digest = hasher.finalize();
    let hex = format!("{digest:x}");
    let short = hex.get(..12).expect("digest has at least 12 chars");
    assert_eq!(env_id, format!("cwd-{short}"));
}

#[test]
fn manager_round_trips_local_backend() -> Result<()> {
    let codex_home = tempfile::tempdir().expect("tempdir");
    let keyring = Arc::new(MockKeyringStore::default());
    let manager = SecretsManager::new_with_keyring_store(
        codex_home.path().to_path_buf(),
        SecretsBackendKind::Local,
        keyring,
    );
    let scope = SecretScope::Global;
    let name = SecretName::new("GITHUB_TOKEN")?;

    manager.set(&scope, &name, "token-1")?;
    assert_eq!(manager.get(&scope, &name)?, Some("token-1".to_string()));

    let listed = manager.list(/*scope_filter*/ None)?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, name);

    assert!(manager.delete(&scope, &name)?);
    assert_eq!(manager.get(&scope, &name)?, None);
    Ok(())
}
