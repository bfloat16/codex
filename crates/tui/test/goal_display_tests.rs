use super::*;
use codex_app_server_protocol::ThreadGoal;
use codex_app_server_protocol::ThreadGoalStatus;
use pretty_assertions::assert_eq;

#[test]
fn format_goal_elapsed_seconds_is_compact() {
    assert_eq!(format_goal_elapsed_seconds(/*seconds*/ 0), "0s");
    assert_eq!(format_goal_elapsed_seconds(/*seconds*/ 59), "59s");
    assert_eq!(format_goal_elapsed_seconds(/*seconds*/ 60), "1m");
    assert_eq!(format_goal_elapsed_seconds(30 * 60), "30m");
    assert_eq!(format_goal_elapsed_seconds(90 * 60), "1h 30m");
    assert_eq!(format_goal_elapsed_seconds(2 * 60 * 60), "2h");
    let just_before_one_day = 24 * 60 * 60 - 1;
    assert_eq!(format_goal_elapsed_seconds(just_before_one_day), "23h 59m");

    let one_day = 24 * 60 * 60;
    assert_eq!(format_goal_elapsed_seconds(one_day), "1d 0h 0m");

    let almost_three_days = 2 * 24 * 60 * 60 + 23 * 60 * 60 + 42 * 60;
    assert_eq!(format_goal_elapsed_seconds(almost_three_days), "2d 23h 42m");
}

fn test_thread_goal(token_budget: Option<i64>, tokens_used: i64) -> ThreadGoal {
    ThreadGoal {
        thread_id: "thread-1".to_string(),
        objective: "Complete the task described in ../gameboy-long-running-prompt5.txt".to_string(),
        status: ThreadGoalStatus::BudgetLimited,
        token_budget,
        tokens_used,
        time_used_seconds: 120,
        created_at: 0,
        updated_at: 0,
    }
}

#[test]
fn goal_usage_summary_formats_time_and_budgeted_tokens() {
    assert_eq!(
        goal_usage_summary(&test_thread_goal(
            /*token_budget*/ Some(50_000),
            /*tokens_used*/ 63_876,
        )),
        "Objective: Complete the task described in ../gameboy-long-running-prompt5.txt Time: 2m. Tokens: 63.9K/50K."
    );
}
