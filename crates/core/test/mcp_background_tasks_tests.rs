use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::McpTaskStatus;
use pretty_assertions::assert_eq;
use tempfile::tempdir;

use super::*;
use crate::session::NotificationPriority;
use crate::session::session::Session;
use crate::session::tests::make_session_and_context_with_rx;
use crate::state::ActiveTurn;

async fn register_source(session: &Session, task_id: &str) -> RegisteredMcpTask {
    session
        .services
        .mcp_background_tasks
        .register_running(
            task_id.to_string(),
            "docs".to_string(),
            "search".to_string(),
            /*arguments_preview*/ None,
        )
        .await
}

async fn watch_source() -> (
    Arc<Session>,
    async_channel::Receiver<Event>,
    RegisteredMcpTask,
) {
    let (session, _, rx) = make_session_and_context_with_rx().await;
    // Keep notifications available for inspection without starting a model turn.
    *session.active_turn.lock().await = Some(ActiveTurn::default());
    let source = register_source(&session, "source").await;
    session
        .start_monitor("watch", "source", "Indexing", /*timeout*/ None)
        .await
        .unwrap();
    (session, rx, source)
}

async fn next_task_update(rx: &async_channel::Receiver<Event>) -> McpTaskSnapshot {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let EventMsg::McpTaskUpdated(update) = rx.recv().await.unwrap().msg {
                return update.task;
            }
        }
    })
    .await
    .expect("MCP task update")
}

#[tokio::test]
async fn monitor_drains_progress_before_foreground_source_disappears() {
    let (session, rx, source) = watch_source().await;
    let initial = next_task_update(&rx).await;
    assert!(session.list_mcp_tasks().await.contains(&initial));
    assert!(initial.is_backgrounded);
    assert_eq!(initial.server, "codex-monitor");
    assert_eq!(initial.tool, "Indexing");
    assert_eq!(initial.task_id, "watch");
    assert!(!source.background_token.is_cancelled());

    let message = "indexing\r\nsecond line\n";
    session
        .record_mcp_task_progress("source", message.to_string(), Some(1.0), Some(2.0))
        .await;
    session
        .services
        .mcp_background_tasks
        .finish_foreground_call(
            "source",
            McpTaskStatus::Completed,
            /*result_preview*/ None,
            /*error*/ None,
        )
        .await;

    let progressed = next_task_update(&rx).await;
    assert_eq!(
        progressed,
        McpTaskSnapshot {
            progress: Some(1.0),
            total: Some(2.0),
            progress_message: Some(message.to_string()),
            ..initial
        }
    );
    let completed = next_task_update(&rx).await;
    assert_eq!(completed.status, McpTaskStatus::Completed);
    assert_eq!(session.list_mcp_tasks().await, vec![completed]);
    let notifications = session
        .input_queue
        .drain_background_notifications(NotificationPriority::Next)
        .await;
    let rendered = notifications
        .iter()
        .map(|event| serde_json::to_string(event).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(rendered.len(), 3);
    assert!(
        rendered
            .iter()
            .all(|event| event.contains("<task-id>watch</task-id>"))
    );
    assert!(rendered[0].contains("<monitor-event>indexing</monitor-event>"));
    assert!(rendered[1].contains("<monitor-event>second line</monitor-event>"));
    assert!(rendered[2].contains("<status>completed</status>"));
}

#[tokio::test]
async fn monitor_rejects_invalid_sources_and_stops_independently() {
    let (session, rx, source) = watch_source().await;
    let initial = next_task_update(&rx).await;
    for (id, target) in [
        ("bad", "missing"),
        ("bad", "bad"),
        ("nested", "watch"),
        ("watch", "source"),
    ] {
        assert!(
            session
                .start_monitor(id, target, "Invalid", /*timeout*/ None)
                .await
                .is_err()
        );
    }
    assert!(session.stop_mcp_task("watch").await);
    let stopped = next_task_update(&rx).await;
    assert_eq!(
        stopped,
        McpTaskSnapshot {
            status: McpTaskStatus::Killed,
            ended_at_ms: stopped.ended_at_ms,
            ..initial
        }
    );
    assert!(!source.abort_token.is_cancelled());
    session
        .start_monitor("other", "source", "Indexing", /*timeout*/ None)
        .await
        .unwrap();
    assert_eq!(next_task_update(&rx).await.task_id, "other");
    assert!(session.stop_mcp_task("source").await);
    assert_eq!(next_task_update(&rx).await.task_id, "source");
    let killed = next_task_update(&rx).await;
    assert_eq!(killed.task_id, "other");
    assert_eq!(killed.status, McpTaskStatus::Killed);
    assert!(
        session
            .start_monitor("late", "source", "Invalid", /*timeout*/ None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn monitor_timeout_does_not_cancel_source_and_shutdown_allows_new_turns() {
    let (session, rx, source) = watch_source().await;
    tokio::time::pause();
    next_task_update(&rx).await;
    session.services.mcp_background_tasks.stop_all_tasks().await;
    assert!(source.shutdown_token.is_cancelled());
    assert!(
        session
            .list_mcp_tasks()
            .await
            .iter()
            .all(|task| task.status == McpTaskStatus::Killed)
    );

    let new_source = register_source(&session, "new-source").await;
    session
        .start_monitor(
            "new-watch",
            "new-source",
            "Indexing",
            Some(Duration::from_secs(1)),
        )
        .await
        .unwrap();
    assert_eq!(next_task_update(&rx).await.task_id, "new-watch");
    let expired = next_task_update(&rx).await;
    assert_eq!(expired.status, McpTaskStatus::Failed);
    assert_eq!(expired.error.as_deref(), Some("MCP monitor timed out"));
    assert!(!new_source.abort_token.is_cancelled());
    assert!(!new_source.shutdown_token.is_cancelled());
    let notifications = session
        .input_queue
        .drain_background_notifications(NotificationPriority::Next)
        .await;
    assert_eq!(notifications.len(), 1);
}

#[tokio::test]
async fn interrupted_monitor_tracks_background_source_failure_without_waking() {
    let (session, rx, _) = watch_source().await;
    let manager = &session.services.mcp_background_tasks;
    manager.background_foreground_tasks().await;
    next_task_update(&rx).await;
    session.mark_interrupted();
    manager
        .complete_task(
            "source",
            McpTaskStatus::Failed,
            /*result_preview*/ None,
            Some("Disconnected".to_string()),
            /*output_file*/ None,
        )
        .await
        .unwrap();
    assert_eq!(next_task_update(&rx).await.status, McpTaskStatus::Failed);
    assert!(
        !session
            .input_queue
            .has_trigger_turn_background_notifications()
            .await
    );
}

#[tokio::test]
async fn registers_backgrounds_tracks_progress_and_completes_mcp_task() {
    let manager = McpBackgroundTaskManager::new();
    let _registered = manager
        .register_running(
            "call-1".to_string(),
            "docs".to_string(),
            "search".to_string(),
            Some(r#"{"q":"codex"}"#.to_string()),
        )
        .await;
    let initial = manager.list_tasks().await;
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0].status, McpTaskStatus::Running);
    assert!(!initial[0].is_backgrounded);

    let progressed = manager
        .record_progress("call-1", "50% indexed".to_string(), Some(50.0), Some(100.0))
        .await
        .expect("running task should accept progress");
    assert_eq!(progressed.progress, Some(50.0));
    assert_eq!(progressed.total, Some(100.0));
    assert_eq!(progressed.progress_message.as_deref(), Some("50% indexed"));

    let promoted = manager.background_foreground_tasks().await;
    assert_eq!(promoted.len(), 1);
    assert!(promoted[0].is_backgrounded);

    // Calling background_foreground_tasks again should not re-promote already backgrounded tasks.
    assert!(manager.background_foreground_tasks().await.is_empty());

    let dir = tempdir().expect("tempdir");
    let output_path = write_mcp_task_output(dir.path(), "sess-1", "call-1", "line 1\nline 2\n")
        .await
        .expect("write output file");
    let completed = manager
        .complete_task(
            "call-1",
            McpTaskStatus::Completed,
            Some("line 1\nline 2\n".to_string()),
            /*error*/ None,
            Some(output_path),
        )
        .await
        .expect("complete task");
    assert_eq!(completed.status, McpTaskStatus::Completed);

    let detail = manager
        .read_task("call-1", /*max_bytes*/ 4096)
        .await
        .expect("read task detail");
    assert_eq!(detail.output, "line 1\nline 2\n");
    assert!(!detail.truncated);
}

#[tokio::test]
async fn stop_task_cancels_token_and_marks_killed() {
    let manager = McpBackgroundTaskManager::new();
    let registered = manager
        .register_running(
            "call-stop".to_string(),
            "browser".to_string(),
            "scrape".to_string(),
            /*arguments_preview*/ None,
        )
        .await;
    assert!(!registered.abort_token.is_cancelled());

    let stopped = manager
        .stop_task("call-stop")
        .await
        .expect("running task should stop");
    assert_eq!(stopped.status, McpTaskStatus::Killed);
    assert!(registered.abort_token.is_cancelled());

    // Second stop returns None since it is no longer running.
    assert!(manager.stop_task("call-stop").await.is_none());
}

#[tokio::test]
async fn finish_foreground_call_removes_non_backgrounded_and_completes_raced_backgrounded() {
    let manager = McpBackgroundTaskManager::new();
    let _fg = manager
        .register_running(
            "fg-call".to_string(),
            "srv".to_string(),
            "fast".to_string(),
            /*arguments_preview*/ None,
        )
        .await;
    let fg_snap = manager
        .finish_foreground_call(
            "fg-call",
            McpTaskStatus::Completed,
            Some("ok".to_string()),
            /*error*/ None,
        )
        .await;
    assert!(fg_snap.is_none());
    assert!(manager.list_tasks().await.is_empty());

    let bg = manager
        .register_running(
            "bg-call".to_string(),
            "srv".to_string(),
            "slow".to_string(),
            /*arguments_preview*/ None,
        )
        .await;
    let promoted = manager.background_foreground_tasks().await;
    assert_eq!(promoted.len(), 1);
    assert!(bg.background_token.is_cancelled());

    let raced_snap = manager
        .finish_foreground_call(
            "bg-call",
            McpTaskStatus::Completed,
            Some("done".to_string()),
            /*error*/ None,
        )
        .await
        .expect("backgrounded task should transition to terminal");
    assert_eq!(raced_snap.status, McpTaskStatus::Completed);
    // Second terminal transition returns None to prevent duplicate notifications.
    assert!(
        manager
            .complete_task(
                "bg-call",
                McpTaskStatus::Failed,
                None,
                Some("x".to_string()),
                None
            )
            .await
            .is_none()
    );
}

#[tokio::test]
async fn read_file_tail_truncates_on_line_boundary_and_handles_utf8_and_zero() {
    let dir = tempdir().expect("tempdir");
    let path: PathBuf = dir.path().join("tail.output");
    let content = "alpha line\nbeta line\ngamma line\ndelta line\n";
    tokio::fs::write(&path, content).await.expect("write file");

    let (empty, total_zero, trunc_zero) = read_file_tail(&path, /*max_bytes*/ 0)
        .await
        .expect("read zero");
    assert_eq!(empty, "");
    assert_eq!(total_zero, content.len() as u64);
    assert!(trunc_zero);

    let (tail, total_bytes, truncated) = read_file_tail(&path, /*max_bytes*/ 24)
        .await
        .expect("read tail");
    assert_eq!(total_bytes, content.len() as u64);
    assert!(truncated);
    assert!(tail.ends_with("delta line\n"));
    assert!(!tail.contains("alpha line"));

    // Single-line multibyte UTF-8 truncation must not emit leading replacement char.
    let utf8_path = dir.path().join("utf8.output");
    let utf8_content = "你好世界测试数据".repeat(4);
    tokio::fs::write(&utf8_path, &utf8_content)
        .await
        .expect("write utf8");
    let (utf8_tail, _, utf8_trunc) = read_file_tail(&utf8_path, /*max_bytes*/ 10)
        .await
        .expect("read utf8 tail");
    assert!(utf8_trunc);
    assert!(!utf8_tail.contains('\u{FFFD}'));
    assert!(utf8_content.ends_with(&utf8_tail));
}
