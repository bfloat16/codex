use super::*;

#[test]
fn side_return_shortcuts_match_ctrl_c_and_ctrl_d() {
    assert!(side_return_shortcut_matches(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    )));
    assert!(side_return_shortcut_matches(KeyEvent::new(
        KeyCode::Char('C'),
        KeyModifiers::CONTROL,
    )));
    assert!(side_return_shortcut_matches(KeyEvent::new(
        KeyCode::Char('d'),
        KeyModifiers::CONTROL,
    )));
    assert!(side_return_shortcut_matches(KeyEvent::new(
        KeyCode::Char('D'),
        KeyModifiers::CONTROL,
    )));
    assert!(!side_return_shortcut_matches(KeyEvent::new_with_kind(
        KeyCode::Esc,
        KeyModifiers::NONE,
        KeyEventKind::Press,
    )));
    assert!(!side_return_shortcut_matches(KeyEvent::new_with_kind(
        KeyCode::Esc,
        KeyModifiers::NONE,
        KeyEventKind::Release,
    )));
}
