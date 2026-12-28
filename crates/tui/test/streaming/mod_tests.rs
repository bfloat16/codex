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

fn plain_text(lines: &[HyperlinkLine]) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            line.line
                .spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        })
        .collect()
}

#[test]
fn stream_controller_renders_unterminated_deltas_live_and_hands_off_cleanly() {
    let mut controller = controller::StreamController::new_with_inline_visualizations(
        Some(80),
        &test_cwd(),
        crate::history_cell::HistoryRenderMode::Rich,
        /*inline_visualization_context*/ None,
    );

    assert!(!controller.push("Hello"));
    assert_eq!(plain_text(&controller.current_tail_lines()), vec!["Hello"]);
    assert!(controller.tail_starts_stream());

    assert!(!controller.push(" world"));
    assert_eq!(
        plain_text(&controller.current_tail_lines()),
        vec!["Hello world"]
    );

    // Committing a newline enqueues the line while keeping it visible in the tail
    // until CommitTick emits it to scrollback.
    assert!(controller.push("\n"));
    assert_eq!(
        plain_text(&controller.current_tail_lines()),
        vec!["Hello world"]
    );

    let (emitted, idle) = controller.on_commit_tick();
    assert!(emitted.is_some());
    assert!(idle);
    assert!(controller.current_tail_lines().is_empty());
    assert!(!controller.tail_starts_stream());

    // Subsequent partial paragraph streams immediately as a continuation tail.
    assert!(!controller.push("\nSecond"));
    assert_eq!(
        plain_text(&controller.current_tail_lines()),
        vec!["", "Second"]
    );
}
