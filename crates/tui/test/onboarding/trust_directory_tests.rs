use crate::test_backend::VT100Backend;

use super::*;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;
use pretty_assertions::assert_eq;
use ratatui::Terminal;
use std::path::PathBuf;

fn widget(error: Option<String>) -> TrustDirectoryWidget {
    TrustDirectoryWidget {
        cwd: PathBuf::from("/workspace/project"),
        trust_target: PathBuf::from("/workspace/project"),
        show_windows_create_sandbox_hint: false,
        should_quit: false,
        selection: None,
        highlighted: TrustDirectorySelection::Trust,
        error,
    }
}

#[test]
fn release_event_does_not_change_selection() {
    let mut widget = TrustDirectoryWidget {
        cwd: PathBuf::from("."),
        trust_target: PathBuf::from("."),
        show_windows_create_sandbox_hint: false,
        should_quit: false,
        selection: None,
        highlighted: TrustDirectorySelection::Quit,
        error: None,
    };

    let release = KeyEvent {
        kind: KeyEventKind::Release,
        ..KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)
    };
    widget.handle_key_event(release);
    assert_eq!(widget.selection, None);

    let repeat = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
    widget.handle_key_event(repeat);
    assert_eq!(widget.selection, None);

    let press = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    widget.handle_key_event(press);
    assert!(widget.should_quit);
}

#[test]
fn fragmented_terminal_response_cannot_grant_directory_trust() {
    let mut widget = widget(/*error*/ None);
    widget.highlighted = TrustDirectorySelection::Quit;

    // The prefix may have been consumed by the protected-screen input drain, leaving the
    // numeric OSC slot as the first key delivered after the trust prompt becomes active.
    for character in "10;rgb:ffff/ffff/ffff".chars() {
        widget.handle_key_event(KeyEvent::new(KeyCode::Char(character), KeyModifiers::NONE));
    }

    assert_eq!(widget.selection, None);
    assert_eq!(widget.highlighted, TrustDirectorySelection::Trust);

    widget.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(widget.selection, Some(TrustDirectorySelection::Trust));
}

#[test]
fn renders_snapshot_for_git_repo() {
    let widget = widget(/*error*/ None);

    let mut terminal =
        Terminal::new(VT100Backend::new(/*width*/ 70, /*height*/ 14)).expect("terminal");
    terminal
        .draw(|f| (&widget).render_ref(f.area(), f.buffer_mut()))
        .expect("draw");

    insta::assert_snapshot!(terminal.backend());
}

#[test]
fn renders_snapshot_for_remote_git_subdirectory() {
    let widget = TrustDirectoryWidget {
        cwd: PathBuf::from("/srv/remote/project/nested"),
        trust_target: PathBuf::from("/srv/remote/project"),
        ..widget(/*error*/ None)
    };

    let mut terminal =
        Terminal::new(VT100Backend::new(/*width*/ 70, /*height*/ 18)).expect("terminal");
    terminal
        .draw(|f| (&widget).render_ref(f.area(), f.buffer_mut()))
        .expect("draw");

    insta::assert_snapshot!(
        terminal
            .backend()
            .to_string()
            .lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn renders_snapshot_for_trust_error() {
    let widget = widget(Some(
        "Failed to set trust for /workspace/project: config/batchWrite failed in TUI: Invalid configuration: features.fast_mode=true is not supported; allowed set [fast_mode=false]"
            .to_string(),
    ));

    let mut terminal =
        Terminal::new(VT100Backend::new(/*width*/ 70, /*height*/ 18)).expect("terminal");
    terminal
        .draw(|f| (&widget).render_ref(f.area(), f.buffer_mut()))
        .expect("draw");

    insta::assert_snapshot!(terminal.backend());
}
