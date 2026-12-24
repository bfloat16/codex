use chrono::Utc;
use codex_protocol::ThreadId;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_state::PINNED_THREAD_SECTION_ID;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;
use std::fs;
use tempfile::TempDir;
use uuid::Uuid;

use super::*;
use crate::MoveThreadToSectionParams;
use crate::ThreadStore;
use crate::local::LocalThreadStore;
use crate::local::test_support::test_config;
use crate::local::test_support::write_archived_session_file;
use crate::local::test_support::write_session_file;
use crate::local::test_support::write_session_file_with;

#[tokio::test]
async fn list_threads_uses_default_provider_when_rollout_omits_provider() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    write_session_file_with(
        home.path(),
        home.path().join("sessions/2025/01/03"),
        "2025-01-03T12-00-00",
        Uuid::from_u128(102),
        "Hello from user",
        /*model_provider*/ None,
        ThreadHistoryMode::Legacy,
    )
    .expect("session file");

    let page = store
        .list_threads(ListThreadsParams {
            page_size: 10,
            cursor: None,
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: SortDirection::Desc,
            allowed_sources: Vec::new(),
            model_providers: None,
            cwd_filters: None,
            section: None,
            project_id: None,
            archived: false,
            search_term: None,
            relation_filter: None,
            use_state_db_only: false,
        })
        .await
        .expect("thread listing");

    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].model_provider, "test-provider");
}

#[tokio::test]
async fn list_threads_preserves_sqlite_title_search_results() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let uuid = Uuid::from_u128(103);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path = home.path().join("rollout-title-search.jsonl");
    fs::write(&rollout_path, "").expect("placeholder rollout file");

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
    let created_at = Utc::now();
    let mut builder = codex_state::ThreadMetadataBuilder::new(
        thread_id,
        rollout_path,
        created_at,
        SessionSource::Cli,
    );
    builder.model_provider = Some(config.default_model_provider_id.clone());
    builder.cwd = home.path().to_path_buf();
    builder.cli_version = Some("test_version".to_string());
    let mut metadata = builder.build(config.default_model_provider_id.as_str());
    metadata.title = "needle title".to_string();
    metadata.first_user_message = Some("plain preview".to_string());
    metadata.preview = metadata.first_user_message.clone();
    runtime
        .upsert_thread(&metadata)
        .await
        .expect("state db upsert should succeed");

    let page = store
        .list_threads(ListThreadsParams {
            page_size: 10,
            cursor: None,
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: SortDirection::Desc,
            allowed_sources: Vec::new(),
            model_providers: None,
            cwd_filters: None,
            section: None,
            project_id: None,
            archived: false,
            search_term: Some("needle".to_string()),
            relation_filter: None,
            use_state_db_only: true,
        })
        .await
        .expect("thread listing");

    let ids = page
        .items
        .iter()
        .map(|item| item.thread_id)
        .collect::<Vec<_>>();
    assert_eq!(ids, vec![thread_id]);
    assert_eq!(
        page.items[0].first_user_message.as_deref(),
        Some("plain preview")
    );
}

#[tokio::test]
async fn list_paginated_threads_uses_sqlite_name_over_legacy_compatibility() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let uuid = Uuid::from_u128(104);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path = home.path().join("rollout-paginated-name-search.jsonl");
    fs::write(&rollout_path, "").expect("placeholder rollout file");

    let runtime = codex_state::StateRuntime::init(
        config.sqlite.clone(),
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
        rollout_path,
        Utc::now(),
        SessionSource::Cli,
    );
    builder.history_mode = ThreadHistoryMode::Paginated;
    builder.model_provider = Some(config.default_model_provider_id.clone());
    builder.cwd = home.path().to_path_buf();
    builder.cli_version = Some("test_version".to_string());
    let mut metadata = builder.build(config.default_model_provider_id.as_str());
    metadata.name = Some("canonical paginated name".to_string());
    metadata.title = "stale title name".to_string();
    metadata.first_user_message = Some("plain preview".to_string());
    metadata.preview = metadata.first_user_message.clone();
    runtime
        .upsert_thread(&metadata)
        .await
        .expect("state db upsert should succeed");
    codex_rollout::append_thread_name(home.path(), thread_id, "stale index name")
        .await
        .expect("append legacy thread name");

    let page = store
        .list_threads(ListThreadsParams {
            page_size: 10,
            cursor: None,
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: SortDirection::Desc,
            allowed_sources: Vec::new(),
            model_providers: None,
            cwd_filters: None,
            section: None,
            project_id: None,
            archived: false,
            search_term: Some("canonical".to_string()),
            relation_filter: None,
            use_state_db_only: true,
        })
        .await
        .expect("thread listing");

    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].thread_id, thread_id);
    assert_eq!(
        page.items[0].name.as_deref(),
        Some("canonical paginated name")
    );
}

#[tokio::test]
async fn list_threads_selects_active_or_archived_collection() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let active_uuid = Uuid::from_u128(105);
    let archived_uuid = Uuid::from_u128(106);
    write_session_file(home.path(), "2025-01-03T12-00-00", active_uuid)
        .expect("active session file");
    write_archived_session_file(home.path(), "2025-01-03T13-00-00", archived_uuid)
        .expect("archived session file");

    let active = store
        .list_threads(ListThreadsParams {
            page_size: 10,
            cursor: None,
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: SortDirection::Desc,
            allowed_sources: Vec::new(),
            model_providers: None,
            cwd_filters: None,
            section: None,
            project_id: None,
            archived: false,
            search_term: None,
            relation_filter: None,
            use_state_db_only: false,
        })
        .await
        .expect("active listing");
    let archived = store
        .list_threads(ListThreadsParams {
            page_size: 10,
            cursor: None,
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: SortDirection::Desc,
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

    let active_id = ThreadId::from_string(&active_uuid.to_string()).expect("valid thread id");
    let archived_id = ThreadId::from_string(&archived_uuid.to_string()).expect("valid thread id");
    assert_eq!(
        active
            .items
            .iter()
            .map(|item| item.thread_id)
            .collect::<Vec<_>>(),
        vec![active_id]
    );
    assert_eq!(
        archived
            .items
            .iter()
            .map(|item| item.thread_id)
            .collect::<Vec<_>>(),
        vec![archived_id]
    );
    assert_eq!(active.items[0].archived_at, None);
    assert_eq!(
        archived.items[0].archived_at,
        Some(archived.items[0].updated_at)
    );
}

#[tokio::test]
async fn list_threads_returns_local_rollout_summary() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let store = LocalThreadStore::new(config, /*state_db*/ None);
    let uuid = Uuid::from_u128(101);
    let path = write_session_file(home.path(), "2025-01-03T12-00-00", uuid).expect("session file");

    let page = store
        .list_threads(ListThreadsParams {
            page_size: 10,
            cursor: None,
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: SortDirection::Desc,
            allowed_sources: vec![SessionSource::Cli],
            model_providers: Some(vec!["test-provider".to_string()]),
            cwd_filters: None,
            section: None,
            project_id: None,
            archived: false,
            search_term: None,
            relation_filter: None,
            use_state_db_only: false,
        })
        .await
        .expect("thread listing");

    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    assert_eq!(page.next_cursor, None);
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].thread_id, thread_id);
    assert_eq!(page.items[0].rollout_path, Some(path));
    assert_eq!(page.items[0].preview, "Hello from user");
    assert_eq!(
        page.items[0].first_user_message.as_deref(),
        Some("Hello from user")
    );
    assert_eq!(page.items[0].model_provider, "test-provider");
    assert_eq!(page.items[0].cli_version, "test_version");
    assert_eq!(page.items[0].source, SessionSource::Cli);
}

#[tokio::test]
async fn section_listing_uses_sqlite_metadata_without_reading_rollouts() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let state = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("initialize state");
    let store = LocalThreadStore::new(config, Some(state.clone()));
    let mut thread_ids = Vec::new();
    let mut first_rollout_path = None;

    for index in 0..3 {
        let uuid = Uuid::from_u128(975 + index);
        let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
        let timestamp = format!("2025-01-03T16-{index:02}-00");
        let rollout_path =
            write_session_file(home.path(), &timestamp, uuid).expect("write rollout");
        codex_rollout::state_db::reconcile_rollout(
            Some(state.as_ref()),
            rollout_path.as_path(),
            "test-provider",
            /*builder*/ None,
            &[],
            /*archived_only*/ None,
            /*new_thread_memory_mode*/ None,
        )
        .await;
        store
            .move_thread_to_section(MoveThreadToSectionParams {
                thread_id,
                section: Some(PINNED_THREAD_SECTION_ID.to_owned()),
                before_thread_id: None,
            })
            .await
            .expect("append section member");
        thread_ids.push(thread_id);
        if index == 0 {
            first_rollout_path = Some(rollout_path);
        }
    }
    fs::remove_file(first_rollout_path.expect("first rollout path"))
        .expect("remove rollout without invalidating SQLite metadata");

    let params = ListThreadsParams {
        page_size: 2,
        cursor: None,
        sort_key: ThreadSortKey::SectionPosition,
        sort_direction: SortDirection::Asc,
        allowed_sources: Vec::new(),
        model_providers: None,
        cwd_filters: None,
        section: Some(Some(PINNED_THREAD_SECTION_ID.to_owned())),
        project_id: None,
        archived: false,
        search_term: None,
        relation_filter: None,
        use_state_db_only: true,
    };
    let page = store
        .list_threads(params.clone())
        .await
        .expect("section listing should use SQLite metadata");

    assert_eq!(
        page.items
            .iter()
            .map(|thread| thread.thread_id)
            .collect::<Vec<_>>(),
        vec![thread_ids[0], thread_ids[1]]
    );
    assert_eq!(page.next_cursor, Some(format!("2000000|{}", thread_ids[1])));

    let next_page = store
        .list_threads(ListThreadsParams {
            cursor: page.next_cursor,
            ..params
        })
        .await
        .expect("section cursor should continue listing from SQLite metadata");

    assert_eq!(
        next_page
            .items
            .iter()
            .map(|thread| thread.thread_id)
            .collect::<Vec<_>>(),
        vec![thread_ids[2]]
    );
    assert_eq!(next_page.next_cursor, None);
}

#[tokio::test]
async fn list_threads_rejects_invalid_cursor() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);

    let err = store
        .list_threads(ListThreadsParams {
            page_size: 10,
            cursor: Some("not-a-cursor".to_string()),
            sort_key: ThreadSortKey::CreatedAt,
            sort_direction: SortDirection::Desc,
            allowed_sources: Vec::new(),
            model_providers: None,
            cwd_filters: None,
            section: None,
            project_id: None,
            archived: false,
            search_term: None,
            relation_filter: None,
            use_state_db_only: false,
        })
        .await
        .expect_err("invalid cursor should fail");

    assert!(matches!(err, ThreadStoreError::InvalidRequest { .. }));
}
