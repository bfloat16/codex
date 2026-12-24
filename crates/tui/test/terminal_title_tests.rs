use super::MAX_TERMINAL_TITLE_CHARS;
use super::SetWindowTitle;
use super::sanitize_terminal_title;
use crossterm::Command;
use pretty_assertions::assert_eq;

#[test]
fn sanitizes_terminal_title() {
    let sanitized =
        sanitize_terminal_title("  Project\t|\nWorking\x1b\x07\u{009D}\u{009C} |  Thread  ");
    assert_eq!(sanitized, "Project | Working | Thread");
}

#[test]
fn strips_invisible_format_chars_from_terminal_title() {
    let sanitized = sanitize_terminal_title(
        "Pro\u{202E}j\u{2066}e\u{200F}c\u{061C}t\u{200B} \u{FEFF}T\u{2060}itle",
    );
    assert_eq!(sanitized, "Project Title");
}

#[test]
fn truncates_terminal_title() {
    let input = "a".repeat(MAX_TERMINAL_TITLE_CHARS + 10);
    let sanitized = sanitize_terminal_title(&input);
    assert_eq!(sanitized.len(), MAX_TERMINAL_TITLE_CHARS);
}

#[test]
fn truncation_prefers_visible_char_over_pending_space() {
    let input = format!("{} b", "a".repeat(MAX_TERMINAL_TITLE_CHARS - 1));
    let sanitized = sanitize_terminal_title(&input);
    assert_eq!(sanitized.len(), MAX_TERMINAL_TITLE_CHARS);
    assert_eq!(sanitized.chars().last(), Some('b'));
}

#[test]
fn writes_osc_title_with_bel_terminator() {
    let mut out = String::new();
    SetWindowTitle("hello".to_string())
        .write_ansi(&mut out)
        .expect("encode terminal title");
    assert_eq!(out, "\x1b]0;hello\x07");
}
