
use codex_protocol::ThreadId;
use codex_protocol::protocol::HistoryPosition;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_protocol::protocol::ThreadMemoryMode;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use uuid::Uuid;

use super::*;
use crate::ResumeThreadParams;
use crate::ThreadPersistenceMetadata;
use crate::ThreadStore;
use crate::local::LocalThreadStore;
use crate::local::test_support::test_config;
use crate::local::test_support::write_archived_session_file;
use crate::local::test_support::write_session_file;
use crate::local::test_support::write_session_file_with;
use crate::local::test_support::write_session_file_with_history_mode;

#[tokio::test]
async fn delete_thread_removes_active_and_archived_rollouts() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let active_path = write_session_file(home.path(), "2025-01-03T12-00-00", Uuid::from_u128(301))
        .expect("session file");
    let compressed_path = active_path.with_extension("jsonl.zst");
    std::fs::write(&compressed_path, b"compressed sibling").expect("compressed sibling");
    let cases = [
        (Uuid::from_u128(301), active_path),
        (
            Uuid::from_u128(302),
            write_archived_session_file(home.path(), "2025-01-03T12-00-00", Uuid::from_u128(302))
                .expect("archived session file"),
        ),
    ];

    for (uuid, path) in cases {
        let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
        store
            .delete_thread(DeleteThreadParams { thread_id })
            .await
            .expect("delete thread");

        assert!(!path.exists());
    }
    assert!(!compressed_path.exists());
}

#[tokio::test]
async fn delete_thread_rejects_referenced_paginated_history() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let source_uuid = Uuid::from_u128(303);
    let source_thread_id =
        ThreadId::from_string(&source_uuid.to_string()).expect("valid source thread id");
    let source_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-03T12-00-00",
        source_uuid,
        ThreadHistoryMode::Paginated,
    )
    .expect("source session file");
    let child_path = write_session_file_with(
        home.path(),
        home.path().join(ARCHIVED_SESSIONS_SUBDIR),
        "2025-01-03T12-00-01",
        Uuid::from_u128(304),
        "Archived user message",
        Some("test-provider"),
        ThreadHistoryMode::Paginated,
    )
    .expect("child session file");
    set_history_base(
        child_path.as_path(),
        HistoryPosition {
            thread_id: source_thread_id,
            end_ordinal_exclusive: 1,
            end_byte_offset: std::fs::metadata(source_path.as_path())
                .expect("source rollout metadata")
                .len(),
        },
    );

    let err = store
        .delete_thread(DeleteThreadParams {
            thread_id: source_thread_id,
        })
        .await
        .expect_err("referenced source should not be deleted");

    assert_eq!(
        err.to_string(),
        format!(
            "invalid thread-store request: cannot delete thread {source_thread_id}: forked history still references it"
        )
    );
    assert!(source_path.exists());
}

#[tokio::test]
async fn delete_thread_rejects_reference_to_reverted_rollout() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let thread_uuid = Uuid::from_u128(320);
    let thread_id = ThreadId::from_string(&thread_uuid.to_string()).expect("thread id");
    let source_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-03T12-00-00",
        thread_uuid,
        ThreadHistoryMode::Paginated,
    )
    .expect("source session file");
    let replacement_uuid = Uuid::from_u128(321);
    let replacement_rollout_id =
        ThreadId::from_string(&replacement_uuid.to_string()).expect("replacement rollout id");
    let replacement_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-03T12-00-01",
        replacement_uuid,
        ThreadHistoryMode::Paginated,
    )
    .expect("replacement session file");
    set_thread_id(replacement_path.as_path(), thread_id);
    set_history_base(
        replacement_path.as_path(),
        HistoryPosition {
            thread_id,
            end_ordinal_exclusive: 1,
            end_byte_offset: std::fs::metadata(source_path.as_path())
                .expect("source rollout metadata")
                .len(),
        },
    );
    let child_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-03T12-00-02",
        Uuid::from_u128(322),
        ThreadHistoryMode::Paginated,
    )
    .expect("child session file");
    set_history_base(
        child_path.as_path(),
        HistoryPosition {
            thread_id: replacement_rollout_id,
            end_ordinal_exclusive: 1,
            end_byte_offset: std::fs::metadata(replacement_path.as_path())
                .expect("replacement rollout metadata")
                .len(),
        },
    );

    let err = store
        .delete_thread(DeleteThreadParams { thread_id })
        .await
        .expect_err("referenced replacement should not be deleted");

    assert_eq!(
        err.to_string(),
        format!(
            "invalid thread-store request: cannot delete thread {thread_id}: forked history still references it"
        )
    );
    assert!(source_path.exists());
    assert!(replacement_path.exists());
}

#[tokio::test]
async fn delete_thread_ignores_unreadable_reference_metadata() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let source_uuid = Uuid::from_u128(305);
    let source_thread_id =
        ThreadId::from_string(&source_uuid.to_string()).expect("valid source thread id");
    let source_path = write_session_file(home.path(), "2025-01-03T12-00-00", source_uuid)
        .expect("source session file");
    let unreadable_path = source_path.with_file_name(format!(
        "rollout-2025-01-03T12-00-01-{}.jsonl",
        Uuid::from_u128(306)
    ));
    std::fs::write(unreadable_path, "{not json}\n").expect("unreadable rollout metadata");

    store
        .delete_thread(DeleteThreadParams {
            thread_id: source_thread_id,
        })
        .await
        .expect("unreadable metadata should not block delete");

    assert!(!source_path.exists());
}

#[tokio::test]
async fn delete_threads_allows_internal_history_references() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let source_uuid = Uuid::from_u128(307);
    let source_thread_id =
        ThreadId::from_string(&source_uuid.to_string()).expect("valid source thread id");
    let source_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-03T12-00-00",
        source_uuid,
        ThreadHistoryMode::Paginated,
    )
    .expect("source session file");
    let child_uuid = Uuid::from_u128(308);
    let child_thread_id =
        ThreadId::from_string(&child_uuid.to_string()).expect("valid child thread id");
    let child_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-03T12-00-01",
        child_uuid,
        ThreadHistoryMode::Paginated,
    )
    .expect("child session file");
    set_history_base(
        child_path.as_path(),
        HistoryPosition {
            thread_id: source_thread_id,
            end_ordinal_exclusive: 1,
            end_byte_offset: std::fs::metadata(source_path.as_path())
                .expect("source rollout metadata")
                .len(),
        },
    );

    store
        .delete_threads(DeleteThreadsParams {
            thread_ids: vec![child_thread_id, source_thread_id],
        })
        .await
        .expect("internal references should not block batch delete");

    assert!(!source_path.exists());
    assert!(!child_path.exists());
}

#[tokio::test]
async fn delete_threads_rejects_owned_descendants_before_deleting_anything() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let owner = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    for (parent_uuid, child_uuid, history_mode) in [
        (
            Uuid::from_u128(309),
            Uuid::from_u128(310),
            ThreadHistoryMode::Legacy,
        ),
        (
            Uuid::from_u128(312),
            Uuid::from_u128(313),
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
            .delete_threads(DeleteThreadsParams {
                thread_ids: vec![parent_thread_id, child_thread_id],
            })
            .await
            .expect_err("owned descendant should block deletion");

        assert!(matches!(error, ThreadStoreError::Conflict { .. }));
        assert!(parent_path.exists());
        assert!(child_path.exists());
    }
}

#[tokio::test]
async fn delete_threads_rejects_owned_thread_before_rollout_materializes() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let owner = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let thread_id = ThreadId::default();
    let _owner_guard = owner
        .writer_lock_coordinator
        .acquire(thread_id)
        .expect("acquire writer lock before rollout exists");

    let error = store
        .delete_threads(DeleteThreadsParams {
            thread_ids: vec![thread_id],
        })
        .await
        .expect_err("owned thread should block deletion before rollout exists");

    assert!(matches!(error, ThreadStoreError::Conflict { .. }));
}

#[tokio::test]
async fn delete_threads_removes_rollout_with_unreadable_metadata() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let uuid = Uuid::from_u128(311);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path =
        write_session_file(home.path(), "2025-01-03T12-00-00", uuid).expect("session file");
    std::fs::write(&rollout_path, "{not json}\n").expect("damage rollout metadata");

    store
        .delete_threads(DeleteThreadsParams {
            thread_ids: vec![thread_id],
        })
        .await
        .expect("delete rollout with unreadable metadata");

    assert!(!rollout_path.exists());
}

#[tokio::test]
async fn delete_rollout_file_treats_vanished_path_as_already_deleted() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let uuid = Uuid::from_u128(305);
    let path = write_session_file(home.path(), "2025-01-03T12-00-00", uuid).expect("session file");
    std::fs::remove_file(&path).expect("remove session file");

    assert!(!delete_rollout_file(&store, path.as_path()).expect("delete rollout"));
}

#[tokio::test]
async fn delete_thread_without_state_db_preserves_materialized_thread_history() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let store = LocalThreadStore::new(config.clone(), /*state_db*/ None);
    let uuid = Uuid::from_u128(312);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-03T12-00-00",
        uuid,
        ThreadHistoryMode::Paginated,
    )
    .expect("session file");
    let pool = codex_state::open_thread_history_db(&config.sqlite)
        .await
        .expect("open existing thread history database");
    let thread_id_string = thread_id.to_string();
    sqlx::query(
            "INSERT INTO thread_turns (thread_id, turn_id, rollout_ordinal, status) VALUES (?, 'turn-1', 1, 'completed')",
        )
        .bind(thread_id_string.as_str())
        .execute(&pool)
        .await
        .expect("insert turn");
    sqlx::query(
            "INSERT INTO thread_items (thread_id, turn_id, item_id, rollout_ordinal, created_at_ms, item_json) VALUES (?, 'turn-1', 'item-1', 2, 1, '{}')",
        )
        .bind(thread_id_string.as_str())
        .execute(&pool)
        .await
        .expect("insert item");
    sqlx::query(
            "INSERT INTO thread_realtime_items (thread_id, item_id, rollout_ordinal, created_at_ms, item_type, item_json) VALUES (?, 'realtime-1', 3, 1, 'realtime_session_started', '{}')",
        )
        .bind(thread_id_string.as_str())
        .execute(&pool)
        .await
        .expect("insert realtime item");
    sqlx::query(
            "INSERT INTO thread_history_projection_state (thread_id, next_rollout_byte_offset, next_rollout_ordinal) VALUES (?, 3, 3)",
        )
        .bind(thread_id_string.as_str())
        .execute(&pool)
        .await
        .expect("insert projection state");

    let error = store
        .delete_thread(DeleteThreadParams { thread_id })
        .await
        .expect_err("projected history without a state database should prevent deletion");

    assert!(matches!(
        error,
        ThreadStoreError::Unsupported {
            operation: "paginated_history"
        }
    ));
    assert!(rollout_path.exists());
    let counts = sqlx::query_as::<_, (i64, i64, i64, i64)>(
        r#"
SELECT
    (SELECT COUNT(*) FROM thread_turns WHERE thread_id = ?),
    (SELECT COUNT(*) FROM thread_items WHERE thread_id = ?),
    (SELECT COUNT(*) FROM thread_realtime_items WHERE thread_id = ?),
    (SELECT COUNT(*) FROM thread_history_projection_state WHERE thread_id = ?)
            "#,
    )
    .bind(thread_id_string.as_str())
    .bind(thread_id_string.as_str())
    .bind(thread_id_string.as_str())
    .bind(thread_id_string.as_str())
    .fetch_one(&pool)
    .await
    .expect("read preserved history rows");
    assert_eq!(counts, (1, 1, 1, 1));
}

#[tokio::test]
async fn delete_thread_removes_materialized_thread_history() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let state_db = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("initialize state database for materialized history");
    let store = LocalThreadStore::new(config, Some(state_db));
    let uuid = Uuid::from_u128(306);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-03T12-00-00",
        uuid,
        ThreadHistoryMode::Paginated,
    )
    .expect("session file");
    let pool = codex_state::open_thread_history_db(&codex_state::SqliteConfig::new_for_testing(
        home.path().abs(),
    ))
    .await
    .expect("open thread history db");
    let thread_id_string = thread_id.to_string();
    sqlx::query(
            "INSERT INTO thread_turns (thread_id, turn_id, rollout_ordinal, status) VALUES (?, 'turn-1', 1, 'completed')",
        )
        .bind(thread_id_string.as_str())
        .execute(&pool)
        .await
        .expect("insert turn");
    sqlx::query(
            "INSERT INTO thread_items (thread_id, turn_id, item_id, rollout_ordinal, created_at_ms, item_json) VALUES (?, 'turn-1', 'item-1', 2, 1, '{}')",
        )
        .bind(thread_id_string.as_str())
        .execute(&pool)
        .await
        .expect("insert item");
    sqlx::query(
            "INSERT INTO thread_realtime_items (thread_id, item_id, rollout_ordinal, created_at_ms, item_type, item_json) VALUES (?, 'realtime-1', 3, 1, 'realtime_session_started', '{}')",
        )
        .bind(thread_id_string.as_str())
        .execute(&pool)
        .await
        .expect("insert realtime item");
    sqlx::query(
            "INSERT INTO thread_history_projection_state (thread_id, next_rollout_byte_offset, next_rollout_ordinal) VALUES (?, 3, 3)",
        )
        .bind(thread_id_string.as_str())
        .execute(&pool)
        .await
        .expect("insert projection state");

    store
        .resume_thread(ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path),
            history: None,
            include_archived: false,
            metadata: ThreadPersistenceMetadata {
                cwd: Some(home.path().to_path_buf()),
                model_provider: "test-provider".to_string(),
                memory_mode: ThreadMemoryMode::Enabled,
            },
        })
        .await
        .expect("resume paginated writer before deletion");
    let lock_path = home
        .path()
        .join("thread-writer-locks")
        .join(format!("{thread_id}.lock"));
    assert!(lock_path.exists());

    store
        .delete_thread(DeleteThreadParams { thread_id })
        .await
        .expect("delete thread");
    assert!(!lock_path.exists());

    let counts = sqlx::query_as::<_, (i64, i64, i64, i64)>(
        r#"
SELECT
    (SELECT COUNT(*) FROM thread_turns WHERE thread_id = ?),
    (SELECT COUNT(*) FROM thread_items WHERE thread_id = ?),
    (SELECT COUNT(*) FROM thread_realtime_items WHERE thread_id = ?),
    (SELECT COUNT(*) FROM thread_history_projection_state WHERE thread_id = ?)
            "#,
    )
    .bind(thread_id_string.as_str())
    .bind(thread_id_string.as_str())
    .bind(thread_id_string.as_str())
    .bind(thread_id_string.as_str())
    .fetch_one(&pool)
    .await
    .expect("read remaining history rows");
    assert_eq!(counts, (0, 0, 0, 0));
}

#[tokio::test]
async fn delete_thread_reports_missing_thread() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000304").expect("valid thread id");

    let err = store
        .delete_thread(DeleteThreadParams { thread_id })
        .await
        .expect_err("missing thread should fail");
    assert_eq!(
        err.to_string(),
        "thread 00000000-0000-0000-0000-000000000304 not found"
    );
}

fn set_history_base(path: &Path, history_base: HistoryPosition) {
    let mut session_meta: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(path)
            .expect("read session file")
            .lines()
            .next()
            .expect("session metadata"),
    )
    .expect("parse session metadata");
    session_meta["payload"]["history_base"] =
        serde_json::to_value(history_base).expect("serialize history base");
    std::fs::write(path, format!("{session_meta}\n")).expect("write session file");
}

fn set_thread_id(path: &Path, thread_id: ThreadId) {
    let mut session_meta: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(path)
            .expect("read session file")
            .lines()
            .next()
            .expect("session metadata"),
    )
    .expect("parse session metadata");
    session_meta["payload"]["id"] = serde_json::to_value(thread_id).expect("thread id");
    std::fs::write(path, format!("{session_meta}\n")).expect("write session file");
}
