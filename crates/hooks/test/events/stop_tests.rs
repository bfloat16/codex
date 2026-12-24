use codex_protocol::protocol::HookEventName;
use codex_protocol::protocol::HookOutputEntry;
use codex_protocol::protocol::HookOutputEntryKind;
use codex_protocol::protocol::HookRunStatus;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;

use codex_protocol::items::HookPromptFragment;

use super::StopHandlerData;
use super::aggregate_results;
use super::parse_completed;
use crate::engine::ConfiguredHandler;
use crate::engine::HandlerRunResult;

#[test]
fn block_decision_with_reason_sets_continuation_prompt() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"decision":"block","reason":"retry with tests"}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        StopHandlerData {
            should_stop: false,
            stop_reason: None,
            should_block: true,
            block_reason: Some("retry with tests".to_string()),
            continuation_fragments: vec![HookPromptFragment {
                text: "retry with tests".to_string(),
                hook_run_id: parsed.completed.run.id.clone(),
            }],
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Blocked);
}

#[test]
fn block_decision_without_reason_is_invalid() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), r#"{"decision":"block"}"#, ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(parsed.data, StopHandlerData::default());
    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Error,
            text: "Stop hook returned decision:block without a non-empty reason".to_string(),
        }]
    );

    let async_handler = handler_with_async(/*async*/ true);
    let parsed = parse_completed(
        &async_handler,
        run_result(Some(0), r#"{"decision":"block"}"#, ""),
        Some("turn-1".to_string()),
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Completed);
    assert_eq!(parsed.completed.run.entries, Vec::new());
}

#[test]
fn continue_false_overrides_block_decision() {
    let parsed = parse_completed(
        &handler(),
        run_result(
            Some(0),
            r#"{"continue":false,"stopReason":"done","decision":"block","reason":"keep going"}"#,
            "",
        ),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        StopHandlerData {
            should_stop: true,
            stop_reason: Some("done".to_string()),
            should_block: false,
            block_reason: None,
            continuation_fragments: Vec::new(),
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Stopped);
}

#[test]
fn exit_code_two_uses_stderr_feedback_only() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(2), "ignored stdout", "retry with tests"),
        Some("turn-1".to_string()),
    );

    assert_eq!(
        parsed.data,
        StopHandlerData {
            should_stop: false,
            stop_reason: None,
            should_block: true,
            block_reason: Some("retry with tests".to_string()),
            continuation_fragments: vec![HookPromptFragment {
                text: "retry with tests".to_string(),
                hook_run_id: parsed.completed.run.id.clone(),
            }],
        }
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Blocked);
}

#[test]
fn exit_code_two_without_stderr_does_not_block() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(2), "", "   "),
        /*turn_id*/ None,
    );

    assert_eq!(parsed.data, StopHandlerData::default());
    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Error,
            text: "Stop hook exited with code 2 but did not write a continuation prompt to stderr"
                .to_string(),
        }]
    );
}

#[test]
fn block_decision_with_blank_reason_fails_instead_of_blocking() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), "{\"decision\":\"block\",\"reason\":\"   \"}", ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(parsed.data, StopHandlerData::default());
    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Error,
            text: "Stop hook returned decision:block without a non-empty reason".to_string(),
        }]
    );
}

#[test]
fn invalid_stdout_fails_instead_of_silently_nooping() {
    let parsed = parse_completed(
        &handler(),
        run_result(Some(0), "not json", ""),
        Some("turn-1".to_string()),
    );

    assert_eq!(parsed.data, StopHandlerData::default());
    assert_eq!(parsed.completed.run.status, HookRunStatus::Failed);
    assert_eq!(
        parsed.completed.run.entries,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Error,
            text: "hook returned invalid stop hook JSON output".to_string(),
        }]
    );

    let async_handler = handler_with_async(/*async*/ true);
    let parsed = parse_completed(
        &async_handler,
        run_result(Some(0), "not json", ""),
        Some("turn-1".to_string()),
    );
    assert_eq!(parsed.completed.run.status, HookRunStatus::Completed);
    assert_eq!(parsed.completed.run.entries, Vec::new());
}

#[test]
fn aggregate_results_concatenates_blocking_reasons_in_declaration_order() {
    let aggregate = aggregate_results([
        &StopHandlerData {
            should_stop: false,
            stop_reason: None,
            should_block: true,
            block_reason: Some("first".to_string()),
            continuation_fragments: vec![HookPromptFragment::from_single_hook("first", "run-1")],
        },
        &StopHandlerData {
            should_stop: false,
            stop_reason: None,
            should_block: true,
            block_reason: Some("second".to_string()),
            continuation_fragments: vec![HookPromptFragment::from_single_hook("second", "run-2")],
        },
    ]);

    assert_eq!(
        aggregate,
        StopHandlerData {
            should_stop: false,
            stop_reason: None,
            should_block: true,
            block_reason: Some("first\n\nsecond".to_string()),
            continuation_fragments: vec![
                HookPromptFragment::from_single_hook("first", "run-1"),
                HookPromptFragment::from_single_hook("second", "run-2"),
            ],
        }
    );
}

fn handler() -> ConfiguredHandler {
    handler_with_async(/*async*/ false)
}

fn handler_with_async(r#async: bool) -> ConfiguredHandler {
    ConfiguredHandler {
        builtin: false,
        event_name: HookEventName::Stop,
        matcher: None,
        timeout_sec: 600,
        status_message: None,
        additional_context_limit: Default::default(),
        source_path: test_path_buf("/tmp/hooks.json").abs().into(),
        source: codex_protocol::protocol::HookSource::User,
        display_order: 0,
        kind: crate::engine::ConfiguredHandlerKind::Command {
            command: "echo hook".to_string(),
            r#async,
            env: std::collections::HashMap::new(),
        },
    }
}

fn run_result(exit_code: Option<i32>, stdout: &str, stderr: &str) -> HandlerRunResult {
    HandlerRunResult {
        started_at: 1,
        completed_at: 2,
        duration_ms: 1,
        exit_code,
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
        error: None,
    }
}
