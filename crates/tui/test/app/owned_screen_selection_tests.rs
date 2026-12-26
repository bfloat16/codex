use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::layout::Rect;

use super::ScreenTextSelection;
use super::SelectionRelease;

fn make_buffer(lines: &[&str]) -> (Rect, Buffer) {
    let width = lines.iter().map(|line| line.len()).max().unwrap_or(1) as u16;
    let height = lines.len().max(1) as u16;
    let area = Rect::new(0, 0, width, height);
    let mut buffer = Buffer::empty(area);
    for (row, line) in lines.iter().enumerate() {
        buffer.set_string(0, row as u16, line, ratatui::style::Style::default());
    }
    (area, buffer)
}

#[test]
fn double_click_and_drag_extends_by_word_and_copies_on_release() {
    let (area, mut buffer) = make_buffer(&["hello world foo bar"]);
    let mut sel = ScreenTextSelection::default();
    sel.capture_and_render(area, &mut buffer);

    assert!(sel.left_down(area, Position::new(1, 0), /*click_count*/ 2));
    assert!(sel.has_selection());
    assert!(sel.left_drag(area, Position::new(8, 0)));
    let SelectionRelease::Copy(text) = sel.left_up(area, Position::new(8, 0)) else {
        panic!("expected Copy on release");
    };
    assert_eq!(text, "hello world");
    // Auto-copy on release preserves highlight until cleared or Ctrl+C.
    assert!(sel.has_selection());
    assert_eq!(sel.copy_and_clear(), Some("hello world".to_string()));
    assert!(!sel.has_selection());
}

#[test]
fn triple_click_and_drag_extends_by_line() {
    let (area, mut buffer) = make_buffer(&["first line", "second line", "third line"]);
    let mut sel = ScreenTextSelection::default();
    sel.capture_and_render(area, &mut buffer);

    assert!(sel.left_down(area, Position::new(2, 0), /*click_count*/ 3));
    assert!(sel.left_drag(area, Position::new(1, 1)));
    let SelectionRelease::Copy(text) = sel.left_up(area, Position::new(1, 1)) else {
        panic!("expected Copy on triple-click drag release");
    };
    assert_eq!(text, "first line\nsecond line");
}

#[test]
fn double_or_triple_click_on_blank_or_whitespace_leaves_no_ghost_selection() {
    let (area, mut buffer) = make_buffer(&["hello   world", "             "]);
    let mut sel = ScreenTextSelection::default();
    sel.capture_and_render(area, &mut buffer);

    assert!(!sel.left_down(area, Position::new(6, 0), /*click_count*/ 2));
    assert!(!sel.has_selection());

    assert!(!sel.left_down(area, Position::new(2, 1), /*click_count*/ 3));
    assert!(!sel.has_selection());
}

#[test]
fn finish_lost_drag_copies_active_drag_and_clears_pointer_state() {
    let (area, mut buffer) = make_buffer(&["alpha beta"]);
    let mut sel = ScreenTextSelection::default();
    sel.capture_and_render(area, &mut buffer);

    assert!(sel.left_down(area, Position::new(0, 0), /*click_count*/ 1));
    assert!(sel.left_drag(area, Position::new(4, 0)));
    assert!(sel.is_dragging());

    let SelectionRelease::Copy(text) = sel.finish_lost_drag() else {
        panic!("expected Copy on lost drag recovery");
    };
    assert_eq!(text, "alpha");
    assert!(!sel.is_dragging());
    assert!(sel.has_selection());
}
