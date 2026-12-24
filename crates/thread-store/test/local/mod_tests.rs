use std::sync::Arc;

use codex_protocol::ThreadId;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::items::TurnItem;
use codex_protocol::items::UserMessageItem;
use codex_protocol::models::BaseInstructions;
use codex_protocol::models::FunctionCallOutputPayload;
use codex_protocol::models::MessagePhase;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::AgentMessageEvent;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ItemCompletedEvent;
use codex_protocol::protocol::SandboxPolicy;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_protocol::protocol::ThreadMemoryMode;
use codex_protocol::protocol::TurnCompleteEvent;
use codex_protocol::protocol::TurnContextItem;
use codex_protocol::protocol::TurnStartedEvent;
use codex_protocol::protocol::UserMessageEvent;
use codex_rollout::RolloutItem;
use tempfile::TempDir;

use super::*;
use crate::LiveThread;
use crate::ThreadPersistenceMetadata;
use crate::local::test_support::test_config;
use crate::local::test_support::write_archived_session_file;
use crate::local::test_support::write_session_file;
use crate::local::test_support::write_session_file_with_history_mode;

#[tokio::test]
async fn live_writer_lifecycle_writes_and_closes() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let thread_id = ThreadId::default();

    store
        .create_thread(create_thread_params(thread_id))
        .await
        .expect("create live thread");
    let rollout_path = store
        .live_rollout_path(thread_id)
        .await
        .expect("load rollout path");

    store
        .append_items(AppendThreadItemsParams {
            thread_id,
            items: vec![user_message_item("first live write")],
        })
        .await
        .expect("append live item");
    store
        .persist_thread(thread_id, PersistContext::Standard)
        .await
        .expect("persist live thread");
    store
        .flush_thread(thread_id)
        .await
        .expect("flush live thread");

    assert_rollout_contains_message(rollout_path.as_path(), "first live write").await;

    store
        .shutdown_thread(thread_id)
        .await
        .expect("shutdown live thread");
    let err = store
        .append_items(AppendThreadItemsParams {
            thread_id,
            items: vec![user_message_item("write after shutdown")],
        })
        .await
        .expect_err("shutdown should remove the live thread writer");
    assert!(
        matches!(err, ThreadStoreError::ThreadNotFound { thread_id: missing } if missing == thread_id)
    );
}

#[tokio::test]
async fn raw_append_items_does_not_update_sqlite_metadata() {
    // This pins the ThreadStore contract: raw appends are history-only. Callers that need
    // metadata updates must use LiveThread or call update_thread_metadata explicitly.
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let runtime = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("state db should initialize");
    let store = LocalThreadStore::new(config, Some(runtime.clone()));
    let thread_id = ThreadId::default();

    store
        .create_thread(create_thread_params(thread_id))
        .await
        .expect("create live thread");
    store
        .append_items(AppendThreadItemsParams {
            thread_id,
            items: vec![user_message_item("raw append")],
        })
        .await
        .expect("append raw item");
    store.flush_thread(thread_id).await.expect("flush thread");

    assert_eq!(
        runtime
            .get_thread(thread_id)
            .await
            .expect("sqlite metadata read"),
        None
    );
}

#[tokio::test]
async fn live_thread_observes_appended_items_into_sqlite_metadata() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let runtime = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("state db should initialize");
    let store = Arc::new(LocalThreadStore::new(config, Some(runtime.clone())));
    let thread_id = ThreadId::default();
    let live_thread = LiveThread::create(store.clone(), create_thread_params(thread_id))
        .await
        .expect("create live thread");

    live_thread
        .append_items(&[user_message_item("observed append")])
        .await
        .expect("append observed item");
    live_thread.flush().await.expect("flush thread");

    let metadata = runtime
        .get_thread(thread_id)
        .await
        .expect("sqlite metadata read")
        .expect("sqlite metadata");
    assert_eq!(
        metadata.first_user_message.as_deref(),
        Some("observed append")
    );
    assert_eq!(metadata.preview.as_deref(), Some("observed append"));
    assert_eq!(metadata.title, "observed append");
}

#[tokio::test]
async fn paginated_resume_prefers_explicit_rollout_path_over_stale_sqlite_path() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let runtime = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("state db should initialize");
    let store = Arc::new(LocalThreadStore::new(config, Some(runtime.clone())));
    let uuid = uuid::Uuid::from_u128(228);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-03T12-00-00",
        uuid,
        ThreadHistoryMode::Paginated,
    )
    .expect("paginated session file");
    let stale_rollout_path = home.path().join("stale-rollout.jsonl");
    tokio::fs::write(&stale_rollout_path, "malformed session metadata\n")
        .await
        .expect("write stale rollout");
    let mut builder = codex_state::ThreadMetadataBuilder::new(
        thread_id,
        stale_rollout_path,
        chrono::Utc::now(),
        SessionSource::Cli,
    );
    builder.history_mode = ThreadHistoryMode::Paginated;
    builder.cwd = home.path().to_path_buf();
    let mut metadata = builder.build("test-provider");
    metadata.preview = Some("original user message".to_string());
    metadata.first_user_message = Some("original user message".to_string());
    metadata.title = "original user message".to_string();
    runtime
        .upsert_thread(&metadata)
        .await
        .expect("update stale sqlite rollout path");

    let resumed = LiveThread::resume(
        store,
        ThreadHistoryMode::Paginated,
        ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path.clone()),
            history: Some(Arc::new(vec![user_message_item("bounded suffix")])),
            include_archived: false,
            metadata: ThreadPersistenceMetadata {
                cwd: Some(home.path().to_path_buf()),
                model_provider: "test-provider".to_string(),
                memory_mode: ThreadMemoryMode::Enabled,
            },
        },
    )
    .await
    .expect("resume paginated thread from its requested rollout");
    assert_eq!(
        resumed.local_rollout_path().await.expect("live rollout"),
        Some(rollout_path)
    );
    resumed.shutdown().await.expect("shutdown resumed writer");

    let metadata = runtime
        .get_thread(thread_id)
        .await
        .expect("sqlite metadata read")
        .expect("sqlite metadata");
    assert_eq!(
        (
            metadata.preview.as_deref(),
            metadata.title.as_str(),
            metadata.first_user_message.as_deref(),
        ),
        (
            Some("original user message"),
            "original user message",
            Some("original user message"),
        )
    );
}

#[tokio::test]
async fn live_thread_does_not_derive_metadata_from_inherited_items() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let runtime = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("state db should initialize");
    let store = Arc::new(LocalThreadStore::new(config, Some(runtime.clone())));
    let thread_id = ThreadId::default();
    let mut params = create_thread_params(thread_id);
    params.history_mode = ThreadHistoryMode::Paginated;
    let cwd = std::env::current_dir().expect("current directory");
    let turn_context = |model: &str, approval_policy| {
        RolloutItem::TurnContext(TurnContextItem {
            turn_id: Some("turn-1".to_string()),
            root_turn_id: None,
            cwd: serde_json::from_value(serde_json::json!(cwd)).expect("absolute cwd"),
            workspace_roots: None,
            current_date: None,
            timezone: None,
            approval_policy,
            approvals_reviewer: None,
            sandbox_policy: SandboxPolicy::DangerFullAccess,
            permission_profile: None,
            active_permission_profile: None,
            network: None,
            file_system_sandbox_policy: None,
            model: model.to_string(),
            comp_hash: None,
            personality: None,
            collaboration_mode: None,
            multi_agent_version: None,
            multi_agent_mode: None,
            realtime_active: None,
            cyber_access_program: None,
            effort: None,
            summary: ReasoningSummary::Auto,
        })
    };

    let live_thread = LiveThread::create_with_inherited_model_context(
        store,
        params,
        &[turn_context("parent-model", AskForApproval::Never)],
    )
    .await
    .expect("create live thread with inherited context");
    live_thread
        .persist(PersistContext::Standard)
        .await
        .expect("persist thread");
    let inherited_metadata = runtime
        .get_thread(thread_id)
        .await
        .expect("sqlite metadata read")
        .expect("sqlite metadata");
    assert_eq!(inherited_metadata.model, None);

    live_thread
        .append_items(&[turn_context("child-model", AskForApproval::OnRequest)])
        .await
        .expect("append child context");
    let child_metadata = runtime
        .get_thread(thread_id)
        .await
        .expect("sqlite metadata read")
        .expect("sqlite metadata");
    assert_eq!(child_metadata.model.as_deref(), Some("child-model"));
    assert_eq!(child_metadata.approval_mode, "on-request");
}

#[tokio::test]
async fn live_thread_output_advances_updated_at_but_not_recency_at() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let runtime = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("state db should initialize");
    let store = Arc::new(LocalThreadStore::new(config, Some(runtime.clone())));
    let thread_id = ThreadId::default();
    let live_thread = LiveThread::create(store, create_thread_params(thread_id))
        .await
        .expect("create live thread");

    live_thread
        .append_items(&[user_message_item("start thread")])
        .await
        .expect("append initial user message");
    live_thread.flush().await.expect("flush thread");
    let before_turn_start = runtime
        .get_thread(thread_id)
        .await
        .expect("sqlite metadata read")
        .expect("sqlite metadata");

    live_thread
        .append_items(&[RolloutItem::EventMsg(EventMsg::TurnStarted(
            TurnStartedEvent {
                turn_id: "turn-1".to_string(),
                trace_id: None,
                started_at: None,
                model_context_window: None,
                collaboration_mode_kind: Default::default(),
            },
        ))])
        .await
        .expect("append turn start");
    live_thread.flush().await.expect("flush thread");
    let after_turn_start = runtime
        .get_thread(thread_id)
        .await
        .expect("sqlite metadata read")
        .expect("sqlite metadata");
    assert!(after_turn_start.recency_at > before_turn_start.recency_at);

    live_thread
        .append_items(&[
            RolloutItem::EventMsg(EventMsg::AgentMessage(AgentMessageEvent {
                message: "commentary".to_string(),
                phase: Some(MessagePhase::Commentary),
                memory_citation: None,
                delivery: None,
                questions: None,
            })),
            RolloutItem::ResponseItem(
                ResponseItem::FunctionCallOutput {
                    id: None,
                    call_id: Some("call-1".to_string()),
                    name: None,
                    namespace: None,
                    output: FunctionCallOutputPayload::from_text("tool output".to_string()),
                    internal_chat_message_metadata_passthrough: None,
                }
                .into(),
            ),
            RolloutItem::EventMsg(EventMsg::TokenCount(
                codex_protocol::protocol::TokenCountEvent {
                    info: None,
                    rate_limits: None,
                },
            )),
            RolloutItem::EventMsg(EventMsg::TurnComplete(TurnCompleteEvent {
                turn_id: "turn-1".to_string(),
                started_at: None,
                last_agent_message: None,
                error: None,
                completed_at: None,
                duration_ms: None,
                time_to_first_token_ms: None,
            })),
        ])
        .await
        .expect("append post-start items");
    live_thread.flush().await.expect("flush thread");
    let completed = runtime
        .get_thread(thread_id)
        .await
        .expect("sqlite metadata read")
        .expect("sqlite metadata");

    assert!(completed.updated_at > after_turn_start.updated_at);
    assert_eq!(completed.recency_at, after_turn_start.recency_at);
}

#[tokio::test]
async fn live_thread_shutdown_does_not_materialize_empty_thread_metadata() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let runtime = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("state db should initialize");
    let store = Arc::new(LocalThreadStore::new(config, Some(runtime.clone())));
    let thread_id = ThreadId::default();
    let live_thread = LiveThread::create(store.clone(), create_thread_params(thread_id))
        .await
        .expect("create live thread");
    let rollout_path = store
        .live_rollout_path(thread_id)
        .await
        .expect("live rollout path");

    live_thread.shutdown().await.expect("shutdown thread");

    assert!(
        !tokio::fs::try_exists(rollout_path.as_path())
            .await
            .expect("rollout path should be checkable")
    );
    assert_eq!(
        runtime
            .get_thread(thread_id)
            .await
            .expect("sqlite metadata read"),
        None
    );
}

#[tokio::test]
async fn live_thread_memory_mode_update_before_rollout_materializes_keeps_history_mode() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let runtime = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("state db should initialize");
    let store = Arc::new(LocalThreadStore::new(config, Some(runtime.clone())));
    let thread_id = ThreadId::default();
    let live_thread = LiveThread::create(store.clone(), create_thread_params(thread_id))
        .await
        .expect("create live thread");

    live_thread
        .update_memory_mode(ThreadMemoryMode::Disabled, /*include_archived*/ false)
        .await
        .expect("update memory mode");

    assert_eq!(
        runtime
            .get_thread(thread_id)
            .await
            .expect("sqlite metadata read")
            .expect("sqlite metadata")
            .history_mode,
        ThreadHistoryMode::Legacy
    );
    assert_eq!(
        runtime
            .get_thread_memory_mode(thread_id)
            .await
            .expect("thread memory mode should be readable")
            .as_deref(),
        Some("disabled")
    );
}

#[tokio::test]
async fn live_thread_shutdown_with_buffered_items_materializes_before_metadata_read() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let runtime = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("state db should initialize");
    let store = Arc::new(LocalThreadStore::new(config, Some(runtime.clone())));
    let thread_id = ThreadId::default();
    let live_thread = LiveThread::create(store.clone(), create_thread_params(thread_id))
        .await
        .expect("create live thread");
    let rollout_path = store
        .live_rollout_path(thread_id)
        .await
        .expect("live rollout path");

    live_thread
        .append_items(&[RolloutItem::EventMsg(EventMsg::TokenCount(
            codex_protocol::protocol::TokenCountEvent {
                info: None,
                rate_limits: None,
            },
        ))])
        .await
        .expect("append metadata-only item");
    live_thread.shutdown().await.expect("shutdown thread");

    assert!(
        tokio::fs::try_exists(rollout_path.as_path())
            .await
            .expect("rollout path should be checkable")
    );
    let metadata = runtime
        .get_thread(thread_id)
        .await
        .expect("sqlite metadata read")
        .expect("sqlite metadata");
    assert_eq!(metadata.rollout_path, rollout_path);
}

#[tokio::test]
async fn live_thread_resume_loads_history_before_observing_metadata() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let runtime = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("state db should initialize");
    let store = Arc::new(LocalThreadStore::new(config, Some(runtime.clone())));
    let uuid = uuid::Uuid::from_u128(401);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path =
        write_session_file(home.path(), "2025-01-03T17-00-00", uuid).expect("session file");
    let live_thread = LiveThread::resume(
        store,
        ThreadHistoryMode::Legacy,
        ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path),
            history: None,
            include_archived: false,
            metadata: ThreadPersistenceMetadata {
                cwd: Some(home.path().to_path_buf()),
                model_provider: "different-provider".to_string(),
                memory_mode: ThreadMemoryMode::Enabled,
            },
        },
    )
    .await
    .expect("resume live thread");

    live_thread
        .append_items(&[user_message_item("new live append")])
        .await
        .expect("append after resume");

    let metadata = runtime
        .get_thread(thread_id)
        .await
        .expect("sqlite metadata read")
        .expect("sqlite metadata");
    assert_eq!(
        metadata.created_at.to_rfc3339(),
        "2025-01-03T17:00:00+00:00"
    );
    assert_eq!(metadata.model_provider, "test-provider");
    assert_eq!(
        metadata.first_user_message.as_deref(),
        Some("Hello from user")
    );
}

#[tokio::test]
async fn live_thread_resume_loads_history_from_explicit_external_rollout_path() {
    let home = TempDir::new().expect("temp dir");
    let external_home = TempDir::new().expect("external temp dir");
    let config = test_config(home.path());
    let runtime = codex_state::StateRuntime::init(
        config.sqlite.clone(),
        config.default_model_provider_id.clone(),
    )
    .await
    .expect("state db should initialize");
    let store = Arc::new(LocalThreadStore::new(config, Some(runtime.clone())));
    let uuid = uuid::Uuid::from_u128(402);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path = write_session_file(external_home.path(), "2025-01-03T17-30-00", uuid)
        .expect("external session file");
    let live_thread = LiveThread::resume(
        store,
        ThreadHistoryMode::Legacy,
        ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path),
            history: None,
            include_archived: false,
            metadata: ThreadPersistenceMetadata {
                cwd: Some(home.path().to_path_buf()),
                model_provider: "different-provider".to_string(),
                memory_mode: ThreadMemoryMode::Enabled,
            },
        },
    )
    .await
    .expect("resume external live thread");

    live_thread
        .append_items(&[user_message_item("new external append")])
        .await
        .expect("append after external resume");

    let metadata = runtime
        .get_thread(thread_id)
        .await
        .expect("sqlite metadata read")
        .expect("sqlite metadata");
    assert_eq!(
        metadata.created_at.to_rfc3339(),
        "2025-01-03T17:30:00+00:00"
    );
    assert_eq!(metadata.model_provider, "test-provider");
    assert_eq!(
        metadata.first_user_message.as_deref(),
        Some("Hello from user")
    );
}

#[tokio::test]
async fn create_thread_rejects_missing_cwd() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let competing_store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    for history_mode in [ThreadHistoryMode::Legacy, ThreadHistoryMode::Paginated] {
        let thread_id = ThreadId::default();
        let mut params = create_thread_params(thread_id);
        params.history_mode = history_mode;
        params.metadata.cwd = None;

        let err = store
            .create_thread(params)
            .await
            .expect_err("local thread store should require cwd");

        assert!(matches!(
            err,
            ThreadStoreError::InvalidRequest { message }
                if message == "local thread store requires a cwd"
        ));

        let mut valid_params = create_thread_params(thread_id);
        valid_params.history_mode = history_mode;
        competing_store
            .create_thread(valid_params)
            .await
            .expect("failed initialization should release cross-process writer ownership");
    }
}

#[tokio::test]
async fn discard_thread_drops_unmaterialized_live_writer() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    for history_mode in [ThreadHistoryMode::Legacy, ThreadHistoryMode::Paginated] {
        let thread_id = ThreadId::default();
        let mut params = create_thread_params(thread_id);
        params.history_mode = history_mode;

        store
            .create_thread(params)
            .await
            .expect("create live thread");
        let rollout_path = store
            .live_rollout_path(thread_id)
            .await
            .expect("load rollout path");
        assert!(!rollout_path.exists());

        let lock_path = home
            .path()
            .join("thread-writer-locks")
            .join(format!("{thread_id}.lock"));
        assert!(lock_path.exists());
        store
            .discard_thread(thread_id)
            .await
            .expect("discard live thread");

        assert!(!rollout_path.exists());
        assert!(!lock_path.exists());
        let err = store
            .append_items(AppendThreadItemsParams {
                thread_id,
                items: vec![user_message_item("write after discard")],
            })
            .await
            .expect_err("discard should remove the live thread writer");
        assert!(
            matches!(err, ThreadStoreError::ThreadNotFound { thread_id: missing } if missing == thread_id)
        );
    }
}

#[tokio::test]
async fn resume_thread_reopens_live_writer_and_appends() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let thread_id = ThreadId::default();

    let first_store = LocalThreadStore::new(config.clone(), /*state_db*/ None);
    first_store
        .create_thread(create_thread_params(thread_id))
        .await
        .expect("create initial thread");
    first_store
        .append_items(AppendThreadItemsParams {
            thread_id,
            items: vec![user_message_item("before resume")],
        })
        .await
        .expect("append initial item");
    first_store
        .persist_thread(thread_id, PersistContext::Standard)
        .await
        .expect("persist initial thread");
    first_store
        .flush_thread(thread_id)
        .await
        .expect("flush initial thread");
    let rollout_path = first_store
        .live_rollout_path(thread_id)
        .await
        .expect("load rollout path");
    first_store
        .shutdown_thread(thread_id)
        .await
        .expect("shutdown initial writer");

    let resumed_store = LocalThreadStore::new(config, /*state_db*/ None);
    resumed_store
        .resume_thread(ResumeThreadParams {
            thread_id,
            rollout_path: None,
            history: None,
            include_archived: true,
            metadata: thread_metadata(),
        })
        .await
        .expect("resume live thread");
    resumed_store
        .append_items(AppendThreadItemsParams {
            thread_id,
            items: vec![user_message_item("after resume")],
        })
        .await
        .expect("append resumed item");
    resumed_store
        .flush_thread(thread_id)
        .await
        .expect("flush resumed thread");

    assert_rollout_contains_message(rollout_path.as_path(), "before resume").await;
    assert_rollout_contains_message(rollout_path.as_path(), "after resume").await;
}

#[tokio::test]
async fn live_writers_reject_cross_process_create_and_resume() {
    let home = TempDir::new().expect("temp dir");
    let config = test_config(home.path());
    let primary = LocalThreadStore::new(config.clone(), /*state_db*/ None);
    let secondary = LocalThreadStore::new(config, /*state_db*/ None);

    for history_mode in [ThreadHistoryMode::Legacy, ThreadHistoryMode::Paginated] {
        let thread_id = ThreadId::default();
        let mut create_params = create_thread_params(thread_id);
        create_params.history_mode = history_mode;

        primary
            .create_thread(create_params.clone())
            .await
            .expect("create live thread");
        primary
            .persist_thread(thread_id, PersistContext::Standard)
            .await
            .expect("persist thread for resume");
        let rollout_path = primary
            .live_rollout_path(thread_id)
            .await
            .expect("load rollout path");
        let resume_params = ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path),
            history: None,
            include_archived: true,
            metadata: thread_metadata(),
        };

        let error = secondary
            .create_thread(create_params)
            .await
            .expect_err("competing create should fail");
        assert!(matches!(error, ThreadStoreError::Conflict { .. }));

        let error = secondary
            .resume_thread(resume_params.clone())
            .await
            .expect_err("competing resume should fail");
        assert!(matches!(error, ThreadStoreError::Conflict { .. }));

        primary
            .shutdown_thread(thread_id)
            .await
            .expect("shutdown should release writer ownership");
        secondary
            .resume_thread(resume_params)
            .await
            .expect("resume after shutdown should acquire writer ownership");
    }
}

#[tokio::test]
async fn create_thread_rejects_duplicate_live_writer() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let thread_id = ThreadId::default();

    store
        .create_thread(create_thread_params(thread_id))
        .await
        .expect("create live thread");

    let err = store
        .create_thread(create_thread_params(thread_id))
        .await
        .expect_err("duplicate live writer should fail");

    assert!(matches!(err, ThreadStoreError::InvalidRequest { .. }));
    assert!(err.to_string().contains("already has a live local writer"));
}

#[tokio::test]
async fn resume_thread_rejects_duplicate_live_writer() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let thread_id = ThreadId::default();

    store
        .create_thread(create_thread_params(thread_id))
        .await
        .expect("create live thread");
    let rollout_path = store
        .live_rollout_path(thread_id)
        .await
        .expect("live rollout path");
    let err = store
        .resume_thread(ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path),
            history: None,
            include_archived: true,
            metadata: thread_metadata(),
        })
        .await
        .expect_err("duplicate live resume should fail");
    assert!(matches!(err, ThreadStoreError::InvalidRequest { .. }));
    assert!(err.to_string().contains("already has a live local writer"));
}

#[tokio::test]
async fn resume_thread_rejects_missing_cwd() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let competing_store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let uuid = uuid::Uuid::from_u128(408);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-04T11-30-00",
        uuid,
        ThreadHistoryMode::Paginated,
    )
    .expect("session file");
    let err = store
        .resume_thread(ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path.clone()),
            history: None,
            include_archived: true,
            metadata: ThreadPersistenceMetadata {
                cwd: None,
                model_provider: "test-provider".to_string(),
                memory_mode: ThreadMemoryMode::Enabled,
            },
        })
        .await
        .expect_err("missing cwd should fail");

    assert!(matches!(err, ThreadStoreError::InvalidRequest { .. }));
    assert!(err.to_string().contains("requires a cwd"));

    competing_store
        .resume_thread(ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path),
            history: None,
            include_archived: true,
            metadata: thread_metadata(),
        })
        .await
        .expect("failed initialization should release cross-process writer ownership");
}

#[tokio::test]
async fn load_history_uses_live_writer_rollout_path() {
    let home = TempDir::new().expect("temp dir");
    let external_home = TempDir::new().expect("external temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let uuid = uuid::Uuid::from_u128(404);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path = write_session_file(external_home.path(), "2025-01-04T10-00-00", uuid)
        .expect("external session file");

    store
        .resume_thread(ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path),
            history: None,
            include_archived: true,
            metadata: thread_metadata(),
        })
        .await
        .expect("resume live thread");
    store
        .append_items(AppendThreadItemsParams {
            thread_id,
            items: vec![user_message_item("external history item")],
        })
        .await
        .expect("append live item");
    store
        .flush_thread(thread_id)
        .await
        .expect("flush live thread");

    let history = store
        .load_history(LoadThreadHistoryParams {
            thread_id,
            include_archived: false,
        })
        .await
        .expect("load external live history");

    assert!(history.items.iter().any(|item| {
        matches!(
            item,
            RolloutItem::EventMsg(EventMsg::UserMessage(event)) if event.message == "external history item"
        )
    }));
}

#[tokio::test]
async fn read_thread_uses_live_writer_rollout_path_for_external_resume() {
    let home = TempDir::new().expect("temp dir");
    let external_home = TempDir::new().expect("external temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let uuid = uuid::Uuid::from_u128(406);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path = write_session_file(external_home.path(), "2025-01-04T11-00-00", uuid)
        .expect("external session file");

    store
        .resume_thread(ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path.clone()),
            history: None,
            include_archived: true,
            metadata: thread_metadata(),
        })
        .await
        .expect("resume live thread");

    let thread = store
        .read_thread(ReadThreadParams {
            thread_id,
            include_archived: false,
            include_history: true,
        })
        .await
        .expect("read external live thread");

    assert_eq!(thread.rollout_path, Some(rollout_path));
    assert!(thread.history.expect("history").items.iter().any(|item| {
        matches!(
            item,
            RolloutItem::EventMsg(EventMsg::UserMessage(event)) if event.message == "Hello from user"
        )
    }));

    let error = store
        .prepare_fork(PrepareForkParams {
            thread_id,
            boundary: crate::ForkBoundary::Latest,
        })
        .await
        .expect_err("external rollouts cannot be referenced by thread id");
    assert!(error.to_string().contains("must be in Codex home"));
}

#[tokio::test]
async fn load_history_uses_live_writer_rollout_path_for_archived_source() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let uuid = uuid::Uuid::from_u128(405);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path = write_archived_session_file(home.path(), "2025-01-04T10-30-00", uuid)
        .expect("archived session file");

    store
        .resume_thread(ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path),
            history: None,
            include_archived: true,
            metadata: thread_metadata(),
        })
        .await
        .expect("resume live archived thread");
    store
        .append_items(AppendThreadItemsParams {
            thread_id,
            items: vec![user_message_item("archived live history item")],
        })
        .await
        .expect("append live item");
    store
        .flush_thread(thread_id)
        .await
        .expect("flush live thread");

    let err = store
        .read_thread(ReadThreadParams {
            thread_id,
            include_archived: false,
            include_history: false,
        })
        .await
        .expect_err("active-only read should reject archived live thread");
    assert!(matches!(err, ThreadStoreError::InvalidRequest { .. }));

    let err = store
        .load_history(LoadThreadHistoryParams {
            thread_id,
            include_archived: false,
        })
        .await
        .expect_err("active-only history should reject archived live thread");
    assert!(matches!(err, ThreadStoreError::InvalidRequest { .. }));
    assert!(err.to_string().contains("archived"));

    let history = store
        .load_history(LoadThreadHistoryParams {
            thread_id,
            include_archived: true,
        })
        .await
        .expect("load archived live history");

    assert!(history.items.iter().any(|item| {
        matches!(
            item,
            RolloutItem::EventMsg(EventMsg::UserMessage(event)) if event.message == "archived live history item"
        )
    }));
}

#[tokio::test]
async fn read_thread_by_rollout_path_includes_history() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let thread_id = ThreadId::default();

    store
        .create_thread(create_thread_params(thread_id))
        .await
        .expect("create thread");
    store
        .append_items(AppendThreadItemsParams {
            thread_id,
            items: vec![user_message_item("path read")],
        })
        .await
        .expect("append item");
    store.flush_thread(thread_id).await.expect("flush thread");
    let rollout_path = store
        .live_rollout_path(thread_id)
        .await
        .expect("load rollout path");

    let thread = store
        .read_thread_by_rollout_path(
            rollout_path,
            /*include_archived*/ true,
            /*include_history*/ true,
        )
        .await
        .expect("read thread by rollout path");

    assert_eq!(thread.thread_id, thread_id);
    assert_eq!(thread.history_mode, ThreadHistoryMode::Legacy);
    assert_eq!(
        thread
            .history
            .as_ref()
            .expect("history")
            .items
            .iter()
            .filter(|item| matches!(item, RolloutItem::EventMsg(EventMsg::UserMessage(_))))
            .count(),
        1
    );
}

#[tokio::test]
async fn paginated_threads_allow_metadata_reads_and_resume_but_reject_legacy_history_paths() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let uuid = uuid::Uuid::from_u128(408);
    let thread_id = ThreadId::from_string(&uuid.to_string()).expect("valid thread id");
    let rollout_path = write_session_file_with_history_mode(
        home.path(),
        "2025-01-04T12-00-00",
        uuid,
        ThreadHistoryMode::Paginated,
    )
    .expect("session file");

    let thread = store
        .read_thread(ReadThreadParams {
            thread_id,
            include_archived: false,
            include_history: false,
        })
        .await
        .expect("metadata read");
    assert_eq!(thread.history_mode, ThreadHistoryMode::Paginated);
    assert!(thread.history.is_none());

    let thread = store
        .read_thread_by_rollout_path(
            rollout_path.clone(),
            /*include_archived*/ true,
            /*include_history*/ false,
        )
        .await
        .expect("metadata path read");
    assert_eq!(thread.history_mode, ThreadHistoryMode::Paginated);
    assert!(thread.history.is_none());

    assert_paginated_threads_unsupported(
        store
            .read_thread(ReadThreadParams {
                thread_id,
                include_archived: false,
                include_history: true,
            })
            .await
            .expect_err("full history read should fail"),
    );
    assert_paginated_threads_unsupported(
        store
            .read_thread_by_rollout_path(
                rollout_path.clone(),
                /*include_archived*/ true,
                /*include_history*/ true,
            )
            .await
            .expect_err("full history path read should fail"),
    );
    assert_paginated_threads_unsupported(
        store
            .load_history(LoadThreadHistoryParams {
                thread_id,
                include_archived: false,
            })
            .await
            .expect_err("history load should fail"),
    );
    store
        .resume_thread(ResumeThreadParams {
            thread_id,
            rollout_path: Some(rollout_path),
            history: None,
            include_archived: false,
            metadata: thread_metadata(),
        })
        .await
        .expect("resume should succeed");
}

#[tokio::test]
async fn paginated_live_appends_use_paginated_history_mode() {
    let home = TempDir::new().expect("temp dir");
    let store = LocalThreadStore::new(test_config(home.path()), /*state_db*/ None);
    let thread_id = ThreadId::default();
    let mut create_params = create_thread_params(thread_id);
    create_params.history_mode = ThreadHistoryMode::Paginated;
    store
        .create_thread(create_params)
        .await
        .expect("create paginated thread");
    let paginated_item = RolloutItem::EventMsg(EventMsg::ItemCompleted(ItemCompletedEvent {
        thread_id,
        turn_id: "turn-1".to_string(),
        item: TurnItem::UserMessage(UserMessageItem {
            id: "item-1".to_string(),
            client_id: None,
            content: Vec::new(),
        }),
        started_at_ms: Some(0),
        completed_at_ms: 1,
    }));
    store
        .append_items(AppendThreadItemsParams {
            thread_id,
            items: vec![
                user_message_item("legacy event should not persist"),
                paginated_item,
            ],
        })
        .await
        .expect("append paginated item");
    let rollout_path = store
        .live_rollout_path(thread_id)
        .await
        .expect("paginated rollout path");
    let (items, _, _) = RolloutRecorder::load_rollout_items(rollout_path.as_path())
        .await
        .expect("load paginated rollout");
    assert!(items.iter().any(|item| {
        matches!(
            item,
            RolloutItem::EventMsg(EventMsg::ItemCompleted(event))
                if event.turn_id == "turn-1"
        )
    }));
    assert!(!items.iter().any(|item| {
        matches!(
            item,
            RolloutItem::EventMsg(EventMsg::UserMessage(event))
                if event.message == "legacy event should not persist"
        )
    }));
}

fn create_thread_params(thread_id: ThreadId) -> CreateThreadParams {
    CreateThreadParams {
        session_id: thread_id.into(),
        thread_id,
        extra_config: None,
        forked_from_id: None,
        parent_thread_id: None,
        source: SessionSource::Exec,
        thread_source: None,
        originator: "test_originator".to_string(),
        base_instructions: BaseInstructions::default(),
        dynamic_tools: Vec::new(),
        selected_capability_roots: Vec::new(),
        multi_agent_version: None,
        history_mode: ThreadHistoryMode::Legacy,
        history_base: None,
        subagent_history_start_ordinal: None,
        initial_window_id: uuid::Uuid::now_v7().to_string(),
        metadata: thread_metadata(),
    }
}

fn assert_paginated_threads_unsupported(err: ThreadStoreError) {
    assert!(matches!(
        err,
        ThreadStoreError::Unsupported {
            operation: "paginated_threads"
        }
    ));
}

fn thread_metadata() -> ThreadPersistenceMetadata {
    ThreadPersistenceMetadata {
        cwd: Some(std::env::current_dir().expect("cwd")),
        model_provider: "test-provider".to_string(),
        memory_mode: ThreadMemoryMode::Enabled,
    }
}

fn user_message_item(message: &str) -> RolloutItem {
    RolloutItem::EventMsg(EventMsg::UserMessage(UserMessageEvent {
        client_id: None,
        message: message.to_string(),
        images: None,
        local_images: Vec::new(),
        text_elements: Vec::new(),
        ..Default::default()
    }))
}

async fn assert_rollout_contains_message(path: &std::path::Path, expected: &str) {
    let (items, _, _) = RolloutRecorder::load_rollout_items(path)
        .await
        .expect("load rollout items");
    assert!(items.iter().any(|item| {
        matches!(
            item,
            RolloutItem::EventMsg(EventMsg::UserMessage(event)) if event.message == expected
        )
    }));
}
