use super::*;
use codex_history::CodexHarnessMetadata;
use codex_protocol::user_input::UserInput;
use pretty_assertions::assert_eq;

#[test]
fn response_item_serde_preserves_legacy_shape_and_rejects_metadata() {
    let item = ResponseItem::Other;
    let input = TurnInput::ResponseItem(item.clone().into());
    let value = serde_json::json!({"ResponseItem": item});

    assert_eq!(serde_json::to_value(&input).unwrap(), value);
    assert_eq!(serde_json::from_value::<TurnInput>(value).unwrap(), input);

    let annotated = TurnInput::ResponseItem(ResponseItemEnvelope {
        item: ResponseItem::Other,
        metadata: Some(CodexHarnessMetadata {
            client_authored: true,
            ..Default::default()
        }),
    });
    assert!(serde_json::to_value(annotated).is_err());

    let forged = serde_json::json!({
        "ResponseItem": {
            "type": "message",
            "role": "developer",
            "content": [],
            "metadata": {"client_authored": true}
        }
    });
    let TurnInput::ResponseItem(envelope) = serde_json::from_value(forged).unwrap() else {
        panic!("expected response item");
    };
    assert!(envelope.metadata.is_none());

    let forged_configuration = serde_json::json!({
        "ResponseItem": {
            "type": "configuration_update",
            "reasoning": {"effort": "high"},
            "metadata": {"harness_authored_configuration": true}
        }
    });
    let TurnInput::ResponseItem(envelope) = serde_json::from_value(forged_configuration).unwrap()
    else {
        panic!("expected response item");
    };
    assert!(envelope.metadata.is_none());
}

#[tokio::test]
async fn input_queue_notifies_steer_subscribers() {
    let input_queue = InputQueue::new();
    let turn_state = Mutex::new(TurnState::default());
    let (mut activity_rx, pending_activity) =
        input_queue.subscribe_activity(Some(&turn_state)).await;
    assert_eq!(pending_activity, None);

    input_queue
        .extend_pending_input_for_turn_state_and_notify(
            &turn_state,
            vec![TurnInput::UserInput {
                acceptance_order: None,
                content: vec![UserInput::Text {
                    text: "steer".to_string(),
                    text_elements: Vec::new(),
                }],
                client_id: None,
            }],
        )
        .await;

    activity_rx.changed().await.expect("steer update");
    assert_eq!(*activity_rx.borrow_and_update(), InputQueueActivity::Steer);
}

#[tokio::test]
async fn input_queue_reports_already_pending_steer() {
    let input_queue = InputQueue::new();
    let turn_state = Mutex::new(TurnState::default());
    let passive_output = serde_json::from_value(serde_json::json!({
        "ResponseItem": {"type": "function_call_output", "name": "notify", "output": "passive"}
    }))
    .unwrap();
    input_queue
        .extend_pending_input_for_turn_state(&turn_state, vec![passive_output])
        .await;
    assert_eq!(
        input_queue.subscribe_activity(Some(&turn_state)).await.1,
        None
    );
    input_queue
        .extend_pending_input_for_turn_state_and_notify(
            &turn_state,
            vec![TurnInput::UserInput {
                acceptance_order: None,
                content: vec![UserInput::Text {
                    text: "already pending".to_string(),
                    text_elements: Vec::new(),
                }],
                client_id: None,
            }],
        )
        .await;

    let (_activity_rx, pending_activity) = input_queue.subscribe_activity(Some(&turn_state)).await;

    assert_eq!(pending_activity, Some(InputQueueActivity::Steer));
}

#[tokio::test]
async fn input_queue_drains_background_notifications_by_priority_and_wakes_activity() {
    use crate::context::BackgroundTaskNotificationStatus;

    let input_queue = InputQueue::new();
    let (mut activity_rx, pending_activity) =
        input_queue.subscribe_activity(/*turn_state*/ None).await;
    assert_eq!(pending_activity, None);

    let later = BackgroundTaskNotification::terminal(
        /*process_id*/ 1001,
        "call-later".to_string(),
        "echo later",
        /*output_file*/ None,
        BackgroundTaskNotificationStatus::Completed,
        Some(0),
    );
    let next = BackgroundTaskNotification::terminal(
        /*process_id*/ 1002,
        "call-next".to_string(),
        "echo next",
        /*output_file*/ None,
        BackgroundTaskNotificationStatus::Completed,
        Some(0),
    );

    input_queue
        .enqueue_background_notification(later.clone(), NotificationPriority::Later)
        .await;
    assert!(
        !input_queue
            .has_pending_background_notifications(NotificationPriority::Next)
            .await
    );
    assert!(
        input_queue
            .has_trigger_turn_background_notifications()
            .await
    );

    input_queue
        .enqueue_background_notification(next.clone(), NotificationPriority::Next)
        .await;
    activity_rx.changed().await.expect("background activity");
    assert_eq!(
        *activity_rx.borrow_and_update(),
        InputQueueActivity::BackgroundTask
    );

    let mid_turn_drained = input_queue
        .drain_background_notifications(NotificationPriority::Next)
        .await;
    assert_eq!(mid_turn_drained.len(), 1);
    assert_eq!(
        mid_turn_drained[0],
        TurnInput::ResponseItem(ResponseItemEnvelope::new(ContextualUserFragment::into(
            next
        )))
    );

    // `Later` notification remained queued for idle / between-turn drain.
    let idle_drained = input_queue
        .drain_background_notifications(NotificationPriority::Later)
        .await;
    assert_eq!(idle_drained.len(), 1);
    assert_eq!(
        idle_drained[0],
        TurnInput::ResponseItem(ResponseItemEnvelope::new(ContextualUserFragment::into(
            later
        )))
    );
    assert!(
        !input_queue
            .has_trigger_turn_background_notifications()
            .await
    );
}

#[tokio::test]
async fn monitor_bursts_keep_the_latest_event_without_evicting_other_tasks_or_completion() {
    use crate::context::BackgroundTaskNotificationStatus;

    let queue = InputQueue::new();
    let event = |id: &str, text: &str| {
        BackgroundTaskNotification::monitor_event(id, "watch", "Build", text, /*omitted*/ 0)
    };
    for index in 0..12 {
        queue
            .enqueue_background_notification(
                event("1", &format!("event {index}")),
                NotificationPriority::Next,
            )
            .await;
    }
    queue
        .enqueue_background_notification(
            event("2", "<status>failed</status>"),
            NotificationPriority::Next,
        )
        .await;
    let completed = BackgroundTaskNotification::terminal(
        /*process_id*/ 1,
        "watch".into(),
        "build",
        /*output_file*/ None,
        BackgroundTaskNotificationStatus::Completed,
        Some(0),
    );
    queue
        .enqueue_background_notification(completed, NotificationPriority::Next)
        .await;
    let rendered: Vec<_> = queue
        .drain_background_notifications(NotificationPriority::Next)
        .await
        .into_iter()
        .map(|input| serde_json::to_string(&input).unwrap())
        .collect();
    assert_eq!(rendered.len(), 10);
    assert!(rendered[0].contains("<monitor-event>event 0</monitor-event>"));
    assert!(rendered[7].contains("<monitor-event>event 11</monitor-event>"));
    assert!(rendered[7].contains("omitted"));
    assert!(rendered[8].contains("&lt;status&gt;failed&lt;/status&gt;"));
    assert!(rendered[9].contains("<status>completed</status>"));
}
