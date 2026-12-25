use super::*;

#[test]
fn include_turns_fallback_detection_handles_unmaterialized_and_ephemeral_threads() {
    let unmaterialized = color_eyre::eyre::eyre!(
        "thread/read failed during TUI session lookup: thread/read failed: thread thr_123 is not materialized yet; includeTurns is unavailable before first user message"
    );
    let ephemeral = color_eyre::eyre::eyre!(
        "thread/read failed during TUI session lookup: thread/read failed: ephemeral threads do not support includeTurns"
    );

    assert!(App::can_fallback_from_include_turns_error(&unmaterialized));
    assert!(App::can_fallback_from_include_turns_error(&ephemeral));
}
