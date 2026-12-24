use chrono::Utc;
use codex_protocol::ThreadId;
use codex_protocol::protocol::SessionSource;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use uuid::Uuid;

use super::*;
use crate::ThreadStore;
use crate::local::LocalThreadStore;
use crate::local::test_support::test_config;
use crate::local::test_support::write_archived_session_file;

#[tokio::test]
async fn unarchive_thread_restores_rollout_and_returns_updated_thread() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let uuid = Uuid::from_u128(203);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let archived_path = write_archived_session_file(home.path(), "2025-01-03T13-00-00", uuid)
        .expect("archived session file");

    let thread = store
        .unarchive_thread(ArchiveThreadParams { thread_id })
        .await
        .expect("unarchive thread");

    assert!(!archived_path.exists());
    let restored_path = home
        .path()
        .join("sessions/2025/01/03")
        .join(archived_path.file_name().expect("file name"));
    assert!(restored_path.exists());
    assert_eq!(thread.thread_id, thread_id);
    assert_eq!(thread.rollout_path, Some(restored_path));
    assert_eq!(thread.archived_at, None);
    assert_eq!(thread.preview, "Archived user message");
    assert_eq!(
        thread.first_user_message.as_deref(),
        Some("Archived user message")
    );
}

#[tokio::test]
async fn unarchive_thread_rejects_a_cross_process_writer() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let owner = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let uuid = Uuid::from_u128(205);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let archived_path = write_archived_session_file(home.path(), "2025-01-03T13-00-00", uuid)
        .expect("archived session file");
    let writer_guard = owner
        .writer_lock_coordinator
        .acquire(thread_id)
        .expect("acquire writer lock");

    let error = store
        .unarchive_thread(ArchiveThreadParams { thread_id })
        .await
        .expect_err("active writer should block unarchive");

    assert!(matches!(error, ThreadStoreError::Conflict { .. }));
    assert!(archived_path.exists());
    drop(writer_guard);
    store
        .unarchive_thread(ArchiveThreadParams { thread_id })
        .await
        .expect("unarchive after writer exits");
}

#[tokio::test]
async fn unarchive_thread_deduplicates_rollout_paths_and_updates_sqlite_metadata() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let uuid = Uuid::from_u128(204);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let archived_path = write_archived_session_file(home.path(), "2025-01-03T13-00-00", uuid)
        .expect("archived session file");
    let alternate_directory = archived_path
        .parent()
        .expect("archived session directory")
        .join("alternate");
    std::fs::create_dir(&alternate_directory).expect("alternate archived session directory");
    let selected_archived_path = alternate_directory
        .join("..")
        .join(archived_path.file_name().expect("file name"));
    let runtime = codex_state::StateRuntime::init(
        codex_state::SqliteConfig::new_for_testing(home.path().abs()),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("state db should initialize");
    let store = LocalThreadStore::new(config.clone(), Some(runtime.clone()));
    runtime
        .mark_backfill_complete(/*last_watermark*/ None)
        .await
        .expect("backfill should be complete");
    let mut builder = codex_state::ThreadMetadataBuilder::new(
        thread_id,
        selected_archived_path,
        Utc::now(),
        SessionSource::Cli,
    );
    builder.model_provider = Some(config.default_model_provider_id.clone());
    builder.cwd = home.path().to_path_buf();
    builder.cli_version = Some("test_version".to_string());
    let mut metadata = builder.build(config.default_model_provider_id.as_str());
    metadata.archived_at = Some(metadata.updated_at);
    metadata.section = Some(codex_state::ThreadSection {
        id: codex_state::PINNED_THREAD_SECTION_ID.to_string(),
        name: codex_state::PINNED_THREAD_SECTION_NAME.to_string(),
        appearance: None,
    });
    runtime
        .upsert_thread(&metadata)
        .await
        .expect("state db upsert should succeed");

    let unarchived = store
        .unarchive_thread(ArchiveThreadParams { thread_id })
        .await
        .expect("unarchive thread");
    assert_eq!(unarchived.section, metadata.section);

    let restored_path = home
        .path()
        .join("sessions/2025/01/03")
        .join(archived_path.file_name().expect("file name"));
    let updated = runtime
        .get_thread(thread_id)
        .await
        .expect("state db read should succeed")
        .expect("thread metadata should exist");
    assert_eq!(updated.rollout_path, restored_path);
    assert_eq!(updated.archived_at, None);
    assert_eq!(updated.recency_at, metadata.recency_at);
    assert_eq!(updated.section, metadata.section);
}
