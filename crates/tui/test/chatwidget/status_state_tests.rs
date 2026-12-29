use pretty_assertions::assert_eq;

use super::*;
use crate::status_indicator_widget::BannerTransferDirection;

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

#[test]
fn banner_metrics_dedupes_anthropic_dual_reasoning_deltas_and_calibrates_monotonically() {
    let mut state = StatusState::default();
    let t0 = Instant::now();
    state.reset_banner_metrics(/*baseline_total_output_tokens*/ Some(1_000));

    // Request starts sending -> arrow up.
    let snap = state.on_model_request_progress(
        ModelRequestProgressPhase::Sending,
        /*received_bytes*/ 0,
        t0,
    );
    assert_eq!(snap.direction, BannerTransferDirection::Sending);
    assert_eq!(snap.target_output_units, 0);

    // Headers arrive with received_bytes == 0 -> still awaiting first payload byte (arrow up).
    let snap = state.on_model_request_progress(
        ModelRequestProgressPhase::Receiving,
        /*received_bytes*/ 0,
        t0,
    );
    assert_eq!(snap.direction, BannerTransferDirection::Sending);

    // Anthropic thinking_delta emits BOTH summary and raw deltas for the same item_id.
    let snap = state.on_banner_reasoning_started(t0);
    assert_eq!(snap.direction, BannerTransferDirection::Receiving);
    assert!(matches!(snap.thinking, Some(ThinkingPhase::Active { .. })));

    state.on_banner_reasoning_summary_delta("msg-thinking-0", /*bytes*/ 40, t0);
    let snap = state.on_banner_reasoning_raw_delta("msg-thinking-0", /*bytes*/ 40, t0);
    // Counted once (40 byte-units = 10 tokens), NOT doubled to 80!
    assert_eq!(snap.target_output_units, 40);

    // Reasoning completes -> thinking enters Finished phase; text delta adds on top.
    let snap = state.on_banner_reasoning_completed(t0 + std::time::Duration::from_secs(3));
    assert!(matches!(
        snap.thinking,
        Some(ThinkingPhase::Finished { .. })
    ));

    let snap =
        state.on_banner_text_delta(/*bytes*/ 80, t0 + std::time::Duration::from_secs(3));
    assert_eq!(snap.target_output_units, 120);

    // Real output_tokens from ThreadTokenUsageUpdated calibrates upward monotonically.
    // Thread total went from 1_000 -> 1_050 (delta = 50 tokens = 200 units > 120).
    let snap = state.on_banner_token_usage_updated(
        /*total_output_tokens*/ 1_050, /*last_output_tokens*/ 50,
    );
    assert_eq!(snap.target_output_units, 200);

    // Duplicate TokenCount notification with same total is idempotent.
    let snap = state.on_banner_token_usage_updated(
        /*total_output_tokens*/ 1_050, /*last_output_tokens*/ 50,
    );
    assert_eq!(snap.target_output_units, 200);

    // Next API request in the same turn switches arrow back to Sending (↑) while keeping tokens.
    let snap = state.on_model_request_progress(
        ModelRequestProgressPhase::Sending,
        /*received_bytes*/ 0,
        t0 + std::time::Duration::from_secs(4),
    );
    assert_eq!(snap.direction, BannerTransferDirection::Sending);
    assert_eq!(snap.target_output_units, 200);

    // Live estimate exceeding real usage never jumps backwards.
    let snap =
        state.on_banner_text_delta(/*bytes*/ 120, t0 + std::time::Duration::from_secs(5));
    assert_eq!(snap.target_output_units, 320);
    let snap = state.on_banner_token_usage_updated(
        /*total_output_tokens*/ 1_070, /*last_output_tokens*/ 20,
    );
    assert_eq!(snap.target_output_units, 320);
}

#[test]
fn banner_metrics_supports_openai_raw_only_reasoning_and_tool_patch_deltas() {
    let mut state = StatusState::default();
    let t0 = Instant::now();
    state.reset_banner_metrics(/*baseline_total_output_tokens*/ None);

    // OpenAI-compatible model emitting only raw reasoning deltas (even when raw display is off).
    let snap = state.on_banner_reasoning_raw_delta("rs-1", /*bytes*/ 64, t0);
    assert_eq!(snap.direction, BannerTransferDirection::Receiving);
    assert_eq!(snap.target_output_units, 64);
    assert!(matches!(snap.thinking, Some(ThinkingPhase::Active { .. })));

    // apply_patch streaming diff finishes active thinking and adds diff bytes.
    let snap = state.on_banner_file_change_patch_updated(
        "patch-1",
        /*total_diff_bytes*/ 100,
        t0 + std::time::Duration::from_secs(2),
    );
    assert!(matches!(
        snap.thinking,
        Some(ThinkingPhase::Finished { .. })
    ));
    assert_eq!(snap.target_output_units, 164);

    // Tool execution keeps arrow pointing down (↓).
    let snap =
        state.on_banner_tool_activity_started("tool-a", t0 + std::time::Duration::from_secs(3));
    assert_eq!(snap.direction, BannerTransferDirection::Receiving);
    state.on_banner_tool_activity_started("tool-b", t0 + std::time::Duration::from_secs(3));
    let partial = state
        .on_banner_tool_completed("tool-a")
        .expect("first completion");
    assert_eq!(partial, snap);
    let done = state
        .on_banner_tool_completed("tool-b")
        .expect("last completion");
    assert_eq!(
        done,
        BannerStatusSnapshot {
            mode: BannerSpinnerMode::Responding,
            has_active_tools: false,
            ..snap
        }
    );
}
