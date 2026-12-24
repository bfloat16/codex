use std::time::Duration;

use chrono::Utc;
use codex_protocol::ThreadId;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_rollout::ARCHIVED_SESSIONS_SUBDIR;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use uuid::Uuid;

use super::*;
use crate::ArchiveThreadParams;
use crate::ListThreadsParams;
use crate::ThreadSortKey;
use crate::ThreadStore;
use crate::local::LocalThreadStore;
use crate::local::test_support::test_config;
use crate::local::test_support::write_session_file;
use crate::local::test_support::write_session_file_with_history_mode;

#[tokio::test]
async fn archive_waits_for_fork_reservation_without_holding_writer_lock() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let uuid = Uuid::from_u128(205);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let active_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-03T12-00-00",
        uuid,
        ThreadHistoryMode::Paginated,
    )
    .expect("session file");
    let reservation = store.live_writer_locks.reserve_lifecycle(thread_id).await;
    let mut archive = Box::pin(store.archive_thread(ArchiveThreadParams { thread_id }));

    tokio::select! {
        biased;
        result = &mut archive => panic!("archive completed while the source was reserved: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
    let writer_guard = tokio::time::timeout(
        Duration::from_secs(1),
        store.live_writer_locks.lock(thread_id),
    )
    .await
    .expect("pending archive should not hold the writer lock");
    drop(writer_guard);
    drop(reservation);

    archive.await.expect("archive reserved thread");
    assert!(!active_path.exists());
}

#[tokio::test]
async fn archive_threads_rejects_owned_descendants_before_archiving_anything() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let owner = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    for (parent_uuid, child_uuid, history_mode) in [
        (
            Uuid::from_u128(203),
            Uuid::from_u128(204),
            ThreadHistoryMode::Legacy,
        ),
        (
            Uuid::from_u128(206),
            Uuid::from_u128(207),
            ThreadHistoryMode::Paginated,
        ),
    ] {
        let parent_thread_id =
            ThreadId::from_string(&parent_uuid.to_string()).expect("valid parent thread id");
        let parent_path = write_session_file_with_history_mode(
            home.path(),
            "2025-01-03T12-00-00",
            parent_uuid,
            history_mode,
        )
        .expect("parent session file");
        let child_thread_id =
            ThreadId::from_string(&child_uuid.to_string()).expect("valid child thread id");
        let child_path = write_session_file_with_history_mode(
            home.path(),
            "2025-01-03T12-00-01",
            child_uuid,
            history_mode,
        )
        .expect("child session file");
        let _owner_guard = owner
            .writer_lock_coordinator
            .acquire(child_thread_id)
            .expect("acquire child writer lock");

        let error = store
            .archive_threads(ArchiveThreadsParams {
                thread_ids: vec![parent_thread_id, child_thread_id],
                writer_lock_thread_ids: Vec::new(),
            })
            .await
            .expect_err("owned descendant should block archive");

        assert!(matches!(error, ThreadStoreError::Conflict { .. }));
        assert!(parent_path.exists());
        assert!(child_path.exists());
    }
}

#[tokio::test]
async fn archive_thread_moves_rollout_to_archived_collection() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let uuid = Uuid::from_u128(201);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let active_path =
        write_session_file(home.path(), "2025-01-03T12-00-00", uuid).expect("session file");

    store
        .archive_thread(ArchiveThreadParams { thread_id })
        .await
        .expect("archive thread");

    assert!(!active_path.exists());
    let archived_path = home
        .path()
        .join(ARCHIVED_SESSIONS_SUBDIR)
        .join(active_path.file_name().expect("file name"));
    assert!(archived_path.exists());

    let archived = store
        .list_threads(ListThreadsParams {
            page_size: 10,
            cursor: None,
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: crate::SortDirection::Desc,
            allowed_sources: Vec::new(),
            model_providers: None,
            cwd_filters: None,
            section: None,
            project_id: None,
            archived: true,
            search_term: None,
            relation_filter: None,
            use_state_db_only: false,
        })
        .await
        .expect("archived listing");
    assert_eq!(archived.items.len(), 1);
    assert_eq!(archived.items[0].thread_id, thread_id);
    assert_eq!(archived.items[0].rollout_path, Some(archived_path));
    assert_eq!(
        archived.items[0].archived_at,
        Some(archived.items[0].updated_at)
    );
}

#[tokio::test]
async fn archive_thread_deduplicates_rollout_paths_and_updates_sqlite_metadata() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let uuid = Uuid::from_u128(202);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let active_path =
        write_session_file(home.path(), "2025-01-03T12-00-00", uuid).expect("session file");
    let alternate_directory = active_path
        .parent()
        .expect("session directory")
        .join("alternate");
    std::fs::create_dir(&alternate_directory).expect("alternate session directory");
    let selected_rollout_path = alternate_directory
        .join("..")
        .join(active_path.file_name().expect("file name"));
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
        selected_rollout_path,
        Utc::now(),
        SessionSource::Cli,
    );
    builder.model_provider = Some(config.default_model_provider_id.clone());
    builder.cwd = home.path().to_path_buf();
    builder.cli_version = Some("test_version".to_string());
    let metadata = builder.build(config.default_model_provider_id.as_str());
    runtime
        .upsert_thread(&metadata)
        .await
        .expect("state db upsert should succeed");

    store
        .archive_thread(ArchiveThreadParams { thread_id })
        .await
        .expect("archive thread");

    let archived_path = home
        .path()
        .join(ARCHIVED_SESSIONS_SUBDIR)
        .join(active_path.file_name().expect("file name"));
    let updated = runtime
        .get_thread(thread_id)
        .await
        .expect("state db read should succeed")
        .expect("thread metadata should exist");
    assert_eq!(updated.rollout_path, archived_path);
    assert!(updated.archived_at.is_some());
    assert_eq!(updated.recency_at, metadata.recency_at);
}
