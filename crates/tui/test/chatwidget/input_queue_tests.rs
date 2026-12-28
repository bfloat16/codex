use pretty_assertions::assert_eq;

use super::*;

#[test]
fn preview_keeps_queue_categories_separate() {
    let mut state = InputQueueState::default();
    state
        .queued_user_messages
        .push_back(UserMessage::from("queued").into());
    state
        .rejected_steers_queue
        .push_back(UserMessage::from("rejected"));
    state.pending_steers.push_back(PendingSteer {
        client_id: "test-submission".to_string(),
        user_message: UserMessage::from("pending"),
        history_record: UserMessageHistoryRecord::UserMessageText,
        compare_key: crate::chatwidget::user_messages::PendingSteerCompareKey {
            message: "pending".to_string(),
            image_count: 0,
            audio_count: 0,
        },
    });

    assert_eq!(
        state.preview(),
        PendingInputPreview {
            queued_messages: vec!["queued".to_string()],
            pending_steers: vec!["pending".to_string()],
            rejected_steers: vec!["rejected".to_string()],
        }
    );
}

#[test]
fn clear_resets_all_input_queues() {
    let mut state = InputQueueState::default();
    state
        .queued_user_messages
        .push_back(UserMessage::from("queued").into());
    state
        .rejected_steers_queue
        .push_back(UserMessage::from("rejected"));
    state.user_turn_pending_start = true;
    state.submit_pending_steers_after_interrupt = true;

    state.clear();

    assert!(state.queued_user_messages.is_empty());
    assert!(state.queued_user_message_history_records.is_empty());
    assert!(!state.user_turn_pending_start);
    assert!(state.rejected_steers_queue.is_empty());
    assert!(state.rejected_steer_history_records.is_empty());
    assert!(state.pending_steers.is_empty());
    assert!(!state.submit_pending_steers_after_interrupt);
}
