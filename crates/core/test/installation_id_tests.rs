use super::INSTALLATION_ID_FILENAME;
use super::resolve_installation_id;
use core_test_support::PathExt;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use uuid::Uuid;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
async fn resolve_installation_id_generates_and_persists_uuid() {
    let codex_home = TempDir::new().expect("create temp dir");
    let codex_home_abs = codex_home.path().abs();
    let persisted_path = codex_home.path().join(INSTALLATION_ID_FILENAME);

    let installation_id = resolve_installation_id(&codex_home_abs)
        .await
        .expect("resolve installation id");

    assert_eq!(
        std::fs::read_to_string(&persisted_path).expect("read persisted installation id"),
        installation_id
    );
    assert!(Uuid::parse_str(&installation_id).is_ok());

    #[cfg(unix)]
    {
        let mode = std::fs::metadata(&persisted_path)
            .expect("read installation id metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o644);
    }
}

#[tokio::test]
async fn resolve_installation_id_reuses_existing_uuid() {
    let codex_home = TempDir::new().expect("create temp dir");
    let codex_home_abs = codex_home.path().abs();
    let existing = Uuid::new_v4().to_string().to_uppercase();
    std::fs::write(
        codex_home.path().join(INSTALLATION_ID_FILENAME),
        existing.clone(),
    )
    .expect("write installation id");

    let resolved = resolve_installation_id(&codex_home_abs)
        .await
        .expect("resolve installation id");

    assert_eq!(
        resolved,
        Uuid::parse_str(existing.as_str())
            .expect("parse existing installation id")
            .to_string()
    );
}

#[tokio::test]
async fn resolve_installation_id_rewrites_invalid_file_contents() {
    let codex_home = TempDir::new().expect("create temp dir");
    let codex_home_abs = codex_home.path().abs();
    std::fs::write(
        codex_home.path().join(INSTALLATION_ID_FILENAME),
        "not-a-uuid",
    )
    .expect("write invalid installation id");

    let resolved = resolve_installation_id(&codex_home_abs)
        .await
        .expect("resolve installation id");

    assert!(Uuid::parse_str(&resolved).is_ok());
    assert_eq!(
        std::fs::read_to_string(codex_home.path().join(INSTALLATION_ID_FILENAME))
            .expect("read rewritten installation id"),
        resolved
    );
}
