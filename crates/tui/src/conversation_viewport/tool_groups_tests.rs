use super::*;
use crate::chatwidget::ActiveToolDisplay;
use crate::exec_cell::CommandOutput;
use crate::exec_cell::new_active_exec_command;
use crate::keymap::RuntimeKeymap;
use crate::thread_transcript::thread_items_to_transcript_cells;
use codex_app_server_protocol::CommandExecutionSource;
use codex_app_server_protocol::McpToolCallResult;
use codex_app_server_protocol::McpToolCallStatus;
use codex_app_server_protocol::ThreadItem;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use std::time::Duration;

const AREA: Rect = Rect::new(
    /*x*/ 0, /*y*/ 0, /*width*/ 64, /*height*/ 34,
);

fn command(id: &str) -> Arc<dyn HistoryCell> {
    let mut cell = new_active_exec_command(
        id.into(),
        vec!["echo".into(), id.into()],
        vec![],
        CommandExecutionSource::Agent,
        /*animations_enabled*/ false,
    );
    assert!(cell.complete_call(
        id,
        CommandOutput::new(/*exit_code*/ 0, String::new()),
        Duration::ZERO
    ));
    Arc::new(cell)
}

fn draw(view: &mut ConversationViewport) -> String {
    draw_area(view, AREA)
}

fn draw_area(view: &mut ConversationViewport, area: Rect) -> String {
    let mut buf = Buffer::empty(area);
    view.render(area, &mut buf);
    buf.content()
        .chunks(usize::from(area.width))
        .map(|row| {
            let line: String = row.iter().map(ratatui::buffer::Cell::symbol).collect();
            line.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_string()
}

#[test]
fn replay_and_live_append_keep_tool_groups_and_assistant_sections_aligned() {
    let cwd = AbsolutePathBuf::current_dir().unwrap();
    let mcp_call = |tool: &str| ThreadItem::McpToolCall {
        id: tool.into(),
        server: "example".into(),
        tool: tool.into(),
        status: McpToolCallStatus::Completed,
        arguments: serde_json::json!({}),
        app_context: None,
        mcp_app_resource_uri: None,
        plugin_id: None,
        read_only_hint: None,
        result: Some(Box::new(McpToolCallResult {
            content: vec![],
            structured_content: None,
            meta: None,
        })),
        error: None,
        duration_ms: Some(10),
    };
    let assistant = |text: &str| ThreadItem::AgentMessage {
        id: text.into(),
        text: text.into(),
        phase: None,
        delivery: None,
    };
    let project = |items| {
        thread_items_to_transcript_cells(/*thread_id*/ None, &cwd, items, /*config*/ None)
    };
    let mut cells = project(vec![
        ThreadItem::Reasoning {
            duration_ms: Some(150),
            id: "raw".into(),
            summary: vec![],
            content: vec!["Raw only".into()],
        },
        assistant("Checking resources."),
        ThreadItem::Reasoning {
            duration_ms: Some(22_000),
            id: "encrypted".into(),
            summary: vec!["<!-- -->".into()],
            content: vec!["  ".into()],
        },
        mcp_call("list_resources"),
        ThreadItem::Reasoning {
            duration_ms: Some(1_800),
            id: "summary".into(),
            summary: vec!["**Heading**\n\nSummary only".into()],
            content: vec![],
        },
        mcp_call("list_templates"),
        ThreadItem::Reasoning {
            duration_ms: Some(1_500),
            id: "mirrored".into(),
            summary: vec!["Mirrored".into()],
            content: vec!["Mirrored".into()],
        },
        assistant("Checking configuration."),
    ]);
    cells.extend([command("one"), command("two")]);
    cells.extend(project(vec![
        ThreadItem::Reasoning {
            duration_ms: None,
            id: "both".into(),
            summary: vec!["Summary".into()],
            content: vec!["Details".into()],
        },
        assistant("**Result**"),
    ]));
    let mut view = ConversationViewport::new(
        vec![],
        HistoryRenderMode::Rich,
        RuntimeKeymap::defaults().pager,
    );
    for cell in &cells {
        view.push_cell(cell.clone());
    }
    let live = draw(&mut view);
    insta::assert_snapshot!(live);
    view.replace_cells(cells);
    assert_eq!(draw(&mut view), live);
    assert_eq!(view.committed_cell_count(), 11);
    assert_eq!(view.tool_group_at(/*index*/ 3), Some(2..6));
    assert_eq!(view.tool_group_at(/*index*/ 8), Some(7..10));
    let thought = Position::new(/*x*/ 2, /*y*/ 0);
    assert!(view.handle_left_click(AREA, thought));
    insta::assert_snapshot!("expanded_standalone_thought", draw(&mut view));
    assert!(view.handle_left_click(AREA, thought));
    assert_eq!(draw(&mut view), live);
    let mcp = Position::new(/*x*/ 2, /*y*/ 4);
    assert!(view.handle_left_click(AREA, mcp));
    insta::assert_snapshot!("expanded_mcp_with_thoughts", draw(&mut view));
    let gap = Position::new(mcp.x, mcp.y - 1);
    assert!(!view.handle_left_click(AREA, gap));
    assert!(view.handle_left_click(AREA, mcp));
    assert_eq!(draw(&mut view), live);
    view.set_render_mode(HistoryRenderMode::Transcript);
    insta::assert_snapshot!("all_activity_details", draw(&mut view));
    view.set_render_mode(HistoryRenderMode::Rich);
    assert_eq!(draw(&mut view), live);
    view.set_render_mode(HistoryRenderMode::Raw);
    insta::assert_snapshot!("raw_tool_sections", draw(&mut view));
}

#[test]
fn prepended_tool_preserves_click_targets_and_live_preview() {
    let mut view = ConversationViewport::new(
        vec![command("two")],
        HistoryRenderMode::Rich,
        RuntimeKeymap::defaults().pager,
    );
    view.insert_cells(/*index*/ 0, vec![command("one")], AREA.width);
    let collapsed = draw(&mut view);
    let top = Position::new(/*x*/ 2, /*y*/ 0);
    assert!(view.handle_left_click(AREA, top));
    insta::assert_snapshot!(draw(&mut view));
    assert!(view.handle_left_click(AREA, top));
    assert_eq!(draw(&mut view), collapsed);
    let next = command("three");
    view.sync_live_tail(
        AREA.width,
        /*active_key*/ None,
        ActiveToolGroupState {
            accepting_content: true,
            ..Default::default()
        },
        |width| {
            Some(ActiveCellDisplay {
                lines: vec![],
                auxiliary_lines: vec![],
                tool: Some(ActiveToolDisplay {
                    reasoning: None,
                    activity: next.tool_activity().unwrap(),
                    previews: Vec::new(),
                    detail_lines: next.tool_group_detail_lines(width),
                    is_stream_continuation: false,
                }),
            })
        },
    );
    assert_eq!(view.synthetic_live_tool_group_index(), None);
    assert!(draw(&mut view).starts_with("  Ran 3 shell commands"));
}

#[test]
fn toggling_details_keeps_the_visible_message_anchored() {
    let mut cells = Vec::new();
    for index in 0..30 {
        cells.push(command(&format!("tool-{index}")));
        cells.push(Arc::new(crate::history_cell::PlainHistoryCell::new(vec![
            format!("Section {index}").into(),
        ])));
    }
    let mut view = ConversationViewport::new(
        cells,
        HistoryRenderMode::Rich,
        RuntimeKeymap::defaults().pager,
    );
    let bottom = draw(&mut view);
    view.scroll_rows(MouseScrollDirection::Up, /*rows*/ 23);
    let compact = draw(&mut view);
    assert_ne!(compact, bottom);
    view.set_render_mode(HistoryRenderMode::Transcript);
    let expanded = draw(&mut view);
    let first_section = |s: &str| {
        s.lines()
            .find(|line| line.starts_with("Section"))
            .unwrap()
            .to_owned()
    };
    assert_eq!(first_section(&expanded), first_section(&compact));
    view.set_render_mode(HistoryRenderMode::Rich);
    assert_eq!(draw(&mut view), compact);
}

#[test]
fn active_thinking_adds_to_the_group_then_commits_once() {
    use crate::history_cell::ReasoningCell;
    let cwd = AbsolutePathBuf::current_dir().unwrap();
    let thought = |ms| {
        Arc::new(
            ReasoningCell::from_parts(&["Thinking text".into()], &[], cwd.as_path())
                .unwrap()
                .with_duration_ms(Some(ms)),
        )
    };
    let mut view = ConversationViewport::new(
        vec![thought(750_000), command("one")],
        HistoryRenderMode::Rich,
        RuntimeKeymap::defaults().pager,
    );
    let pending = thought(2_300);
    view.sync_live_tail(
        AREA.width,
        /*active_key*/ None,
        ActiveToolGroupState {
            accepting_content: true,
            ..Default::default()
        },
        |_| {
            Some(ActiveCellDisplay {
                lines: vec![],
                auxiliary_lines: vec![],
                tool: Some(ActiveToolDisplay {
                    activity: pending.tool_activity().unwrap(),
                    reasoning: Some(pending.clone()),
                    previews: vec![],
                    detail_lines: vec![],
                    is_stream_continuation: false,
                }),
            })
        },
    );
    insta::assert_snapshot!(draw(&mut view));
    view.push_cell(pending);
    view.sync_live_tail(
        AREA.width,
        /*active_key*/ None,
        ActiveToolGroupState::default(),
        |_| None,
    );
    assert_eq!(draw(&mut view), "  Thought for 10m 2s, ran 1 shell command");
}

#[test]
fn expanding_scrolls_to_the_clicked_block_end_above_later_messages() {
    use crate::diff_model::FileChange;
    use crate::history_cell::PlainHistoryCell;
    use crate::history_cell::new_patch_event;

    let area = Rect { height: 8, ..AREA };
    let mut cells: Vec<Arc<dyn HistoryCell>> =
        (0..12).map(|i| command(&format!("tool-{i}"))).collect();
    cells.push(Arc::new(new_patch_event(
        "example.txt".into(),
        FileChange::Add {
            content: "first
last
"
            .into(),
        },
        std::path::Path::new("."),
    )));
    cells.push(Arc::new(PlainHistoryCell::new(vec![
        "Later message".into(),
    ])));
    let mut view = ConversationViewport::new(
        cells,
        HistoryRenderMode::Rich,
        RuntimeKeymap::defaults().pager,
    );
    let collapsed = draw_area(&mut view, area);
    assert!(view.handle_left_click(area, Position::new(/*x*/ 2, /*y*/ 0)));
    let tools = draw_area(&mut view, area);
    assert!(!view.is_following_bottom());
    assert!(tools.contains("tool-11"));
    view.scroll_to_bottom();
    let tail = draw_area(&mut view, area);
    let heading = tail
        .lines()
        .position(|line| line.contains("example.txt"))
        .unwrap() as u16;
    assert!(view.handle_left_click(area, Position::new(/*x*/ 2, heading)));
    let patch = draw_area(&mut view, area);
    assert!(patch.ends_with("Show less ↑"));
    assert!(view.handle_left_click(area, Position::new(/*x*/ 2, area.bottom() - 1)));
    let closed = draw_area(&mut view, area);
    insta::assert_snapshot!(format!(
        "{collapsed}
--- tools ---
{tools}
--- patch ---
{patch}
--- closed ---
{closed}"
    ));
}
