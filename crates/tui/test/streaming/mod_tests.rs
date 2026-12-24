use super::*;
use pretty_assertions::assert_eq;
use ratatui::text::Line;
use std::path::PathBuf;

fn test_cwd() -> PathBuf {
    // These tests only need a stable absolute cwd; using temp_dir() avoids baking Unix- or
    // Windows-specific root semantics into the fixtures.
    std::env::temp_dir()
}

#[test]
fn drain_n_clamps_to_available_lines() {
    let mut state = StreamState::new(/*width*/ None, &test_cwd());
    state.enqueue(vec![HyperlinkLine::new(Line::from("one"))]);

    let drained = state.drain_n(/*max_lines*/ 8);
    assert_eq!(drained, vec![HyperlinkLine::new(Line::from("one"))]);
    assert!(state.is_idle());
}
