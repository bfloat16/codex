use super::BannerStatusSnapshot;
use super::CompactionStatusKind;
use super::StatusState;
use codex_app_server_protocol::ModelRequestProgressPhase;
use pretty_assertions::assert_eq;
use std::time::Instant;

#[test]
fn manual_compaction_keeps_spinner_across_turn_start() {
    let mut state = StatusState::default();
    let submitted = state.begin_compaction(CompactionStatusKind::Local);
    let started = state.reset_banner_metrics(Some(400));
    let sending = state.on_model_request_progress(
        ModelRequestProgressPhase::Sending,
        /*received_bytes*/ 0,
        Instant::now(),
    );
    let (_, finished) = state.finish_compaction().unwrap();
    let next_turn = state.reset_banner_metrics(Some(420));
    assert_eq!(next_turn, BannerStatusSnapshot::default());

    insta::assert_snapshot!(
        [
            ("/compact", submitted),
            ("turn/started", started),
            ("sending", sending),
            ("finished", finished),
            ("next turn", next_turn),
        ]
        .map(|(event, banner)| {
            format!("{event}: {:?} {}", banner.mode, banner.direction.arrow())
        })
        .join("\n")
    );
}

#[test]
fn yield_status_clears_on_wakeup_next_request_or_turn_reset() {
    let now = Instant::now();
    let mut state = StatusState::default();
    let before = state.on_banner_text_delta(/*bytes*/ 100, now);
    for phase in [
        ModelRequestProgressPhase::YieldEnded,
        ModelRequestProgressPhase::Sending,
    ] {
        let waiting = state.on_model_request_progress(
            ModelRequestProgressPhase::YieldStarted,
            /*received_bytes*/ 0,
            now,
        );
        assert_eq!(
            waiting,
            BannerStatusSnapshot {
                yielding: true,
                ..before
            }
        );
        let resumed = state.on_model_request_progress(phase, /*received_bytes*/ 0, now);
        assert!(!resumed.yielding);
    }
    state.on_model_request_progress(
        ModelRequestProgressPhase::YieldStarted,
        /*received_bytes*/ 0,
        now,
    );
    assert_eq!(
        state.reset_banner_metrics(/*baseline_total_output_tokens*/ None),
        BannerStatusSnapshot::default()
    );
}

#[tokio::test]
async fn live_yield_restores_hidden_banner_and_interrupt_clears_it() -> std::io::Result<()> {
    use crate::chatwidget::TurnAbortReason;
    use crate::chatwidget::test_support::configured_widget;
    use crate::chatwidget::test_support::draw_bottom_pane;
    use codex_app_server_protocol::ModelRequestProgressNotification;
    use codex_app_server_protocol::ServerNotification;

    let home = tempfile::tempdir()?;
    let (mut widget, _rx) = configured_widget(home.path()).await?;
    let progress = |id: &str, phase| {
        ServerNotification::ModelRequestProgress(ModelRequestProgressNotification {
            thread_id: String::new(),
            turn_id: id.into(),
            phase,
            sent_bytes: 0,
            received_bytes: 0,
        })
    };
    widget.turn_lifecycle.last_turn_id = Some("active".into());
    widget.on_task_started();
    widget.bottom_pane.hide_status_indicator();
    widget.handle_server_notification(
        progress("active", ModelRequestProgressPhase::YieldStarted),
        /*replay_kind*/ None,
    );
    assert!(draw_bottom_pane(&widget.bottom_pane, /*width*/ 90).contains("Codex · Waiting…"));
    widget.on_interrupted_turn(TurnAbortReason::Interrupted);
    widget.turn_lifecycle.last_turn_id = Some("next".into());
    widget.on_task_started();
    widget.handle_server_notification(
        progress("active", ModelRequestProgressPhase::YieldStarted),
        /*replay_kind*/ None,
    );
    assert!(!draw_bottom_pane(&widget.bottom_pane, /*width*/ 90).contains("Codex · Waiting…"));
    Ok(())
}
