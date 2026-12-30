use super::DefaultColors;
use super::TEST_DEFAULT_COLORS;
use crate::conversation_viewport::ConversationViewport;
use crate::exec_cell::CommandOutput;
use crate::exec_cell::new_active_exec_command;
use crate::history_cell::HistoryRenderMode;
use crate::history_cell::ReasoningCell;
use crate::keymap::RuntimeKeymap;
use codex_app_server_protocol::CommandExecutionSource;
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
