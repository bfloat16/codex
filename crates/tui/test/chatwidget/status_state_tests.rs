use pretty_assertions::assert_eq;

use super::*;

#[test]
fn guardian_status_aggregates_parallel_reviews() {
    let mut state = PendingGuardianReviewStatus::default();
    state.start_or_update("a".to_string(), "first".to_string());
    state.start_or_update("b".to_string(), "second".to_string());

    assert_eq!(
        state.status_indicator_state(),
        Some(StatusIndicatorState {
            header: "Reviewing 2 approval requests".to_string(),
            details: Some("• first\n• second".to_string()),
            details_max_lines: 4,
        })
    );
}

#[test]
fn retry_status_header_is_taken_once() {
    let mut state = StatusState::default();
    state.current_status.header = "Thinking".to_string();

    state.remember_retry_status_header();

    assert_eq!(
        state.take_retry_status_header(),
        Some("Thinking".to_string())
    );
    assert_eq!(state.take_retry_status_header(), None);
}

#[test]
fn waiting_status_restores_updates_after_all_waiters_finish() {
    let mut state = StatusState::default();
    state.current_status.header = "Thinking".to_string();

    assert_eq!(state.begin_waiting().header, "Waiting");
    state.set_status(StatusIndicatorState {
        header: "Checking files".to_string(),
        details: None,
        details_max_lines: 1,
    });
    assert_eq!(state.current_status.header, "Waiting");
    assert_eq!(
        state.finish_waiting(),
        Some(StatusIndicatorState {
            header: "Checking files".to_string(),
            details: None,
            details_max_lines: 1,
        })
    );
    assert_eq!(state.current_status.header, "Checking files");
}
