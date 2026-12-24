use super::*;
use crate::test_support::PathBufExt;
use crate::test_support::test_path_buf;
use codex_app_server_protocol::AskForApproval;
use codex_app_server_protocol::CommandExecutionRequestApprovalParams;
use codex_app_server_protocol::HookCompletedNotification;
use codex_app_server_protocol::HookEventName as AppServerHookEventName;
use codex_app_server_protocol::HookExecutionMode as AppServerHookExecutionMode;
use codex_app_server_protocol::HookHandlerType as AppServerHookHandlerType;
use codex_app_server_protocol::HookOutputEntry as AppServerHookOutputEntry;
use codex_app_server_protocol::HookOutputEntryKind as AppServerHookOutputEntryKind;
use codex_app_server_protocol::HookRunStatus as AppServerHookRunStatus;
use codex_app_server_protocol::HookRunSummary as AppServerHookRunSummary;
use codex_app_server_protocol::HookScope as AppServerHookScope;
use codex_app_server_protocol::HookStartedNotification;
use codex_app_server_protocol::McpToolCallProgressNotification;
use codex_app_server_protocol::RequestId as AppServerRequestId;
use codex_app_server_protocol::ThreadRealtimeAudioChunk;
use codex_app_server_protocol::ThreadRealtimeOutputAudioDeltaNotification;
use codex_app_server_protocol::TurnCompletedNotification;
use codex_app_server_protocol::TurnStartedNotification;
use codex_config::types::ApprovalsReviewer;
use codex_protocol::models::PermissionProfile;
use pretty_assertions::assert_eq;
use std::path::PathBuf;

fn test_thread_session(thread_id: ThreadId, cwd: PathBuf) -> ThreadSessionState {
    ThreadSessionState {
        thread_id,
        forked_from_id: None,
        fork_parent_title: None,
        thread_name: None,
        model: "gpt-test".to_string(),
        model_provider_id: "test-provider".to_string(),
        service_tier: None,
        approval_policy: AskForApproval::Never,
        approvals_reviewer: ApprovalsReviewer::User,
        permission_profile: PermissionProfile::read_only(),
        active_permission_profile: None,
        cwd: cwd.abs(),
        runtime_workspace_roots: Vec::new(),
        instruction_source_paths: Vec::new(),
        reasoning_effort: None,
        collaboration_mode: None,
        personality: None,
        message_history: None,
        network_proxy: None,
        rollout_path: Some(PathBuf::new()),
    }
}

fn test_turn(turn_id: &str, status: TurnStatus, items: Vec<ThreadItem>) -> Turn {
    Turn {
        id: turn_id.to_string(),
        items_view: codex_app_server_protocol::TurnItemsView::Full,
        items,
        status,
        error: None,
        started_at: None,
        completed_at: None,
        duration_ms: None,
    }
}

fn turn_started_notification(thread_id: ThreadId, turn_id: &str) -> ServerNotification {
    ServerNotification::TurnStarted(TurnStartedNotification {
        thread_id: thread_id.to_string(),
        turn: Turn {
            started_at: Some(0),
            ..test_turn(turn_id, TurnStatus::InProgress, Vec::new())
        },
    })
}

fn turn_completed_notification(
    thread_id: ThreadId,
    turn_id: &str,
    status: TurnStatus,
) -> ServerNotification {
    ServerNotification::TurnCompleted(TurnCompletedNotification {
        thread_id: thread_id.to_string(),
        turn: Turn {
            completed_at: Some(0),
            duration_ms: Some(1),
            ..test_turn(turn_id, status, Vec::new())
        },
    })
}

fn hook_started_notification(thread_id: ThreadId, turn_id: &str) -> ServerNotification {
    ServerNotification::HookStarted(HookStartedNotification {
        thread_id: thread_id.to_string(),
        turn_id: Some(turn_id.to_string()),
        run: AppServerHookRunSummary {
            id: "user-prompt-submit:0:/tmp/hooks.json".to_string(),
            event_name: AppServerHookEventName::UserPromptSubmit,
            handler_type: AppServerHookHandlerType::Command,
            execution_mode: AppServerHookExecutionMode::Sync,
            scope: AppServerHookScope::Turn,
            source_path: test_path_buf("/tmp/hooks.json").abs(),
            source: codex_app_server_protocol::HookSource::User,
            display_order: 0,
            status: AppServerHookRunStatus::Running,
            status_message: Some("checking go-workflow input policy".to_string()),
            started_at: 1,
            completed_at: None,
            duration_ms: None,
            entries: Vec::new(),
        },
    })
}

fn hook_completed_notification(thread_id: ThreadId, turn_id: &str) -> ServerNotification {
    ServerNotification::HookCompleted(HookCompletedNotification {
        thread_id: thread_id.to_string(),
        turn_id: Some(turn_id.to_string()),
        run: AppServerHookRunSummary {
            id: "user-prompt-submit:0:/tmp/hooks.json".to_string(),
            event_name: AppServerHookEventName::UserPromptSubmit,
            handler_type: AppServerHookHandlerType::Command,
            execution_mode: AppServerHookExecutionMode::Sync,
            scope: AppServerHookScope::Turn,
            source_path: test_path_buf("/tmp/hooks.json").abs(),
            source: codex_app_server_protocol::HookSource::User,
            display_order: 0,
            status: AppServerHookRunStatus::Stopped,
            status_message: Some("checking go-workflow input policy".to_string()),
            started_at: 1,
            completed_at: Some(11),
            duration_ms: Some(10),
            entries: vec![
                AppServerHookOutputEntry {
                    kind: AppServerHookOutputEntryKind::Warning,
                    text: "go-workflow must start from PlanMode".to_string(),
                },
                AppServerHookOutputEntry {
                    kind: AppServerHookOutputEntryKind::Stop,
                    text: "prompt blocked".to_string(),
                },
            ],
        },
    })
}

fn exec_approval_request(
    thread_id: ThreadId,
    turn_id: &str,
    item_id: &str,
    approval_id: Option<&str>,
) -> ServerRequest {
    ServerRequest::CommandExecutionRequestApproval {
        request_id: AppServerRequestId::Integer(1),
        params: CommandExecutionRequestApprovalParams {
            kind: Default::default(),
            thread_id: thread_id.to_string(),
            turn_id: turn_id.to_string(),
            item_id: item_id.to_string(),
            started_at_ms: 0,
            approval_id: approval_id.map(str::to_string),
            environment_id: None,
            reason: Some("needs approval".to_string()),
            network_approval_context: None,
            command: Some("echo hello".to_string()),
            cwd: Some(test_path_buf("/tmp/project").abs().into()),
            command_actions: None,
            additional_permissions: None,
            proposed_execpolicy_amendment: None,
            proposed_network_policy_amendments: None,
            available_decisions: None,
        },
    }
}

#[test]
fn thread_event_store_tracks_active_turn_lifecycle() {
    let mut store = ThreadEventStore::new(/*capacity*/ 8);
    assert_eq!(store.active_turn_id(), None);

    let thread_id = ThreadId::new();
    store.push_notification(turn_started_notification(thread_id, "turn-1"));
    assert_eq!(store.active_turn_id(), Some("turn-1"));

    store.push_notification(turn_completed_notification(
        thread_id,
        "turn-2",
        TurnStatus::Completed,
    ));
    assert_eq!(store.active_turn_id(), Some("turn-1"));

    store.push_notification(turn_completed_notification(
        thread_id,
        "turn-1",
        TurnStatus::Interrupted,
    ));
    assert_eq!(store.active_turn_id(), None);
}

#[test]
fn thread_event_store_preserves_recap_progress_across_replay() {
    let thread_id = ThreadId::new();
    let mut store = ThreadEventStore::new(/*capacity*/ 8);
    store.set_turns(vec![
        test_turn("turn-1", TurnStatus::Completed, Vec::new()),
        test_turn("turn-2", TurnStatus::Failed, Vec::new()),
    ]);
    store.push_notification(turn_completed_notification(
        thread_id,
        "turn-3",
        TurnStatus::Completed,
    ));
    store.push_notification(turn_completed_notification(
        thread_id,
        "turn-4",
        TurnStatus::Interrupted,
    ));
    store.merge_recap_progress(recap::RecapProgress {
        completed_turns: 2,
        last_recapped_turn_count: Some(2),
    });

    assert_eq!(
        store.recap_progress(),
        recap::RecapProgress {
            completed_turns: 2,
            last_recapped_turn_count: Some(2),
        }
    );
}

#[test]
fn thread_event_store_restores_active_turn_from_snapshot_turns() {
    let thread_id = ThreadId::new();
    let session = test_thread_session(thread_id, test_path_buf("/tmp/project"));
    let turns = vec![
        test_turn("turn-1", TurnStatus::Completed, Vec::new()),
        test_turn("turn-2", TurnStatus::InProgress, Vec::new()),
    ];

    let store =
        ThreadEventStore::new_with_session(/*capacity*/ 8, session.clone(), turns.clone());
    assert_eq!(store.active_turn_id(), Some("turn-2"));

    let mut refreshed_store = ThreadEventStore::new(/*capacity*/ 8);
    refreshed_store.set_session(session, turns);
    assert_eq!(refreshed_store.active_turn_id(), Some("turn-2"));
}

#[test]
fn thread_event_store_clear_active_turn_id_resets_cached_turn() {
    let mut store = ThreadEventStore::new(/*capacity*/ 8);
    let thread_id = ThreadId::new();
    store.push_notification(turn_started_notification(thread_id, "turn-1"));

    store.clear_active_turn_id();

    assert_eq!(store.active_turn_id(), None);
}

#[test]
fn thread_event_store_skips_large_replay_irrelevant_notifications() {
    let thread_id = ThreadId::new();
    let mut store = ThreadEventStore::new(/*capacity*/ 2);
    store.push_notification(turn_started_notification(thread_id, "turn-1"));
    store.push_request(exec_approval_request(
        thread_id,
        "turn-1",
        "command-approval",
        /*approval_id*/ None,
    ));
    let large_payload = "x".repeat(1024 * 1024);

    for _ in 0..32 {
        store.push_notification_ref(&ServerNotification::McpToolCallProgress(
            McpToolCallProgressNotification {
                thread_id: thread_id.to_string(),
                turn_id: "turn-1".to_string(),
                item_id: "mcp-1".to_string(),
                message: large_payload.clone(),
            },
        ));
        store.push_notification_ref(&ServerNotification::ThreadRealtimeOutputAudioDelta(
            ThreadRealtimeOutputAudioDeltaNotification {
                thread_id: thread_id.to_string(),
                audio: ThreadRealtimeAudioChunk {
                    data: large_payload.clone(),
                    sample_rate: 24_000,
                    num_channels: 1,
                    samples_per_channel: None,
                    item_id: None,
                },
            },
        ));
    }

    assert_eq!(store.buffer.len(), 2);
    assert!(store.has_pending_thread_approvals());
    assert_eq!(store.active_turn_id(), Some("turn-1"));
}

#[test]
fn thread_event_store_rebase_preserves_resolved_request_state() {
    let thread_id = ThreadId::new();
    let mut store = ThreadEventStore::new(/*capacity*/ 8);
    store.push_request(exec_approval_request(
        thread_id,
        "turn-approval",
        "call-approval",
        /*approval_id*/ None,
    ));
    store.push_notification(ServerNotification::ServerRequestResolved(
        codex_app_server_protocol::ServerRequestResolvedNotification {
            request_id: AppServerRequestId::Integer(1),
            thread_id: thread_id.to_string(),
        },
    ));

    store.rebase_buffer_after_session_refresh();

    let snapshot = store.snapshot();
    assert!(snapshot.events.is_empty());
    assert_eq!(store.has_pending_thread_approvals(), false);
}

#[test]
fn refresh_retains_live_questions_without_replaying_their_text() {
    let mut expected = serde_json::json!({
        "method": "item/completed", "params": {
            "threadId": "thread", "turnId": "turn", "completedAtMs": 0,
            "item": {
                "type": "agentMessage", "id": "question", "text": "already in the snapshot",
                "phase": null, "memoryCitation": null, "delivery": null,
                "questions": [{"title": "Which way?", "options": null}]
            }
        }
    });
    let mut store = ThreadEventStore::new(/*capacity*/ 8);
    store.push_notification(serde_json::from_value(expected.clone()).unwrap());
    store.rebase_buffer_after_session_refresh();
    expected["params"]["item"]["text"] = serde_json::json!("");
    let ThreadBufferedEvent::Notification(actual) = &store.snapshot().events[0] else {
        panic!("missing live question");
    };
    assert_eq!(serde_json::to_value(actual).unwrap(), expected);
}

#[test]
fn thread_event_store_rebase_preserves_hook_notifications() {
    let thread_id = ThreadId::new();
    let mut store = ThreadEventStore::new(/*capacity*/ 8);
    store.push_notification(hook_started_notification(thread_id, "turn-hook"));
    store.push_notification(hook_completed_notification(thread_id, "turn-hook"));

    store.rebase_buffer_after_session_refresh();

    let snapshot = store.snapshot();
    let hook_notifications = snapshot
        .events
        .into_iter()
        .map(|event| match event {
            ThreadBufferedEvent::Notification(notification) => {
                serde_json::to_value(notification).expect("hook notification should serialize")
            }
            other => panic!("expected buffered hook notification, saw: {other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        hook_notifications,
        vec![
            serde_json::to_value(hook_started_notification(thread_id, "turn-hook"))
                .expect("hook notification should serialize"),
            serde_json::to_value(hook_completed_notification(thread_id, "turn-hook"))
                .expect("hook notification should serialize"),
        ]
    );
}

#[test]
fn thread_event_store_rebase_preserves_mcp_startup_notifications() {
    let thread_id = ThreadId::new();
    let notification = ServerNotification::McpServerStatusUpdated(
        codex_app_server_protocol::McpServerStatusUpdatedNotification {
            thread_id: Some(thread_id.to_string()),
            name: "sentry".to_string(),
            status: codex_app_server_protocol::McpServerStartupState::Failed,
            error: Some("sentry is not logged in".to_string()),
            failure_reason: None,
        },
    );
    let mut store = ThreadEventStore::new(/*capacity*/ 8);
    store.push_notification_ref(&notification);

    store.rebase_buffer_after_session_refresh();

    let snapshot = store.snapshot();
    let actual = match snapshot.events.as_slice() {
        [ThreadBufferedEvent::Notification(actual)] => actual,
        other => panic!("expected one buffered MCP notification, saw: {other:?}"),
    };
    assert_eq!(
        serde_json::to_value(actual).expect("MCP notification should serialize"),
        serde_json::to_value(notification).expect("MCP notification should serialize"),
    );
}

#[test]
fn thread_event_store_truncates_before_reverted_turn() {
    let mut store = ThreadEventStore::new(/*capacity*/ 8);
    store.set_turns(vec![
        Turn {
            id: "turn-1".to_string(),
            items: Vec::new(),
            items_view: codex_app_server_protocol::TurnItemsView::Full,
            status: TurnStatus::Completed,
            error: None,
            started_at: None,
            completed_at: None,
            duration_ms: None,
        },
        Turn {
            id: "turn-compact".to_string(),
            items: Vec::new(),
            items_view: codex_app_server_protocol::TurnItemsView::Full,
            status: TurnStatus::Failed,
            error: None,
            started_at: None,
            completed_at: None,
            duration_ms: None,
        },
    ]);
    store.active_turn_id = Some("turn-compact".to_string());
    store.pending_interrupt_turn_id = Some("turn-compact".to_string());

    assert!(store.truncate_before_turn("turn-compact"));
    assert_eq!(
        store.turns,
        vec![Turn {
            id: "turn-1".to_string(),
            items: Vec::new(),
            items_view: codex_app_server_protocol::TurnItemsView::Full,
            status: TurnStatus::Completed,
            error: None,
            started_at: None,
            completed_at: None,
            duration_ms: None,
        }]
    );
    assert_eq!(store.latest_turn_id.as_deref(), Some("turn-1"));
    assert_eq!(store.active_turn_id, None);
    assert_eq!(store.pending_interrupt_turn_id, None);
}

#[test]
fn thread_event_store_truncates_output_free_turn_in_buffer_only() {
    let thread_id = ThreadId::new();
    let mut store = ThreadEventStore::new(/*capacity*/ 8);
    store.push_notification(turn_started_notification(thread_id, "live-turn"));
    store.pending_interrupt_turn_id = Some("live-turn".to_string());
    assert!(!store.truncate_before_turn("live-turn"));
    assert_eq!(
        (
            store.latest_turn_id,
            store.active_turn_id,
            store.pending_interrupt_turn_id
        ),
        (None, None, None)
    );
    assert!(store.buffer.is_empty());
}

#[test]
fn thread_event_store_removes_reverted_turns_from_partial_history() {
    let turn = |id: &str| Turn {
        id: id.to_string(),
        items: Vec::new(),
        items_view: codex_app_server_protocol::TurnItemsView::Full,
        status: TurnStatus::Completed,
        error: None,
        started_at: None,
        completed_at: None,
        duration_ms: None,
    };
    let retained = turn("turn-1");
    let mut store = ThreadEventStore::new(/*capacity*/ 8);
    store.set_turns(vec![retained.clone(), turn("turn-3")]);
    store.active_turn_id = Some("turn-3".to_string());
    store.pending_interrupt_turn_id = Some("turn-3".to_string());
    store.buffered_agent_message_delta_bytes = 512;

    assert!(!store.remove_reverted_turns("turn-2", &["turn-2".to_string(), "turn-3".to_string()],));
    assert_eq!(store.turns, vec![retained]);
    assert_eq!(store.latest_turn_id.as_deref(), Some("turn-1"));
    assert_eq!(store.active_turn_id, None);
    assert_eq!(store.pending_interrupt_turn_id, None);
    assert_eq!(store.buffered_agent_message_delta_bytes, 0);
}
