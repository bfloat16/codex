use super::GoalStatusState;
use super::active_goal_usage;
use super::completed_goal_usage;
use super::stopped_goal_budget_usage;
use crate::bottom_pane::GoalStatusIndicator;
use codex_app_server_protocol::ThreadGoal as AppThreadGoal;
use codex_app_server_protocol::ThreadGoalStatus as AppThreadGoalStatus;
use std::time::Duration;
use std::time::Instant;

#[test]
fn active_goal_usage_prefers_token_budget() {
    assert_eq!(
        active_goal_usage(
            Some(50_000),
            /*tokens_used*/ 12_500,
            /*time_used_seconds*/ 90
        ),
        Some("12.5K / 50K".to_string())
    );
}

#[test]
fn active_goal_usage_reports_time_without_budget() {
    assert_eq!(
        active_goal_usage(
            /*token_budget*/ None, /*tokens_used*/ 12_500,
            /*time_used_seconds*/ 120,
        ),
        Some("2m".to_string())
    );
}

#[test]
fn stopped_goal_budget_usage_reports_budgeted_tokens() {
    assert_eq!(
        stopped_goal_budget_usage(Some(50_000), /*tokens_used*/ 63_876),
        Some("63.9K / 50K tokens".to_string())
    );
}

#[test]
fn stopped_goal_budget_usage_omits_unbudgeted_usage() {
    assert_eq!(
        stopped_goal_budget_usage(/*token_budget*/ None, /*tokens_used*/ 12_500),
        None
    );
}

#[test]
fn completed_goal_usage_reports_tokens_when_budgeted() {
    assert_eq!(
        completed_goal_usage(
            Some(50_000),
            /*tokens_used*/ 40_000,
            /*time_used_seconds*/ 120,
        ),
        "40K tokens".to_string()
    );
}

#[test]
fn completed_goal_usage_reports_time_without_token_budget() {
    assert_eq!(
        completed_goal_usage(
            /*token_budget*/ None, /*tokens_used*/ 40_000,
            /*time_used_seconds*/ 36_720,
        ),
        "10h 12m".to_string()
    );
}

#[test]
fn active_goal_status_includes_current_turn_elapsed_time() {
    let observed_at = Instant::now();
    let state = active_goal_state(observed_at, /*time_used_seconds*/ 60);

    assert_eq!(
        state.indicator(
            observed_at + Duration::from_secs(60),
            Some(observed_at - Duration::from_secs(120)),
        ),
        Some(GoalStatusIndicator::Active {
            usage: Some("2m".to_string())
        })
    );
}

#[test]
fn active_goal_status_does_not_count_idle_time_before_turn_start() {
    let observed_at = Instant::now();
    let active_turn_started_at = observed_at + Duration::from_secs(120);
    let state = active_goal_state(observed_at, /*time_used_seconds*/ 60);

    assert_eq!(
        state.indicator(
            active_turn_started_at + Duration::from_secs(60),
            Some(active_turn_started_at),
        ),
        Some(GoalStatusIndicator::Active {
            usage: Some("2m".to_string())
        })
    );
}

fn active_goal_state(observed_at: Instant, time_used_seconds: i64) -> GoalStatusState {
    GoalStatusState::new(
        AppThreadGoal {
            thread_id: "thread".to_string(),
            objective: "do the thing".to_string(),
            status: AppThreadGoalStatus::Active,
            token_budget: None,
            tokens_used: 0,
            time_used_seconds,
            created_at: 1,
            updated_at: 1,
        },
        observed_at,
    )
}
