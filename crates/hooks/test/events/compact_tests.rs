use codex_protocol::ThreadId;
use codex_protocol::protocol::HookEventName;
use codex_protocol::protocol::HookOutputEntry;
use codex_protocol::protocol::HookOutputEntryKind;
use codex_protocol::protocol::HookRunStatus;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::parse_post_completed;
use super::parse_pre_completed;
use super::post_command_input_json;
use super::pre_command_input_json;
use crate::engine::ConfiguredHandler;
use crate::engine::HandlerRunResult;

#[test]
fn pre_compact_input_includes_lifecycle_metadata() {
    let request = pre_request();
    let input_json = pre_command_input_json(&request).expect("serialize command input");
    let input: serde_json::Value = serde_json::from_str(&input_json).expect("parse command input");

    assert_eq!(
        input,
        json!({
            "session_id": pre_request().session_id.to_string(),
            "turn_id": "turn-1",
            "transcript_path": null,
            "cwd": test_path_buf("/tmp").display().to_string(),
            "hook_event_name": "PreCompact",
            "model": "gpt-test",
            "trigger": "manual",
        })
    );
}

#[test]
fn post_compact_input_includes_lifecycle_metadata() {
    let request = post_request();
    let input_json = post_command_input_json(&request).expect("serialize command input");
    let input: serde_json::Value = serde_json::from_str(&input_json).expect("parse command input");

    assert_eq!(
        input,
        json!({
            "session_id": post_request().session_id.to_string(),
            "turn_id": "turn-1",
            "transcript_path": null,
            "cwd": test_path_buf("/tmp").display().to_string(),
            "hook_event_name": "PostCompact",
            "model": "gpt-test",
            "trigger": "manual",
        })
    );
}

#[test]
fn block_decision_is_not_supported_for_pre_compact() {
    let parsed = parse_pre_completed(
        &handler(HookEventName::PreCompact),
        run_result(
            Some(0),
            r#"{"decision":"block","reason":"policy blocked compaction"}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Error,
            text: "hook returned invalid PreCompact hook JSON output".to_string(),
        }]
    );
}

#[test]
fn continue_false_stops_before_compaction() {
    let parsed = parse_pre_completed(
        &handler(HookEventName::PreCompact),
        run_result(Some(0), r#"{"continue":false,"stopReason":"nope"}"#, ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(parsed.completed.run.status, HookRunStatus::Stopped);
    assert_eq!(parsed.data.should_stop, true);
    assert_eq!(parsed.data.stop_reason, Some("nope".to_string()));
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Stop,
            text: "nope".to_string(),
        }]
    );
}

#[test]
fn post_compact_continue_false_stops_after_compaction() {
    let parsed = parse_post_completed(
        &handler(HookEventName::PostCompact),
        run_result(
            Some(0),
            r#"{"continue":false,"stopReason":"pause after compact"}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(parsed.completed.run.status, HookRunStatus::Stopped);
    assert_eq!(parsed.data.should_stop, true);
    assert_eq!(
        parsed.data.stop_reason,
        Some("pause after compact".to_string())
    );
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Stop,
            text: "pause after compact".to_string(),
        }]
    );
}

#[test]
fn pre_compact_ignores_plain_stdout() {
    let parsed = parse_pre_completed(
        &handler(HookEventName::PreCompact),
        run_result(Some(0), "checking compact policy\n", ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(parsed.completed.run.status, HookRunStatus::Completed);
    assert_eq!(parsed.completed.run.entries, Vec::new());
}

#[test]
fn post_compact_ignores_plain_stdout() {
    let parsed = parse_post_completed(
        &handler(HookEventName::PostCompact),
        run_result(Some(0), "logged compact summary\n", ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(parsed.completed.run.status, HookRunStatus::Completed);
    assert_eq!(parsed.completed.run.entries, Vec::new());
}

fn pre_request() -> super::PreCompactRequest {
    super::PreCompactRequest {
        session_id: ThreadId::from_string("00000000-0000-4000-8000-000000000001")
            .expect("valid thread id"),
        turn_id: "turn-1".to_string(),
        subagent: None,
        cwd: test_path_buf("/tmp").abs(),
        transcript_path: None,
        model: "gpt-test".to_string(),
        trigger: "manual".to_string(),
    }
}

fn post_request() -> super::PostCompactRequest {
    super::PostCompactRequest {
        session_id: ThreadId::from_string("00000000-0000-4000-8000-000000000002")
            .expect("valid thread id"),
        turn_id: "turn-1".to_string(),
        subagent: None,
        cwd: test_path_buf("/tmp").abs(),
        transcript_path: None,
        model: "gpt-test".to_string(),
        trigger: "manual".to_string(),
    }
}

fn handler(event_name: HookEventName) -> ConfiguredHandler {
    ConfiguredHandler {
        builtin: false,
        event_name,
        matcher: None,
        timeout_sec: 5,
        status_message: Some("running compact hook".to_string()),
        additional_context_limit: Default::default(),
        source_path: test_path_buf("/tmp/hooks.json").abs().into(),
        source: codex_protocol::protocol::HookSource::User,
        display_order: 0,
        kind: crate::engine::ConfiguredHandlerKind::Command {
            command: "python3 compact_hook.py".to_string(),
            r#async: false,
            env: std::collections::HashMap::new(),
        },
    }
}

fn run_result(exit_code: Option<i32>, stdout: &str, stderr: &str) -> HandlerRunResult {
    HandlerRunResult {
        started_at: 1_700_000_000,
        completed_at: 1_700_000_001,
        duration_ms: 12,
        exit_code,
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
        error: None,
    }
}
