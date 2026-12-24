use super::*;
use crate::test_support::PathBufExt;
use crate::test_support::test_path_buf;
use codex_app_server_protocol::HookEventName;
use pretty_assertions::assert_eq;
use ratatui::style::Color;
use ratatui::style::Modifier;

#[test]
fn completed_hook_system_message_uses_dim_provenance_and_hides_context() {
    let cell = completed_hook_cell(
        HookEventName::SessionStart,
        HookRunStatus::Completed,
        vec![
            HookOutputEntry {
                kind: HookOutputEntryKind::Warning,
                text: "Heads up from the hook".to_string(),
            },
            HookOutputEntry {
                kind: HookOutputEntryKind::Context,
                text: "Private model-facing project instructions".to_string(),
            },
        ],
    );
    let lines = cell.display_lines(/*width*/ 80);
    let expected = vec!["↳ Hook · Heads up from the hook".to_string()];

    assert_eq!(line_texts(&lines), expected);
    assert_eq!(line_texts(&cell.transcript_lines(/*width*/ 80)), expected);
    assert_eq!(line_texts(&cell.raw_lines()), expected);
    assert!(lines[0].spans[0].style.add_modifier.contains(Modifier::DIM));
    assert_eq!(lines[0].spans[1].style, Style::default());
}

#[test]
fn completed_hook_with_only_context_is_quiet_on_every_tui_surface() {
    let cell = completed_hook_cell(
        HookEventName::SessionStart,
        HookRunStatus::Completed,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Context,
            text: "## Working Memory Recall\n\nSource: Codex compaction".to_string(),
        }],
    );

    assert!(cell.is_empty());
    assert!(cell.display_lines(/*width*/ 80).is_empty());
    assert!(cell.transcript_lines(/*width*/ 80).is_empty());
    assert!(cell.raw_lines().is_empty());
}

#[test]
fn running_hook_summary_uses_only_revealed_messages() {
    for (messages, expected) in [
        (vec![None], "Running hook"),
        (vec![Some("   ")], "Running hook"),
        (vec![None, None], "Running hooks"),
        (vec![Some("checking policy")], "checking policy"),
        (
            vec![Some("  checking policy  "), Some("checking policy")],
            "checking policy",
        ),
        (vec![Some("checking policy"), None], "Running hooks"),
        (vec![None, Some("checking policy")], "Running hooks"),
        (
            vec![Some("checking policy"), Some("scanning secrets")],
            "Running hooks",
        ),
    ] {
        let mut first = hook_run_summary("0");
        first.status_message = messages[0].map(str::to_string);
        let mut cell = HookCell::new_active(first);
        for (index, message) in messages.iter().enumerate().skip(1) {
            let mut run = hook_run_summary(&index.to_string());
            run.status_message = message.map(str::to_string);
            cell.start_run(run);
        }
        assert_eq!(cell.running_status_summary(), None);
        cell.reveal_running_runs_now_for_test();
        cell.advance_time(Instant::now());
        assert_eq!(cell.running_status_summary().as_deref(), Some(expected));

        // A new hook must not change the summary before its own reveal delay.
        let mut fast = hook_run_summary("fast");
        fast.status_message = Some("another message".to_string());
        cell.start_run(fast.clone());
        assert_eq!(cell.running_status_summary().as_deref(), Some(expected));
        fast.status = HookRunStatus::Completed;
        cell.complete_run(fast);
        assert_eq!(cell.running_status_summary().as_deref(), Some(expected));

        // Synchronous completion notifications arrive after the batch finishes.
        for index in 0..messages.len() {
            let mut completed = hook_run_summary(&index.to_string());
            completed.status = HookRunStatus::Completed;
            cell.complete_run(completed);
        }
        assert_eq!(cell.running_status_summary(), None);
    }
}

#[test]
fn completed_hook_non_context_entries_are_not_truncated() {
    for kind in [
        HookOutputEntryKind::Warning,
        HookOutputEntryKind::Stop,
        HookOutputEntryKind::Feedback,
        HookOutputEntryKind::Error,
    ] {
        let cell = completed_hook_cell(
            HookEventName::UserPromptSubmit,
            HookRunStatus::Stopped,
            vec![HookOutputEntry {
                kind,
                text: "first\nsecond\nthird\nfourth\nfifth".to_string(),
            }],
        );

        assert_eq!(
            line_texts(&cell.display_lines(/*width*/ 20)).join("\n"),
            "● Hook stopped\n  └ first\n    second\n    third\n    fourth\n    fifth",
            "expected {kind:?} output to remain complete",
        );
    }
}

#[test]
fn unsuccessful_hooks_use_bold_red_bullets_and_actionable_details() {
    for (status, expected_header) in [
        (HookRunStatus::Failed, "● Hook failed"),
        (HookRunStatus::Blocked, "● Blocked by hook"),
        (HookRunStatus::Stopped, "● Hook stopped"),
    ] {
        let detail = "Policy prevented this action.";
        let cell = completed_hook_cell(
            HookEventName::PreToolUse,
            status,
            vec![HookOutputEntry {
                kind: HookOutputEntryKind::Error,
                text: detail.to_string(),
            }],
        );
        let lines = cell.display_lines(/*width*/ 80);

        assert_eq!(
            line_texts(&lines),
            vec![expected_header.to_string(), format!("  └ {detail}")],
        );
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Red));
        assert!(
            lines[0].spans[0]
                .style
                .add_modifier
                .contains(Modifier::BOLD)
        );
    }
}

#[test]
fn completed_stop_hook_multiline_system_message_prefixes_first_line_only() {
    let cell = completed_hook_cell(
        HookEventName::Stop,
        HookRunStatus::Completed,
        vec![HookOutputEntry {
            kind: HookOutputEntryKind::Warning,
            text: "Heads up\nReview generated files".to_string(),
        }],
    );

    assert_eq!(
        line_texts(&cell.display_lines(/*width*/ 80)),
        vec![
            "↳ Hook · Heads up".to_string(),
            "    Review generated files".to_string(),
        ]
    );
}

fn completed_hook_cell(
    event_name: HookEventName,
    status: HookRunStatus,
    entries: Vec<HookOutputEntry>,
) -> HookCell {
    let mut run = hook_run_summary("hook-1");
    run.event_name = event_name;
    run.status = status;
    run.status_message = None;
    run.completed_at = Some(2);
    run.duration_ms = Some(1);
    run.entries = entries;
    HookCell::new_completed(run)
}

fn line_texts(lines: &[Line<'_>]) -> Vec<String> {
    lines.iter().map(line_text).collect()
}

fn line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>()
}

fn hook_run_summary(id: &str) -> HookRunSummary {
    HookRunSummary {
        id: id.to_string(),
        event_name: HookEventName::PostToolUse,
        handler_type: codex_app_server_protocol::HookHandlerType::Command,
        execution_mode: codex_app_server_protocol::HookExecutionMode::Sync,
        scope: codex_app_server_protocol::HookScope::Turn,
        source_path: test_path_buf("/tmp/hooks.json").abs(),
        source: codex_app_server_protocol::HookSource::User,
        display_order: 0,
        status: HookRunStatus::Running,
        status_message: Some("checking output policy".to_string()),
        started_at: 1,
        completed_at: None,
        duration_ms: None,
        entries: Vec::new(),
    }
}
