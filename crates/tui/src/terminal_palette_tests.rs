use super::DefaultColors;
use super::TEST_DEFAULT_COLORS;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::StatusLineSetupView;
use crate::bottom_pane::StatusSurfacePreviewData;
use crate::bottom_pane::{
    BottomPane, BottomPaneParams, ConfigView, SelectionItem, SelectionViewParams, TasksViewTab,
};
use crate::conversation_viewport::ConversationViewport;
use crate::exec_cell::CommandOutput;
use crate::exec_cell::new_active_exec_command;
use crate::history_cell::HistoryRenderMode;
use crate::history_cell::ReasoningCell;
use crate::keymap::RuntimeKeymap;
use crate::render::renderable::Renderable;
use crate::tui::FrameRequester;
use codex_app_server_protocol::CommandExecutionSource;
use crossterm::event::KeyCode;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use std::fmt::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn reasoning_and_command_foregrounds_in_both_themes() {
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 54, /*height*/ 12,
    );
    let mut snapshot = String::new();
    for (theme, fg, bg) in [("dark", 240, 24), ("light", 24, 240)] {
        TEST_DEFAULT_COLORS.set(Some(DefaultColors {
            fg: (fg, fg, fg),
            bg: (bg, bg, bg),
        }));
        let thought =
            ReasoningCell::from_parts(&["Inspect **the** `path`".into()], &[], Path::new("."))
                .unwrap()
                .with_duration_ms(Some(2300));
        let mut command = new_active_exec_command(
            "id".into(),
            vec!["echo".into(), "ok".into()],
            vec![],
            CommandExecutionSource::Agent,
            /*animations_enabled*/ false,
        );
        assert!(command.complete_call(
            "id",
            CommandOutput::new(/*exit_code*/ 0, String::new()),
            Duration::ZERO
        ));
        let mut view = ConversationViewport::new(
            vec![Arc::new(thought), Arc::new(command)],
            HistoryRenderMode::Rich,
            RuntimeKeymap::defaults().pager,
        );
        for mode in ["collapsed", "expanded", "transcript"] {
            if mode == "expanded" {
                assert!(view.handle_left_click(area, Position::new(/*x*/ 2, /*y*/ 0)));
            } else if mode == "transcript" {
                view.set_render_mode(HistoryRenderMode::Transcript);
            }
            let mut buf = Buffer::empty(area);
            crate::render::highlight::without_syntax_highlighting(|| view.render(area, &mut buf));
            writeln!(snapshot, "{theme} {mode}").unwrap();
            if mode == "expanded" {
                // Mark terminal rows (.), tinted padding (=) and tinted text (#).
                for row in buf.content().chunks(usize::from(area.width)) {
                    let background = row[0].bg;
                    assert!(row.iter().all(|cell| cell.bg == background));
                    snapshot.push(if background == ratatui::style::Color::Reset {
                        '.'
                    } else if row.iter().all(|cell| cell.symbol() == " ") {
                        '='
                    } else {
                        '#'
                    });
                }
                snapshot.push('\n');
            }
            for row in buf.content().chunks(usize::from(area.width)) {
                let Some(end) = row.iter().rposition(|cell| cell.symbol() != " ") else {
                    continue;
                };
                let mut last = None;
                for cell in &row[..=end] {
                    if cell.symbol() != " " && last != Some(cell.fg) {
                        write!(snapshot, "[{:?}]", cell.fg).unwrap();
                        last = Some(cell.fg);
                    }
                    snapshot.push_str(cell.symbol());
                }
                snapshot.push('\n');
            }
        }
    }
    TEST_DEFAULT_COLORS.set(None);
    insta::assert_snapshot!(snapshot);
}

#[test]
fn full_screen_menus_share_terminal_background_and_margins() {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let tx = AppEventSender::new(tx);
    let mut pane = BottomPane::new(BottomPaneParams {
        app_event_tx: tx.clone(),
        frame_requester: FrameRequester::test_dummy(),
        has_input_focus: true,
        enhanced_keys_supported: false,
        placeholder_text: "Ask".into(),
        disable_paste_burst: true,
        animations_enabled: false,
        skills: None,
    });
    let picker = || SelectionViewParams {
        title: Some("Select model".into()),
        items: vec![SelectionItem {
            name: "Example".into(),
            ..Default::default()
        }],
        footer_hint: Some("Enter select · Esc back".into()),
        ..Default::default()
    };
    TEST_DEFAULT_COLORS.set(Some(DefaultColors {
        fg: (240, 240, 240),
        bg: (24, 24, 24),
    }));
    let area = Rect::new(
        /*x*/ 3, /*y*/ 2, /*width*/ 46, /*height*/ 13,
    );
    let draw = |pane: &BottomPane| {
        let mut buf = Buffer::empty(area);
        pane.render(area, &mut buf);
        buf
    };
    pane.show_selection_view(picker());
    assert_eq!(
        draw(&pane)[area.as_position()].bg,
        crate::style::user_message_bg((24, 24, 24))
    );
    pane.handle_key_event(KeyCode::Esc.into());
    pane.show_view(Box::new(ConfigView::new(
        vec![],
        tx.clone(),
        pane.list_keymap(),
    )));
    pane.show_selection_view(picker());
    let mut snapshot = String::new();
    let mut capture = |pane: &BottomPane| {
        let buf = draw(pane);
        assert!(
            buf.content()
                .iter()
                .all(|cell| cell.bg == ratatui::style::Color::Reset)
        );
        for row in buf.content().chunks(usize::from(area.width)) {
            let text: String = row.iter().map(ratatui::buffer::Cell::symbol).collect();
            writeln!(snapshot, "|{text}|").unwrap();
        }
    };
    capture(&pane);
    pane.handle_key_event(KeyCode::Esc.into());
    pane.handle_key_event(KeyCode::Esc.into());
    pane.show_view(Box::new(StatusLineSetupView::new(
        Some(&["model".into()]),
        /*use_theme_colors*/ false,
        StatusSurfacePreviewData::default(),
        tx,
        pane.list_keymap(),
    )));
    capture(&pane);
    pane.handle_key_event(KeyCode::Esc.into());
    pane.handle_key_event(KeyCode::Esc.into());
    assert!(!pane.has_active_view());
    pane.show_tasks_view(
        vec![],
        vec![],
        vec![codex_app_server_protocol::McpTask {
            task_id: "example".into(),
            server: "docs".into(),
            tool: "lookup".into(),
            arguments_preview: None,
            status: codex_app_server_protocol::McpTaskStatus::Completed,
            is_backgrounded: true,
            started_at_ms: 0,
            ended_at_ms: Some(1000),
            progress: None,
            total: None,
            progress_message: None,
            result_preview: Some("Done".into()),
            error: None,
            output_file: None,
        }],
        vec![],
        TasksViewTab::All,
    );
    capture(&pane);
    pane.handle_key_event(KeyCode::Enter.into());
    capture(&pane);
    pane.handle_key_event(KeyCode::Char('q').into());
    pane.show_agents_view(vec![], vec![]);
    capture(&pane);
    TEST_DEFAULT_COLORS.set(None);
    insta::assert_snapshot!(snapshot);
}
