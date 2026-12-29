use codex_app_server_protocol::McpTask;
use codex_app_server_protocol::McpTaskStatus;
use codex_app_server_protocol::SubagentTask;
use codex_app_server_protocol::SubagentTaskStatus;
use codex_app_server_protocol::SubagentTranscriptEntry;
use codex_app_server_protocol::ThreadBackgroundTerminal;
use codex_utils_path_uri::LegacyAppPathString;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tokio::sync::mpsc::unbounded_channel;

use super::TasksView;
use super::TasksViewTab;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::BottomPaneView;
use crate::render::renderable::Renderable;

fn sample_shell(pid: &str) -> ThreadBackgroundTerminal {
    ThreadBackgroundTerminal {
        item_id: format!("call-{pid}"),
        process_id: pid.to_string(),
        command: "cargo watch -x test".to_string(),
        cwd: LegacyAppPathString::from_string("/repo"),
        output_file: Some(format!("/tmp/proc-{pid}.output")),
        started_at_ms: None,
        ended_at_ms: None,
        exit_code: None,
        monitor_description: None,
        is_backgrounded: Some(true),
        os_pid: None,
        cpu_percent: None,
        rss_kb: None,
    }
}

fn sample_agent(id: &str, status: SubagentTaskStatus) -> SubagentTask {
    SubagentTask {
        agent_id: id.to_string(),
        tool_call_id: format!("call-{id}"),
        agent_type: "Explore".to_string(),
        name: Some("researcher".to_string()),
        description: "Scan TUI modules".to_string(),
        prompt: "Scan all TUI modules".to_string(),
        model: Some("gpt-5".to_string()),
        status,
        is_backgrounded: true,
        started_at_ms: 2_000,
        // Freeze elapsed time independently of the state under test.
        ended_at_ms: Some(74_000),
        tool_use_count: 4,
        total_tokens: 1_500,
        last_activity: Some("Read chatwidget.rs".to_string()),
        recent_activities: vec!["Read chatwidget.rs".to_string()],
        result_preview: None,
        error: None,
        worktree_path: None,
        worktree_branch: None,
        output_file: None,
    }
}

fn sample_mcp(id: &str, status: McpTaskStatus) -> McpTask {
    McpTask {
        task_id: id.to_string(),
        server: "docs".to_string(),
        tool: "deep_search".to_string(),
        arguments_preview: Some(r#"{"q":"codex"}"#.to_string()),
        status,
        is_backgrounded: true,
        started_at_ms: 3_000,
        ended_at_ms: Some(7_600),
        progress: Some(40.0),
        total: Some(100.0),
        progress_message: Some("40% indexed".to_string()),
        result_preview: None,
        error: None,
        output_file: None,
    }
}

fn render_view_text(view: &TasksView, width: u16, height: u16) -> String {
    let area = Rect::new(/*x*/ 0, /*y*/ 0, width, height);
    let mut buf = Buffer::empty(area);
    view.render(area, &mut buf);
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_string()
}

#[test]
fn unified_list_renders_shells_agents_and_mcp_and_dispatches_stop_and_inspect() {
    let (tx, mut rx) = unbounded_channel();
    let mut view = TasksView::new(
        vec![sample_shell("101")],
        vec![sample_agent("ag-1", SubagentTaskStatus::Running)],
        vec![sample_mcp("mcp-1", McpTaskStatus::Running)],
        TasksViewTab::All,
        AppEventSender::new(tx),
    );

    // Stop first row (shell 101).
    view.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::TerminateBackgroundTerminal { process_id }) if process_id == "101"
    ));

    // Move to MCP row, inspect detail, then stop it.
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::ReadMcpTaskDetail { task_id }) if task_id == "mcp-1"
    ));
    insta::assert_snapshot!(
        "tasks_mcp_detail",
        render_view_text(&view, /*width*/ 80, /*height*/ 18)
    );

    view.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::StopMcpTask { task_id }) if task_id == "mcp-1"
    ));

    view.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::StopSubagent { agent_id }) if agent_id == "ag-1"
    ));
}

#[test]
fn single_running_task_auto_skips_list_and_esc_closes() {
    let (tx, mut rx) = unbounded_channel();
    let mut view = TasksView::new(
        vec![sample_shell("77")],
        Vec::new(),
        Vec::new(),
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::ReadBackgroundTerminal { process_id }) if process_id == "77"
    ));
    view.apply_shell_detail(
        sample_shell("77"),
        "Compiling codex-tui\nFinished test profile\nWatching for changes".to_string(),
        /*total_bytes*/ 8192,
        /*truncated*/ true,
    );
    insta::assert_snapshot!(
        "tasks_shell_detail",
        render_view_text(&view, /*width*/ 80, /*height*/ 16)
    );

    // Pressing Esc when skipped_list_on_mount with <=1 task closes the view directly.
    view.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(view.is_complete());
}

#[test]
fn live_shell_output_trim_handles_multibyte_utf8_without_panicking() {
    let (tx, _rx) = unbounded_channel();
    let mut view = TasksView::new(
        vec![sample_shell("88")],
        Vec::new(),
        Vec::new(),
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    view.apply_shell_detail(
        sample_shell("88"),
        String::new(),
        /*total_bytes*/ 0,
        /*truncated*/ false,
    );

    // Append > 32 KiB of multi-byte UTF-8 lines to force trimming across char boundaries.
    let chunk: Vec<String> = (0..1200)
        .map(|i| format!("日志行 {i}: 你好世界🔥🦀输出内容测试数据"))
        .collect();
    view.append_shell_output_lines("88", &chunk);

    // Rendering on a short terminal height must still keep the footer hint visible.
    let text = render_view_text(&view, /*width*/ 90, /*height*/ 12);
    assert!(text.contains("cargo watch -x test"));
    assert!(text.contains("scroll"));
    assert!(text.contains("1199"));
    assert_eq!(view.page_size.get(), text.matches("│ ").count());
}

#[test]
fn long_descriptions_avoid_ellipsis_when_screen_fits_and_truncate_on_overflow() {
    let (tx, _rx) = unbounded_channel();
    let long_cmd = "cargo test -p codex-tui --test all_background_tasks_rendering_and_layout";
    let long_desc = "Audit every background task renderer in bottom_pane for premature truncation";
    let long_progress = "Indexing workspace crate dependency graph across 42 crates (step 3/4)";
    let long_args = r#"{"query":"full text without arbitrary 100 char limit when terminal is wide enough","limit":50,"include_archived":true}"#;

    let mut shell = sample_shell("101");
    shell.command = long_cmd.to_string();
    shell.started_at_ms = Some(1_000);
    let mut agent = sample_agent("ag-1", SubagentTaskStatus::Running);
    agent.description = long_desc.to_string();
    let mut mcp = sample_mcp(
        "019a0000-0000-7000-8000-000000000099",
        McpTaskStatus::Running,
    );
    mcp.progress_message = Some(long_progress.to_string());
    mcp.arguments_preview = Some(long_args.to_string());

    let mut view = TasksView::new(
        vec![shell],
        vec![agent],
        vec![mcp],
        TasksViewTab::All,
        AppEventSender::new(tx),
    );

    // Wide terminal: full command, agent description, and MCP progress fit without ellipsis.
    let wide = render_view_text(&view, /*width*/ 160, /*height*/ 20);
    assert!(wide.contains(long_cmd), "wide render:\n{wide}");
    assert!(wide.contains(long_desc), "wide render:\n{wide}");
    assert!(wide.contains(long_progress), "wide render:\n{wide}");
    assert!(!wide.contains('…'), "wide render should not elide:\n{wide}");
    assert!(
        !wide.contains("..."),
        "wide render should not use ASCII ellipsis:\n{wide}"
    );

    // Narrow terminal: long descriptions elide with '…' while keeping trailing stats visible.
    let narrow = render_view_text(&view, /*width*/ 76, /*height*/ 20);
    assert!(narrow.contains('…'), "narrow render:\n{narrow}");
    assert!(narrow.contains("pid 101"), "narrow render:\n{narrow}");
    assert!(narrow.contains("4 tools"), "narrow render:\n{narrow}");

    // Inspect MCP detail on wide terminal: full task_id and full Args fit without ellipsis.
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let detail_wide = render_view_text(&view, /*width*/ 160, /*height*/ 20);
    assert!(
        detail_wide.contains("019a0000-0000-7000-8000-000000000099"),
        "detail wide:\n{detail_wide}"
    );
    assert!(
        detail_wide.contains(long_args),
        "detail wide:\n{detail_wide}"
    );
    assert!(
        !detail_wide.contains("..."),
        "detail wide should not use ASCII ellipsis:\n{detail_wide}"
    );
}

#[test]
fn background_sections_selection_and_shell_filter() {
    let (tx, _rx) = unbounded_channel();
    let mut other = sample_agent("ag-2", SubagentTaskStatus::Running);
    other.description = "Review error handling in the background task manager".to_string();
    other.name = Some("reviewer".to_string());
    let mut finished = sample_agent("ag-3", SubagentTaskStatus::Completed);
    finished.description = "Find integration tests".to_string();
    let mut view = TasksView::new(
        vec![sample_shell("101")],
        vec![
            finished,
            sample_agent("ag-1", SubagentTaskStatus::Running),
            other,
        ],
        vec![sample_mcp("mcp-1", McpTaskStatus::Running)],
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    insta::assert_snapshot!(
        "tasks_background",
        render_view_text(&view, /*width*/ 104, /*height*/ 22)
    );
    assert_eq!(view.page_size.get(), 5);

    view.handle_key_event(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    let narrow = render_view_text(&view, /*width*/ 42, /*height*/ 12);
    assert!(narrow.contains("› ✓"));
    insta::assert_snapshot!("tasks_background_narrow", narrow);

    view.select_tab(TasksViewTab::Shells);
    insta::assert_snapshot!(
        "tasks_shells_only",
        render_view_text(&view, /*width*/ 74, /*height*/ 10)
    );
    view.apply_shells(Vec::new());
    insta::assert_snapshot!(
        "tasks_shells_empty",
        render_view_text(&view, /*width*/ 74, /*height*/ 10)
    );
}

#[test]
fn agent_progress_and_focused_transcript_return_to_their_origin() {
    let (tx, _rx) = unbounded_channel();
    let mut agent = sample_agent("ag-1", SubagentTaskStatus::Running);
    agent
        .recent_activities
        .insert(/*index*/ 0, "Listed TUI modules".to_string());
    let mut view = TasksView::new(
        vec![sample_shell("101")],
        vec![agent.clone()],
        Vec::new(),
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let reply = "The bottom pane owns the task picker and the keyboard shortcuts \
                 for navigating between tasks.\nThe transcript is scrollable.";
    view.apply_agent_detail(
        agent,
        vec![
            SubagentTranscriptEntry {
                role: "user".to_string(),
                text: "Scan all TUI modules".to_string(),
            },
            SubagentTranscriptEntry {
                role: "assistant".to_string(),
                text: reply.to_string(),
            },
        ],
    );
    let detail = render_view_text(&view, /*width*/ 86, /*height*/ 18);
    insta::assert_snapshot!("tasks_agent_progress", &detail);
    view.handle_key_event(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
    insta::assert_snapshot!(
        "tasks_agent_transcript",
        render_view_text(&view, /*width*/ 56, /*height*/ 16)
    );
    let tail = render_view_text(&view, /*width*/ 56, /*height*/ 10);
    assert!(tail.contains("The transcript is scrollable."));
    view.handle_key_event(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    let top = render_view_text(&view, /*width*/ 56, /*height*/ 10);
    assert!(top.contains("Scan all TUI modules"));
    view.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(render_view_text(&view, /*width*/ 86, /*height*/ 18), detail);

    view.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    let list = render_view_text(&view, /*width*/ 86, /*height*/ 18);
    view.handle_key_event(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
    assert!(view.transcript_mode);
    view.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(render_view_text(&view, /*width*/ 86, /*height*/ 18), list);
}

#[test]
fn foreground_work_does_not_prevent_the_single_background_shortcut() {
    let (tx, mut rx) = unbounded_channel();
    let mut agent = sample_agent("foreground", SubagentTaskStatus::Running);
    agent.is_backgrounded = false;
    let mut mcp = sample_mcp("foreground", McpTaskStatus::Running);
    mcp.is_backgrounded = false;
    let view = TasksView::new(
        vec![sample_shell("101")],
        vec![agent],
        vec![mcp],
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    assert_eq!(
        view.visible_row_ids(),
        vec![super::TaskRowId::Shell("101".into())]
    );
    assert!(
        matches!(rx.try_recv(), Ok(AppEvent::ReadBackgroundTerminal {process_id}) if process_id == "101")
    );
}

#[test]
fn stop_after_a_selected_task_disappears_requires_a_second_press() {
    let (tx, mut rx) = unbounded_channel();
    let mut view = TasksView::new(
        vec![sample_shell("101"), sample_shell("202")],
        Vec::new(),
        Vec::new(),
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    view.apply_shells(vec![sample_shell("202")]);
    view.handle_key_event(KeyCode::Char('x').into());
    assert!(rx.is_empty());
    view.handle_key_event(KeyCode::Char('x').into());
    assert!(
        matches!(rx.try_recv(), Ok(AppEvent::TerminateBackgroundTerminal {process_id}) if process_id == "202")
    );
}

#[test]
fn open_agent_refreshes_once_at_a_time_then_reads_its_final_transcript() {
    use std::time::Duration;
    let (tx, mut rx) = unbounded_channel();
    let mut task = sample_agent("agent", SubagentTaskStatus::Running);
    let mut view = TasksView::new(
        Vec::new(),
        vec![task.clone()],
        Vec::new(),
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    let now = view.last_read;
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::ReadSubagentDetail { .. })
    ));
    view.pre_draw_tick(now + Duration::from_secs(/*secs*/ 3));
    assert!(rx.is_empty());
    view.apply_agent_detail(task.clone(), Vec::new());
    view.pre_draw_tick(now + Duration::from_secs(/*secs*/ 4));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::ReadSubagentDetail { .. })
    ));
    view.apply_agent_detail(task.clone(), Vec::new());
    task.status = SubagentTaskStatus::Completed;
    view.upsert_agent(task.clone());
    view.pre_draw_tick(now + Duration::from_secs(/*secs*/ 5));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::ReadSubagentDetail { .. })
    ));
    view.apply_agent_detail(task, Vec::new());
    assert_eq!(view.next_frame_delay(), None);
}

#[test]
fn monitors_share_a_section_but_keep_their_own_read_and_stop_targets() {
    let (tx, mut rx) = unbounded_channel();
    let mut terminal = sample_shell("101");
    terminal.monitor_description = Some("Watch build output".into());
    let mut monitor = sample_mcp("watch", McpTaskStatus::Running);
    monitor.server = "codex-monitor".into();
    monitor.tool = "Watch indexing".into();
    monitor.arguments_preview = Some("Watching MCP task source".into());
    let mut view = TasksView::new(
        vec![terminal, sample_shell("102")],
        Vec::new(),
        vec![sample_mcp("source", McpTaskStatus::Running), monitor],
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    view.handle_key_event(KeyCode::Down.into());
    insta::assert_snapshot!(
        "tasks_monitors",
        render_view_text(&view, /*width*/ 88, /*height*/ 20)
    );
    view.handle_key_event(KeyCode::Enter.into());
    assert!(
        matches!(rx.try_recv(), Ok(AppEvent::ReadMcpTaskDetail { task_id }) if task_id == "watch")
    );
    insta::assert_snapshot!(
        "tasks_mcp_monitor_detail",
        render_view_text(&view, /*width*/ 88, /*height*/ 16)
    );
    view.handle_key_event(KeyCode::Char('x').into());
    assert!(matches!(rx.try_recv(), Ok(AppEvent::StopMcpTask { task_id }) if task_id == "watch"));
    view.handle_key_event(KeyCode::Esc.into());
    view.handle_key_event(KeyCode::Down.into());
    view.handle_key_event(KeyCode::Char('x').into());
    assert!(
        matches!(rx.try_recv(), Ok(AppEvent::TerminateBackgroundTerminal { process_id }) if process_id == "101")
    );
}

#[test]
fn history_keeps_the_list_open_and_reopens_a_finished_monitor_by_process_id() {
    use super::TaskRowId;
    let (tx, mut rx) = unbounded_channel();
    let mut finished = sample_shell("77");
    finished.monitor_description = Some("Watch build output".into());
    finished.started_at_ms = Some(1_000);
    finished.ended_at_ms = Some(12_000);
    finished.exit_code = Some(2);
    let mut foreground = sample_shell("99");
    foreground.is_backgrounded = Some(false);
    let mut view = TasksView::new(
        vec![foreground, finished.clone(), sample_shell("88")],
        vec![sample_agent("agent", SubagentTaskStatus::Completed)],
        vec![sample_mcp("source", McpTaskStatus::Completed)],
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    assert!(rx.is_empty());
    assert_eq!(
        view.visible_row_ids(),
        vec![
            TaskRowId::Shell("88".into()),
            TaskRowId::Agent("agent".into()),
            TaskRowId::Shell("77".into()),
            TaskRowId::Mcp("source".into()),
        ]
    );
    view.handle_key_event(KeyCode::End.into());
    view.handle_key_event(KeyCode::Up.into());
    let list = render_view_text(&view, /*width*/ 96, /*height*/ 18);
    insta::assert_snapshot!("tasks_recent_history", &list);
    view.handle_key_event(KeyCode::Char('x').into());
    view.handle_key_event(KeyCode::Enter.into());
    assert!(
        matches!(rx.try_recv(), Ok(AppEvent::ReadBackgroundTerminal { process_id }) if process_id == "77")
    );
    view.apply_shell_detail(
        finished,
        "build failed".into(),
        /*total_bytes*/ 256,
        /*truncated*/ true,
    );
    insta::assert_snapshot!(
        "tasks_completed_monitor_tail",
        render_view_text(&view, /*width*/ 88, /*height*/ 16)
    );
    view.handle_key_event(KeyCode::Char('x').into());
    assert!(rx.is_empty());
    view.handle_key_event(KeyCode::Esc.into());
    assert_eq!(render_view_text(&view, /*width*/ 96, /*height*/ 18), list);
}

#[test]
fn late_history_restores_the_picker_and_limits_recent_shells() {
    let (tx, mut rx) = unbounded_channel();
    let mut view = TasksView::new(
        vec![sample_shell("active")],
        Vec::new(),
        Vec::new(),
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::ReadBackgroundTerminal { .. })
    ));
    let mut shells = vec![sample_shell("active")];
    for index in 1..=8 {
        let mut shell = sample_shell(&index.to_string());
        shell.ended_at_ms = Some(index);
        shell.exit_code = Some(0);
        shells.push(shell);
    }
    view.apply_shells(shells);
    view.handle_key_event(KeyCode::End.into());
    assert_eq!(
        view.visible_row_ids().len(),
        1 + super::MAX_RECENT_COMPLETED_PER_KIND
    );
    view.handle_key_event(KeyCode::Enter.into());
    assert!(
        matches!(rx.try_recv(), Ok(AppEvent::ReadBackgroundTerminal { process_id }) if process_id == "4")
    );
}

#[test]
fn live_shell_completion_preserves_detail_and_reads_the_final_tail_once() {
    let (tx, mut rx) = unbounded_channel();
    let mut shell = sample_shell("77");
    let mut view = TasksView::new(
        vec![shell.clone()],
        Vec::new(),
        Vec::new(),
        TasksViewTab::All,
        AppEventSender::new(tx),
    );
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::ReadBackgroundTerminal { .. })
    ));
    let stale = shell.clone();
    shell.ended_at_ms = Some(12_000);
    shell.exit_code = Some(0);
    view.apply_shells(vec![shell.clone()]);
    view.apply_shell_detail(
        stale,
        "working".into(),
        /*total_bytes*/ 7,
        /*truncated*/ false,
    );
    view.handle_key_event(KeyCode::Char('x').into());
    view.pre_draw_tick(view.last_read);
    assert!(
        matches!(rx.try_recv(), Ok(AppEvent::ReadBackgroundTerminal { process_id }) if process_id == "77")
    );
    view.apply_shell_detail(
        shell,
        "finished".into(),
        /*total_bytes*/ 8,
        /*truncated*/ false,
    );
    view.pre_draw_tick(view.last_read);
    assert!(rx.is_empty());
    assert_eq!(view.next_frame_delay(), None);
}
