use super::*;
use crate::context::BackgroundTaskNotification;
use crate::session::NotificationPriority;
use crate::session::TurnInput;
use crate::session::tests::make_session_and_context;
use crate::state::ActiveTurn;
use codex_protocol::user_input::UserInput;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn yield_wakes_for_queued_and_new_input_without_consuming_it() {
    let (session, _) = make_session_and_context().await;
    let turn = ActiveTurn::default();
    let state = turn.turn_state.clone();
    *session.active_turn.lock().await = Some(turn);
    let cancel = CancellationToken::new();
    let tasks = &session.services.mcp_background_tasks;
    tasks
        .register_running(
            "task".into(),
            "server".into(),
            "query".into(),
            /*arguments_preview*/ None,
        )
        .await;
    let idle = session.yield_for_background_work(&cancel).await;
    assert!(idle.contains("No background work"));
    tasks.background_foreground_tasks().await;
    let queue = &session.input_queue;
    let wait = session.yield_for_background_work(&cancel);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    let steer = TurnInput::UserInput {
        content: vec![UserInput::Text {
            text: "change direction".into(),
            text_elements: vec![],
        }],
        client_id: None,
        acceptance_order: None,
    };
    queue
        .extend_pending_input_for_turn_state_and_notify(&state, vec![steer.clone()])
        .await;
    let ready = wait.await;
    assert_ne!(ready, idle);
    assert_eq!(session.yield_for_background_work(&cancel).await, ready);
    assert_eq!(
        queue.get_pending_input(&session.active_turn).await.0,
        vec![steer]
    );

    // The last task is terminal but still publishing its report.
    let delivery = queue.background_deliveries.token();
    tasks.stop_task("task").await;
    assert_eq!(session.running_background_count().await, 0);
    let wait = session.yield_for_background_work(&cancel);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    let event = BackgroundTaskNotification::monitor_event(
        "watch", "call", "build", "ready", /*omitted*/ 0,
    );
    queue
        .enqueue_background_notification(event.clone(), NotificationPriority::Next)
        .await;
    drop(delivery);
    assert_eq!(wait.await, ready);
    assert_eq!(session.yield_for_background_work(&cancel).await, ready);
    assert_eq!(
        queue.get_pending_input(&session.active_turn).await.0,
        vec![TurnInput::ResponseItem(
            ContextualUserFragment::into(event).into()
        )]
    );
    assert!(!queue.has_trigger_turn_background_notifications().await);
}

#[tokio::test]
async fn checkpoint_and_cancellation_do_not_stop_the_underlying_task() {
    let (session, _) = make_session_and_context().await;
    let tasks = &session.services.mcp_background_tasks;
    let task = tasks
        .register_running(
            "task".into(),
            "server".into(),
            "query".into(),
            /*arguments_preview*/ None,
        )
        .await;
    tasks.background_foreground_tasks().await;
    tokio::time::pause();
    let cancel = CancellationToken::new();
    let wait = session.yield_for_background_work(&cancel);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    tokio::time::advance(WAIT_LIMIT).await;
    assert!(wait.await.contains("checkpoint"));
    let wait = session.yield_for_background_work(&cancel);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    cancel.cancel();
    assert_eq!(wait.await, "Wait interrupted.");
    assert!(!task.abort_token.is_cancelled());
    assert_eq!(session.running_background_count().await, 1);
    let fresh = CancellationToken::new();
    let wait = session.yield_for_background_work(&fresh);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    assert!(session.stop_mcp_task("task").await);
    assert!(wait.await.contains("stopped"));
    assert_eq!(session.running_background_count().await, 0);
}
