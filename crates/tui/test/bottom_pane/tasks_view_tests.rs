use codex_app_server_protocol::McpTask;
use codex_app_server_protocol::McpTaskStatus;
use codex_app_server_protocol::SubagentTask;
use codex_app_server_protocol::SubagentTaskStatus;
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
        output_file: Some("/tmp/proc-101.output".to_string()),
        started_at_ms: Some(1_000),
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
        ended_at_ms: None,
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
        ended_at_ms: None,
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

    let text = render_view_text(&view, /*width*/ 100, /*height*/ 20);
    assert!(text.contains("Background tasks"));
    assert!(text.contains("Shells"));
    assert!(text.contains("cargo watch -x test"));
    assert!(text.contains("Local agents"));
    assert!(text.contains("researcher"));
    assert!(text.contains("MCP tasks"));
    assert!(text.contains("docs/deep_search"));
    assert!(text.contains("40% indexed"));

    // Stop first row (shell 101).
    view.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::TerminateBackgroundTerminal { process_id }) if process_id == "101"
    ));

    // Move to agent row and stop it.
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::StopSubagent { agent_id }) if agent_id == "ag-1"
    ));

    // Move to MCP row, inspect detail, then stop it.
    view.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    view.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::ReadMcpTaskDetail { task_id }) if task_id == "mcp-1"
    ));
    let detail_text = render_view_text(&view, /*width*/ 100, /*height*/ 20);
    assert!(detail_text.contains("MCP task details"));
    assert!(detail_text.contains("docs/deep_search"));

    view.handle_key_event(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::StopMcpTask { task_id }) if task_id == "mcp-1"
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
    let text = render_view_text(&view, /*width*/ 100, /*height*/ 20);
    assert!(text.contains("Shell details"));

    // Pressing Esc when skipped_list_on_mount with <=1 task closes the view directly.
    view.handle_key_event(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(view.is_complete(), true);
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
        0,
        /*truncated*/ false,
    );

    // Append > 32 KiB of multi-byte UTF-8 lines to force trimming across char boundaries.
    let chunk: Vec<String> = (0..1200)
        .map(|i| format!("日志行 {i}: 你好世界🔥🦀输出内容测试数据"))
        .collect();
    view.append_shell_output_lines("88", &chunk);

    // Rendering on a short terminal height must still keep the footer hint visible.
    let text = render_view_text(&view, /*width*/ 90, /*height*/ 12);
    assert!(text.contains("Shell details"));
    assert!(text.contains("scroll"));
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
