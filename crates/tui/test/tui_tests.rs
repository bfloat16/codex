use std::io::Write as _;

use super::clear_for_viewport_change;
use super::should_emit_notification;
use crate::custom_terminal::Terminal as CustomTerminal;
use crate::test_backend::VT100Backend;
use codex_config::types::NotificationCondition;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use ratatui::text::Line;

#[test]
fn unfocused_notification_condition_is_suppressed_when_focused() {
    assert!(!should_emit_notification(
        NotificationCondition::Unfocused,
        /*terminal_focused*/ true
    ));
}

#[test]
fn always_notification_condition_emits_when_focused() {
    assert!(should_emit_notification(
        NotificationCondition::Always,
        /*terminal_focused*/ true
    ));
}

#[test]
fn windows_console_input_modes_preserve_original_vt_input_state() {
    let input_record_mode = super::windows_console::input_record_mode(/*mode*/ 0x398);
    assert_eq!(input_record_mode, 0x198);
    assert_eq!(
        super::windows_console::restored_input_mode(
            input_record_mode,
            super::windows_console::VirtualTerminalInput::Enabled,
        ),
        0x398
    );
    assert_eq!(
        super::windows_console::restored_input_mode(
            /*mode*/ 0x198,
            super::windows_console::VirtualTerminalInput::Disabled,
        ),
        0x198
    );
}

#[test]
fn unfocused_notification_condition_emits_when_unfocused() {
    assert!(should_emit_notification(
        NotificationCondition::Unfocused,
        /*terminal_focused*/ false
    ));
}

#[test]
fn first_viewport_change_clears_from_new_viewport_when_old_viewport_is_empty() {
    let width = 12;
    let height = 4;
    let backend = VT100Backend::new(width, height);
    let mut terminal =
        CustomTerminal::with_options_and_cursor_position(backend, Position { x: 0, y: 1 })
            .expect("terminal");
    write!(
        terminal.backend_mut(),
        "shell line\r\nstale cells\r\nmore stale"
    )
    .expect("prefill terminal");

    clear_for_viewport_change(
        &mut terminal,
        Rect::new(
            /*x*/ 0,
            /*y*/ 1,
            /*width*/ width,
            /*height*/ height - 1,
        ),
    )
    .expect("clear transition");

    let rows: Vec<String> = terminal
        .backend()
        .vt100()
        .screen()
        .rows(/*start*/ 0, width)
        .collect();
    assert!(
        rows[0].contains("shell line"),
        "expected content before the viewport to remain visible, rows: {rows:?}"
    );
    assert!(
        !rows.iter().skip(1).any(|row| row.contains("stale")),
        "expected stale cells inside the new viewport to be cleared, rows: {rows:?}"
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn inserting_history_lines_schedules_a_draw() {
    let mut tui = crate::tui::test_support::make_test_tui().expect("test tui");
    let mut draw_rx = tui.draw_tx.subscribe();

    tui.insert_history_lines(vec![Line::from("committed stream line")]);
    tokio::time::advance(std::time::Duration::from_millis(20)).await;

    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_millis(50), draw_rx.recv()).await,
        Ok(Ok(()))
    ));
}
