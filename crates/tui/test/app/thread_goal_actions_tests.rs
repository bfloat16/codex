use crate::history_cell::HistoryCell;
use pretty_assertions::assert_eq;
use ratatui::layout::Rect;

use super::*;

#[test]
fn thread_goal_error_message_explains_temporary_session() {
    let err = color_eyre::eyre::eyre!(
        "thread/goal/get failed: ephemeral thread does not support goals: thread-1"
    )
    .wrap_err("thread/goal/get failed in TUI");

    assert_eq!(
        thread_goal_error_message("read", &err),
        EPHEMERAL_THREAD_GOAL_ERROR_MESSAGE
    );
}

#[test]
fn thread_goal_ephemeral_error_message_renders_snapshot() {
    let err = color_eyre::eyre::eyre!(
        "thread/goal/get failed: ephemeral thread does not support goals: thread-1"
    )
    .wrap_err("thread/goal/get failed in TUI");
    let cell = crate::history_cell::new_error_event(thread_goal_error_message("read", &err));
    let width = 72;
    let height = 6;
    let backend = crate::test_backend::VT100Backend::new(width, height);
    let mut terminal = crate::custom_terminal::Terminal::with_options(backend).expect("terminal");
    terminal.set_viewport_area(Rect::new(0, height - 1, width, 1));

    crate::insert_history::insert_history_lines(&mut terminal, cell.display_lines(/*width*/ width))
        .expect("insert history lines");

    insta::assert_snapshot!(terminal.backend());
}

#[test]
fn thread_goal_error_message_preserves_generic_failure_context() {
    let err =
        color_eyre::eyre::eyre!("server disappeared").wrap_err("thread/goal/get failed in TUI");

    assert_eq!(
        thread_goal_error_message("read", &err),
        "Failed to read thread goal: thread/goal/get failed in TUI"
    );
}

#[test]
fn completed_goal_does_not_require_replace_confirmation() {
    assert!(!should_confirm_before_replacing_goal(&test_goal(
        ThreadGoalStatus::Complete
    )));
}

#[test]
fn unfinished_goals_require_replace_confirmation() {
    for status in [
        ThreadGoalStatus::Active,
        ThreadGoalStatus::Paused,
        ThreadGoalStatus::Blocked,
        ThreadGoalStatus::UsageLimited,
        ThreadGoalStatus::BudgetLimited,
    ] {
        assert!(should_confirm_before_replacing_goal(&test_goal(status)));
    }
}

fn test_goal(status: ThreadGoalStatus) -> ThreadGoal {
    ThreadGoal {
        thread_id: ThreadId::new().to_string(),
        objective: "Finish the thing.".to_string(),
        status,
        token_budget: None,
        tokens_used: 0,
        time_used_seconds: 0,
        created_at: 1_776_272_400,
        updated_at: 1_776_272_460,
    }
}
