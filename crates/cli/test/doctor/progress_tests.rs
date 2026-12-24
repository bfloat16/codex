use super::*;

#[test]
fn progress_is_quiet_for_json() {
    assert!(!should_show_progress(
        /*json*/ true,
        Some("xterm-256color"),
        /*stderr_is_tty*/ true,
    ));
}

#[test]
fn progress_is_quiet_for_non_tty() {
    assert!(!should_show_progress(
        /*json*/ false,
        Some("xterm-256color"),
        /*stderr_is_tty*/ false,
    ));
}

#[test]
fn progress_is_quiet_for_dumb_terminal() {
    assert!(!should_show_progress(
        /*json*/ false,
        Some("dumb"),
        /*stderr_is_tty*/ true,
    ));
}

#[test]
fn progress_is_shown_for_human_tty_output() {
    assert!(should_show_progress(
        /*json*/ false,
        Some("xterm-256color"),
        /*stderr_is_tty*/ true,
    ));
}
