use super::*;
use crate::history_cell::HistoryCell;
use codex_app_server_protocol::SubagentToolCallStatus;
use codex_app_server_protocol::SubagentToolKind;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::layout::Rect;
use std::time::Instant;

fn entry(
    id: &str,
    agent_type: &str,
    description: &str,
    status: SubagentToolCallStatus,
    is_background: bool,
) -> SubagentCallEntry {
    SubagentCallEntry {
        item_id: id.to_string(),
        tool: SubagentToolKind::Agent,
        agent_id: Some(format!("agent-{id}")),
        agent_type: agent_type.to_string(),
        description: description.to_string(),
        status,
        is_background,
        tool_use_count: 0,
        total_tokens: 0,
        duration_ms: 0,
        last_activity: None,
        recent_activities: Vec::new(),
        prompt: None,
        result_preview: None,
        error: None,
        started_at: Instant::now(),
        completed_at: None,
    }
}

fn render_cell_snapshot(cell: &SubagentCell, width: u16) -> String {
    render_lines_snapshot(cell.display_lines(width), width)
}

fn render_lines_snapshot(lines: Vec<Line<'static>>, width: u16) -> String {
    let height = lines.len().max(1) as u16;
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| {
            let area = Rect::new(0, 0, width, height);
            for (row, line) in lines.iter().enumerate() {
                let row_area = Rect::new(area.x, area.y + row as u16, area.width, 1);
                frame.render_widget(line.clone(), row_area);
            }
        })
        .expect("draw subagent cell");
    format!("{}", terminal.backend())
}

#[test]
fn single_subagent_running_foreground_snapshot() {
    let mut e = entry(
        "1",
        "Explore",
        "Find auth handlers",
        SubagentToolCallStatus::InProgress,
        /*is_background*/ false,
    );
    e.tool_use_count = 3;
    e.total_tokens = 12_400;
    e.last_activity = Some("Shell: rg -n \"oauth\" crates/".to_string());
    let cell = SubagentCell::new(
        e, /*animations_enabled*/ false, /*background_tasks_enabled*/ true,
    );
    assert_eq!(cell.tool_activity(), None);
    insta::assert_snapshot!(render_cell_snapshot(&cell, /*width*/ 90));
}

#[test]
fn single_subagent_completed_and_failed_snapshots() {
    let mut done = entry(
        "2",
        "Plan",
        "Design subagent refactor",
        SubagentToolCallStatus::Completed,
        /*is_background*/ false,
    );
    done.tool_use_count = 5;
    done.total_tokens = 18_200;
    done.duration_ms = 6_400;
    done.result_preview =
        Some("Proposed 3-stage plan covering core, protocol, and TUI.".to_string());
    let done_cell = SubagentCell::new(
        done, /*animations_enabled*/ false, /*background_tasks_enabled*/ true,
    );
    assert_eq!(
        done_cell.tool_activity(),
        Some(ToolActivity {
            call_count: 1,
            subagents: 1,
            ..ToolActivity::default()
        })
    );
    insta::assert_snapshot!(
        "single_subagent_completed",
        render_cell_snapshot(&done_cell, /*width*/ 90)
    );

    insta::assert_snapshot!(
        "single_subagent_completed_transcript",
        render_lines_snapshot(done_cell.transcript_lines(/*width*/ 60), /*width*/ 60)
    );

    let mut failed = entry(
        "3",
        "general-purpose",
        "Run migration check",
        SubagentToolCallStatus::Failed,
        /*is_background*/ false,
    );
    failed.error = Some("Worktree creation failed: dirty index".to_string());
    let failed_cell = SubagentCell::new(
        failed, /*animations_enabled*/ false, /*background_tasks_enabled*/ true,
    );
    insta::assert_snapshot!(
        "single_subagent_failed",
        render_cell_snapshot(&failed_cell, /*width*/ 90)
    );
}

#[test]
fn grouped_parallel_subagents_running_and_finished_snapshots() {
    let mut first = entry(
        "a",
        "Explore",
        "Audit core tools",
        SubagentToolCallStatus::InProgress,
        /*is_background*/ false,
    );
    first.tool_use_count = 4;
    first.total_tokens = 9_500;
    first.last_activity = Some("Shell: rg -n \"AgentTool\" crates/core".to_string());

    let mut second = entry(
        "b",
        "Plan",
        "Review TUI layout",
        SubagentToolCallStatus::Completed,
        /*is_background*/ false,
    );
    second.tool_use_count = 2;
    second.total_tokens = 4_100;
    second.duration_ms = 2_800;

    let mut cell = SubagentCell::new(
        first, /*animations_enabled*/ false, /*background_tasks_enabled*/ true,
    );
    assert!(cell.can_group_agent_call());
    cell.upsert_entry(second);
    insta::assert_snapshot!(
        "grouped_parallel_running",
        render_cell_snapshot(&cell, /*width*/ 90)
    );

    let mut first_done = entry(
        "a",
        "Explore",
        "Audit core tools",
        SubagentToolCallStatus::Completed,
        /*is_background*/ false,
    );
    first_done.tool_use_count = 6;
    first_done.total_tokens = 14_300;
    first_done.duration_ms = 5_100;
    cell.upsert_entry(first_done);
    assert!(!cell.has_running_entries());
    assert_eq!(cell.tool_activity(), None);
    insta::assert_snapshot!(
        "grouped_parallel_finished",
        render_cell_snapshot(&cell, /*width*/ 90)
    );
}

#[test]
fn grouped_background_agents_launched_snapshot() {
    let first = entry(
        "bg1",
        "Explore",
        "Scan protocol types",
        SubagentToolCallStatus::AsyncLaunched,
        /*is_background*/ true,
    );
    let second = entry(
        "bg2",
        "general-purpose",
        "Check docs",
        SubagentToolCallStatus::AsyncLaunched,
        /*is_background*/ true,
    );
    let mut cell = SubagentCell::new(
        first, /*animations_enabled*/ false, /*background_tasks_enabled*/ true,
    );
    cell.upsert_entry(second);
    insta::assert_snapshot!(render_cell_snapshot(&cell, /*width*/ 90));
}

#[test]
fn single_agent_launch_and_background_handoff() {
    let mut agent = entry(
        "a",
        "general-purpose",
        "Check   workspace\npaths",
        SubagentToolCallStatus::InProgress,
        /*is_background*/ false,
    );
    let mut cell = SubagentCell::new(
        agent.clone(),
        /*animations_enabled*/ false,
        /*background_tasks_enabled*/ true,
    );
    insta::assert_snapshot!(
        "agent_initializing",
        render_cell_snapshot(&cell, /*width*/ 60)
    );
    assert!(cell.mark_entry_backgrounded("a", "agent-a"));
    insta::assert_snapshot!(
        "agent_launching_in_background",
        render_cell_snapshot(&cell, /*width*/ 60)
    );
    agent.is_background = true;
    agent.status = SubagentToolCallStatus::AsyncLaunched;
    cell.upsert_entry(agent);
    assert!(!cell.has_running_entries());
    assert_eq!(cell.tool_activity(), None);
    insta::assert_snapshot!(
        "agent_backgrounded",
        render_cell_snapshot(&cell, /*width*/ 60)
    );
}

#[test]
fn interrupted_agent_preserves_recent_activity_without_repeating_token_updates() {
    let agent = entry(
        "a",
        "Explore",
        "Inspect files",
        SubagentToolCallStatus::InProgress,
        /*is_background*/ false,
    );
    let mut cell = SubagentCell::new(
        agent, /*animations_enabled*/ false, /*background_tasks_enabled*/ true,
    );
    for count in 1..=6 {
        assert!(cell.apply_progress(
            "a",
            "agent-a",
            count,
            i64::from(count) * 1000,
            Some(format!("Read: file{count}")),
            &[],
        ));
    }
    assert!(cell.apply_progress(
        "a",
        "agent-a",
        /*tool_use_count*/ 6,
        /*total_tokens*/ 7_000,
        Some("Read: file6".to_string()),
        &[],
    ));
    assert!(cell.apply_progress(
        "a",
        "agent-a",
        /*tool_use_count*/ 4,
        /*total_tokens*/ 4_000,
        Some("Read: file4".to_string()),
        &[],
    ));
    insta::assert_snapshot!(
        "agent_recent_activity",
        render_cell_snapshot(&cell, /*width*/ 60)
    );
    cell.mark_failed();
    assert!(!cell.has_running_entries());
    insta::assert_snapshot!(
        "agent_interrupted",
        render_cell_snapshot(&cell, /*width*/ 60)
    );
    insta::assert_snapshot!(
        "agent_interrupted_transcript",
        render_lines_snapshot(cell.transcript_lines(/*width*/ 60), /*width*/ 60)
    );
}

#[test]
fn grouped_matching_roles_show_progress_and_partial_success() {
    let mut first = entry(
        "a",
        "Explore",
        "Inspect core",
        SubagentToolCallStatus::InProgress,
        /*is_background*/ false,
    );
    first.prompt = Some("Inspect the core task driver".to_string());
    first.tool_use_count = 1;
    first.last_activity = Some("Read: task.rs".to_string());
    let mut second = entry(
        "b",
        "Explore",
        "Check UI",
        SubagentToolCallStatus::InProgress,
        /*is_background*/ false,
    );
    let mut cell = SubagentCell::new(
        first.clone(),
        /*animations_enabled*/ false,
        /*background_tasks_enabled*/ false,
    );
    cell.upsert_entry(second.clone());
    insta::assert_snapshot!(
        "grouped_same_role_running",
        render_cell_snapshot(&cell, /*width*/ 42)
    );
    first.status = SubagentToolCallStatus::Completed;
    first.duration_ms = 700;
    first.result_preview = Some("Located worker.\nNo further changes.".to_string());
    second.status = SubagentToolCallStatus::Failed;
    second.error = Some("Could not open workspace".to_string());
    second.result_preview = Some("Found configuration".to_string());
    cell.upsert_entry(first);
    cell.upsert_entry(second);
    insta::assert_snapshot!(
        "grouped_partial_success",
        render_cell_snapshot(&cell, /*width*/ 42)
    );
    insta::assert_snapshot!(
        "grouped_partial_success_transcript",
        render_lines_snapshot(cell.transcript_lines(/*width*/ 42), /*width*/ 42)
    );
}

#[test]
fn mixed_group_keeps_launch_separate_from_interrupted_work() {
    let mut cell = SubagentCell::new(
        entry(
            "a",
            "Explore",
            "Review changes",
            SubagentToolCallStatus::InProgress,
            /*is_background*/ false,
        ),
        /*animations_enabled*/ false,
        /*background_tasks_enabled*/ true,
    );
    cell.upsert_entry(entry(
        "b",
        "Plan",
        "Check docs",
        SubagentToolCallStatus::AsyncLaunched,
        /*is_background*/ true,
    ));
    cell.mark_failed();
    insta::assert_snapshot!(render_cell_snapshot(&cell, /*width*/ 60));
}

#[test]
fn compact_formatters_cover_ranges() {
    assert_eq!(format_compact_tokens(950), "950");
    assert_eq!(format_compact_tokens(12_400), "12.4k");
    assert_eq!(format_compact_tokens(1_250_000), "1.2M");
    assert_eq!(format_compact_duration_ms(420), "420ms");
    assert_eq!(format_compact_duration_ms(4_300), "4.3s");
    assert_eq!(format_compact_duration_ms(72_000), "1m 12s");
}
