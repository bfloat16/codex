use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use codex_app_server_protocol::SubagentToolCallStatus;
use codex_app_server_protocol::SubagentToolKind;
use codex_app_server_protocol::WebSearchAction;
use codex_utils_path_uri::LegacyAppPathString;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use serde_json::json;

use crate::conversation_viewport::ConversationViewport;
use crate::history_cell::HistoryCell;
use crate::history_cell::HistoryRenderMode;
use crate::history_cell::McpInvocation;
use crate::history_cell::SubagentCallEntry;
use crate::history_cell::SubagentCell;
use crate::history_cell::ToolActivity;
use crate::history_cell::new_active_image_generation_call;
use crate::history_cell::new_active_mcp_tool_call;
use crate::history_cell::new_active_web_search_call;
use crate::history_cell::new_image_generation_call;
use crate::history_cell::new_view_image_tool_call;
use crate::test_support::PathBufExt;
use crate::test_support::test_path_buf;

fn lines_to_string(lines: &[ratatui::text::Line<'_>]) -> String {
    lines
        .iter()
        .map(|line| {
            line.spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn web_search_cell_coalesces_consecutive_searches_and_reports_web_search_activity() {
    let mut cell = new_active_web_search_call(
        "ws-1".to_string(),
        String::new(),
        /*animations_enabled*/ true,
    );
    assert!(cell.has_running_calls());
    assert!(cell.transcript_animation_tick().is_some());

    cell.complete_call(
        "ws-1",
        WebSearchAction::Search {
            query: Some("rust ratatui".to_string()),
            queries: None,
        },
        "rust ratatui".to_string(),
    );
    cell.add_call("ws-2".to_string(), String::new(), /*action*/ None);
    cell.complete_call(
        "ws-2",
        WebSearchAction::OpenPage {
            url: Some("https://docs.rs/ratatui".to_string()),
        },
        "https://docs.rs/ratatui".to_string(),
    );
    assert!(!cell.has_running_calls());
    assert_eq!(
        cell.tool_activity(),
        Some(ToolActivity {
            call_count: 2,
            web_searches: 2,
            ..ToolActivity::default()
        })
    );

    let display = lines_to_string(&cell.display_lines(/*width*/ 80));
    assert!(display.contains("Searched the web (2 searches)"));
    assert!(display.contains("rust ratatui"));
    assert!(display.contains("Open https://docs.rs/ratatui"));
}

#[test]
fn image_generation_cell_truncates_display_prompt_and_keeps_full_transcript() {
    let mut active =
        new_active_image_generation_call("img-1".to_string(), /*animations_enabled*/ true);
    assert!(active.is_running());
    assert!(active.transcript_animation_tick().is_some());
    assert!(lines_to_string(&active.display_lines(/*width*/ 80)).contains("Generating image…"));

    let long_prompt = "A highly detailed panoramic architectural illustration ".repeat(6);
    let saved = test_path_buf("/tmp/out.png").abs();
    active.complete(
        "completed".to_string(),
        Some(long_prompt.clone()),
        Some(saved),
    );
    assert!(!active.is_running());
    assert_eq!(
        active.tool_activity(),
        Some(ToolActivity {
            call_count: 1,
            generated_images: 1,
            ..ToolActivity::default()
        })
    );

    let display = lines_to_string(&active.display_lines(/*width*/ 120));
    let transcript = lines_to_string(&active.transcript_lines(/*width*/ 120));
    assert!(display.contains("..."));
    assert!(transcript.len() > display.len());
    assert!(transcript.contains("Saved to:"));
}

#[test]
fn mcp_tool_call_cell_expands_full_output_in_transcript_and_shows_progress() {
    let mut cell = new_active_mcp_tool_call(
        "mcp-1".to_string(),
        McpInvocation {
            server: "docs".to_string(),
            tool: "fetch".to_string(),
            arguments: Some(json!({ "url": "https://example.com" })),
        },
        /*animations_enabled*/ false,
    );
    cell.set_progress("Indexing 42%".to_string());
    assert!(lines_to_string(&cell.display_lines(/*width*/ 80)).contains("Indexing 42%"));

    cell.mark_backgrounded();
    assert!(lines_to_string(&cell.display_lines(/*width*/ 80)).contains("Running in background"));
    // Backgrounded cell must not be overwritten as failed on turn finalize.
    cell.mark_failed();
    assert!(cell.tool_group_preview_is_active());

    let many_lines = (1..=25)
        .map(|n| format!("result line {n} with enough detailed payload text to trigger folding"))
        .collect::<Vec<_>>()
        .join("\n");
    cell.complete(
        Duration::from_millis(250),
        Ok(codex_protocol::mcp::CallToolResult {
            content: vec![json!({ "type": "text", "text": many_lines })],
            structured_content: None,
            is_error: Some(false),
            meta: None,
        }),
    );

    let display = lines_to_string(&cell.display_lines(/*width*/ 80));
    let transcript = lines_to_string(&cell.transcript_lines(/*width*/ 80));
    assert!(!display.contains("result line 25"));
    assert!(transcript.contains("result line 25"));
}

#[test]
fn owned_screen_folds_web_search_images_mcp_and_subagents_into_one_group() {
    let cwd = test_path_buf("/tmp/project").abs();
    let mut ws = new_active_web_search_call("ws-1".to_string(), String::new(), false);
    ws.complete_call(
        "ws-1",
        WebSearchAction::Search {
            query: Some("q1".to_string()),
            queries: None,
        },
        "q1".to_string(),
    );
    ws.add_call("ws-2".to_string(), "q2".to_string(), None);
    ws.complete();

    let view_img = new_view_image_tool_call(
        LegacyAppPathString::from_string(cwd.as_path().join("pic.png").display().to_string()),
        cwd.as_path(),
    );
    let gen_img = new_image_generation_call(
        "img-1".to_string(),
        "completed",
        Some("sunset".to_string()),
        /*saved_path*/ None,
    );
    let mut mcp = new_active_mcp_tool_call(
        "mcp-1".to_string(),
        McpInvocation {
            server: "srv".to_string(),
            tool: "ping".to_string(),
            arguments: None,
        },
        /*animations_enabled*/ false,
    );
    mcp.complete(
        Duration::from_millis(10),
        Ok(codex_protocol::mcp::CallToolResult {
            content: vec![json!({ "type": "text", "text": "pong" })],
            structured_content: None,
            is_error: Some(false),
            meta: None,
        }),
    );
    let subagent = SubagentCell::new(
        SubagentCallEntry {
            item_id: "sub-1".to_string(),
            tool: SubagentToolKind::Agent,
            agent_id: Some("a1".to_string()),
            agent_type: "Explore".to_string(),
            description: "Inspect repo".to_string(),
            status: SubagentToolCallStatus::Completed,
            is_background: false,
            tool_use_count: 3,
            total_tokens: 1200,
            duration_ms: 800,
            last_activity: None,
            recent_activities: Vec::new(),
            prompt: None,
            result_preview: Some("Found 3 files".to_string()),
            error: None,
            started_at: Instant::now(),
            completed_at: Some(Instant::now()),
        },
        /*animations_enabled*/ false,
        /*background_tasks_enabled*/ false,
    );

    let cells: Vec<Arc<dyn HistoryCell>> = vec![
        Arc::new(ws),
        Arc::new(view_img),
        Arc::new(gen_img),
        Arc::new(mcp),
        Arc::new(subagent),
    ];

    let mut viewport = ConversationViewport::new(
        cells,
        HistoryRenderMode::Rich,
        crate::keymap::RuntimeKeymap::defaults().pager,
    );
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 120, /*height*/ 3,
    );
    let mut buffer = Buffer::empty(area);
    viewport.render(area, &mut buffer);
    let rendered = (area.y..area.bottom())
        .map(|y| {
            (area.x..area.right())
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        rendered.contains(
            "Ran 2 web searches, viewed 1 image, generated 1 image, called 1 MCP tool, ran 1 agent"
        ),
        "unexpected folded summary: {rendered:?}"
    );
}

#[test]
fn collapsed_tool_group_displays_failed_count_after_summary() {
    use crate::exec_cell::CommandOutput;
    use crate::exec_cell::new_active_exec_command;
    use codex_app_server_protocol::CommandExecutionSource;

    let mut exec_ok = new_active_exec_command(
        "cmd-1".to_string(),
        vec!["echo".to_string(), "ok".to_string()],
        Vec::new(),
        CommandExecutionSource::Agent,
        /*animations_enabled*/ false,
    );
    exec_ok.complete_call(
        "cmd-1",
        CommandOutput::new(/*exit_code*/ 0, "ok\n".to_string()),
        Duration::from_millis(10),
    );

    let mut exec_fail = new_active_exec_command(
        "cmd-2".to_string(),
        vec!["false".to_string()],
        Vec::new(),
        CommandExecutionSource::Agent,
        /*animations_enabled*/ false,
    );
    exec_fail.complete_call(
        "cmd-2",
        CommandOutput::new(/*exit_code*/ 1, "boom\n".to_string()),
        Duration::from_millis(10),
    );

    let mut mcp_fail = new_active_mcp_tool_call(
        "mcp-fail".to_string(),
        McpInvocation {
            server: "srv".to_string(),
            tool: "broken".to_string(),
            arguments: None,
        },
        /*animations_enabled*/ false,
    );
    mcp_fail.complete(
        Duration::from_millis(10),
        Err("connection lost".to_string()),
    );

    let cells: Vec<Arc<dyn HistoryCell>> =
        vec![Arc::new(exec_ok), Arc::new(exec_fail), Arc::new(mcp_fail)];

    let mut viewport = ConversationViewport::new(
        cells,
        HistoryRenderMode::Rich,
        crate::keymap::RuntimeKeymap::defaults().pager,
    );
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 120, /*height*/ 3,
    );
    let mut buffer = Buffer::empty(area);
    viewport.render(area, &mut buffer);
    let rendered = (area.y..area.bottom())
        .map(|y| {
            (area.x..area.right())
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");

    assert!(
        rendered.contains("Called 1 MCP tool, ran 2 shell commands, 2 failed"),
        "unexpected failed folded summary: {rendered:?}"
    );
}

#[test]
fn collapsed_tool_group_blinks_bullet_only_when_task_is_running() {
    use crate::chatwidget::ActiveToolGroupState;
    use crate::exec_cell::CommandOutput;
    use crate::exec_cell::new_active_exec_command;
    use codex_app_server_protocol::CommandExecutionSource;

    let render_viewport = |viewport: &mut ConversationViewport| {
        let area = Rect::new(
            /*x*/ 0, /*y*/ 0, /*width*/ 120, /*height*/ 4,
        );
        let mut buffer = Buffer::empty(area);
        viewport.render(area, &mut buffer);
        (area.y..area.bottom())
            .map(|y| {
                (area.x..area.right())
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    // Completed command inside an active turn (model thinking) must NOT show the blinking bullet.
    let mut completed = new_active_exec_command(
        "cmd-done".to_string(),
        vec!["echo".to_string(), "done".to_string()],
        Vec::new(),
        CommandExecutionSource::Agent,
        /*animations_enabled*/ true,
    );
    completed.complete_call(
        "cmd-done",
        CommandOutput::new(/*exit_code*/ 0, "done\n".to_string()),
        Duration::from_millis(5),
    );
    let mut idle_viewport = ConversationViewport::new(
        vec![Arc::new(completed) as Arc<dyn HistoryCell>],
        HistoryRenderMode::Rich,
        crate::keymap::RuntimeKeymap::defaults().pager,
    );
    idle_viewport.sync_live_tail(
        /*width*/ 120,
        /*active_key*/ None,
        ActiveToolGroupState {
            accepting_content: true,
            started_at: Some(Instant::now()),
            animations_enabled: true,
            animation_tick: None,
        },
        |_width| None,
    );
    let idle_rendered = render_viewport(&mut idle_viewport);
    assert!(
        !idle_rendered.contains('●'),
        "completed collapsed block should not show blinking bullet while turn is thinking: {idle_rendered:?}"
    );

    // Running command inside the collapsed block MUST show the bullet.
    let running = new_active_exec_command(
        "cmd-running".to_string(),
        vec!["sleep".to_string(), "1".to_string()],
        Vec::new(),
        CommandExecutionSource::Agent,
        /*animations_enabled*/ true,
    );
    let mut running_viewport = ConversationViewport::new(
        vec![Arc::new(running) as Arc<dyn HistoryCell>],
        HistoryRenderMode::Rich,
        crate::keymap::RuntimeKeymap::defaults().pager,
    );
    let running_rendered = render_viewport(&mut running_viewport);
    assert!(
        running_rendered.contains('●'),
        "running collapsed block should show activity bullet: {running_rendered:?}"
    );
}
