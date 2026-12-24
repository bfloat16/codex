use codex_protocol::approvals::GuardianCommandSource;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;

use super::*;

fn denied_event(id: usize) -> GuardianAssessmentEvent {
    GuardianAssessmentEvent {
        review_reason: None,
        id: format!("review-{id}"),
        target_item_id: None,
        plugin_id: None,
        script_path: None,
        turn_id: "turn-1".to_string(),
        started_at_ms: 0,
        completed_at_ms: Some(1),
        status: GuardianAssessmentStatus::Denied,
        risk_level: None,
        user_authorization: None,
        rationale: Some(format!("rationale {id}")),
        decision_source: None,
        action: GuardianAssessmentAction::Command {
            source: GuardianCommandSource::Shell,
            command: format!("rm -rf /tmp/test-{id}"),
            cwd: test_path_buf("/tmp").abs().into(),
        },
    }
}

#[test]
fn keeps_only_ten_most_recent_denials() {
    let mut denials = RecentAutoReviewDenials::default();
    for id in 0..12 {
        denials.push(denied_event(id));
    }

    let ids = denials
        .entries()
        .map(|entry| entry.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        vec![
            "review-11",
            "review-10",
            "review-9",
            "review-8",
            "review-7",
            "review-6",
            "review-5",
            "review-4",
            "review-3",
            "review-2",
        ]
    );
}
