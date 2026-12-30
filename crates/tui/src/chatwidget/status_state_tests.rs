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
