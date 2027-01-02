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
    let (session, context) = make_session_and_context().await;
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
    let idle = session.yield_for_background_work(&context, &cancel).await;
    assert!(idle.contains("No background work"));
    tasks.background_foreground_tasks().await;
    let queue = &session.input_queue;
    let wait = session.yield_for_background_work(&context, &cancel);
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
    assert_eq!(
        session.yield_for_background_work(&context, &cancel).await,
        ready
    );
    assert_eq!(
        queue.get_pending_input(&session.active_turn).await.0,
        vec![steer]
    );

    // The last task is terminal but still publishing its report.
    let delivery = queue.background_deliveries.token();
    tasks.stop_task("task").await;
    assert_eq!(session.running_background_count().await, 0);
    let wait = session.yield_for_background_work(&context, &cancel);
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
    assert_eq!(
        session.yield_for_background_work(&context, &cancel).await,
        ready
    );
    assert_eq!(
        queue.get_pending_input(&session.active_turn).await.0,
        vec![TurnInput::ResponseItem(
            ContextualUserFragment::into(event).into()
        )]
    );
    assert!(!queue.has_trigger_turn_background_notifications().await);
}

#[tokio::test]
async fn long_wait_stays_parked_until_cancelled_without_stopping_the_task() {
    let (session, context) = make_session_and_context().await;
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
    let wait = session.yield_for_background_work(&context, &cancel);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    tokio::time::advance(std::time::Duration::from_secs(/*secs*/ 900)).await;
    assert!(futures::poll!(&mut wait).is_pending());
    assert!(!session.input_queue.background_waiters.is_empty());
    cancel.cancel();
    assert_eq!(wait.await, "Wait interrupted.");
    assert!(session.input_queue.background_waiters.is_empty());
    assert!(!task.abort_token.is_cancelled());
    assert_eq!(session.running_background_count().await, 1);
    let fresh = CancellationToken::new();
    let wait = session.yield_for_background_work(&context, &fresh);
    tokio::pin!(wait);
    assert!(futures::poll!(&mut wait).is_pending());
    assert!(session.stop_mcp_task("task").await);
    assert!(wait.await.contains("stopped"));
    assert_eq!(session.running_background_count().await, 0);
}

#[tokio::test]
async fn mcp_monitor_wakes_its_owner_before_the_frontend_reads_progress() {
    use codex_protocol::protocol::Event;
    use codex_protocol::protocol::EventMsg;
    use codex_protocol::protocol::McpToolCallProgressEvent;
    use std::sync::Arc;

    let (session, context) = make_session_and_context().await;
    let session = Arc::new(session);
    *session.active_turn.lock().await = Some(ActiveTurn::default());
    let tasks = &session.services.mcp_background_tasks;
    tasks
        .register_running(
            "call".into(),
            "server".into(),
            "tool".into(),
            /*arguments_preview*/ None,
        )
        .await;
    session
        .start_monitor("watch", "call", "build", /*timeout*/ None)
        .await
        .unwrap();
    let (tx, rx) = async_channel::unbounded();
    let sender = tasks.event_sender(tx);
    let progress = McpToolCallProgressEvent {
        call_id: "call".into(),
        message: "ready".into(),
        progress: Some(1.0),
        total: Some(2.0),
    };
    sender
        .send(Event {
            id: String::new(),
            msg: EventMsg::McpToolCallProgress(progress.clone()),
        })
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(/*secs*/ 5),
        session.yield_for_background_work(&context, &cancel),
    )
    .await
    .unwrap();
    let expected = BackgroundTaskNotification::monitor_event(
        "watch", "watch", "build", "ready", /*omitted*/ 0,
    );
    assert_eq!(
        session
            .input_queue
            .get_pending_input(&session.active_turn)
            .await
            .0,
        vec![TurnInput::ResponseItem(
            ContextualUserFragment::into(expected).into()
        )]
    );
    let EventMsg::McpToolCallProgress(forwarded) = rx.recv().await.unwrap().msg else {
        panic!("expected MCP progress");
    };
    assert_eq!(forwarded, progress);
    tasks.stop_all_tasks().await;
}
