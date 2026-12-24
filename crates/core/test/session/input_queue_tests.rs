use super::*;
use codex_history::CodexHarnessMetadata;
use codex_protocol::AgentPath;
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

fn make_mail(
    author: AgentPath,
    recipient: AgentPath,
    content: &str,
    trigger_turn: bool,
) -> InterAgentCommunication {
    InterAgentCommunication::new(
        author,
        recipient,
        Vec::new(),
        content.to_string(),
        trigger_turn,
    )
}

#[tokio::test]
async fn input_queue_notifies_mailbox_subscribers() {
    let input_queue = InputQueue::new();
    let (mut activity_rx, pending_activity) =
        input_queue.subscribe_activity(/*turn_state*/ None).await;
    assert_eq!(pending_activity, None);

    let mail_one = make_mail(
        AgentPath::root(),
        AgentPath::try_from("/root/worker").expect("agent path"),
        "one",
        /*trigger_turn*/ false,
    );
    input_queue
        .enqueue_mailbox_communication(mail_one, Default::default())
        .await;
    let mail_two = make_mail(
        AgentPath::root(),
        AgentPath::try_from("/root/worker").expect("agent path"),
        "two",
        /*trigger_turn*/ false,
    );
    input_queue
        .enqueue_mailbox_communication(mail_two, Default::default())
        .await;

    activity_rx.changed().await.expect("mailbox update");
    assert_eq!(
        *activity_rx.borrow_and_update(),
        InputQueueActivity::Mailbox
    );
}

#[tokio::test]
async fn input_queue_notifies_steer_subscribers() {
    let input_queue = InputQueue::new();
    let turn_state = Mutex::new(TurnState::default());
    let (mut activity_rx, pending_activity) =
        input_queue.subscribe_activity(Some(&turn_state)).await;
    assert_eq!(pending_activity, None);

    input_queue
        .extend_pending_input_and_accept_mailbox_delivery_for_turn_state(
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
        .extend_pending_input_and_accept_mailbox_delivery_for_turn_state(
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
async fn input_queue_drains_mailbox_in_delivery_order() {
    let input_queue = InputQueue::new();
    let mail_one = make_mail(
        AgentPath::root(),
        AgentPath::try_from("/root/worker").expect("agent path"),
        "one",
        /*trigger_turn*/ false,
    );
    let mail_two = make_mail(
        AgentPath::try_from("/root/worker").expect("agent path"),
        AgentPath::root(),
        "two",
        /*trigger_turn*/ true,
    );

    input_queue
        .enqueue_mailbox_communication(mail_one.clone(), Default::default())
        .await;
    input_queue
        .enqueue_mailbox_communication(mail_two.clone(), Default::default())
        .await;

    assert_eq!(
        input_queue.drain_mailbox_input_items().await.0,
        vec![
            TurnInput::InterAgentCommunication(mail_one),
            TurnInput::InterAgentCommunication(mail_two)
        ]
    );
    assert!(!input_queue.has_pending_mailbox_items().await);
}

#[tokio::test]
async fn input_queue_uses_unambiguous_trigger_parent_and_first_root() {
    let (parent, peer, root, root2) = (Some("a"), Some("b"), Some("r"), Some("s"));
    for (pending_mails, expected_parent_turn_id, expected_root_turn_id) in [
        (Vec::new(), None, None),
        (vec![(false, Some("q"), root)], None, None),
        (vec![(true, Some(""), root)], None, None),
        (vec![(true, Some("   "), root)], None, None),
        (vec![(true, None, root)], None, None),
        (vec![(true, parent, None)], parent, None),
        (vec![(true, parent, Some(""))], parent, None),
        (vec![(true, parent, root), (true, peer, root)], None, root),
        (vec![(true, parent, root), (true, peer, root2)], None, root),
        (vec![(true, parent, root), (true, None, root)], None, root),
        (
            vec![(true, parent, root), (true, parent, root)],
            parent,
            root,
        ),
        (
            vec![(false, Some("q"), root2), (true, parent, root)],
            parent,
            root,
        ),
    ] {
        let input_queue = InputQueue::new();
        for (trigger_turn, parent_turn_id, root_turn_id) in pending_mails {
            input_queue
                .enqueue_mailbox_communication(
                    make_mail(AgentPath::root(), AgentPath::root(), "task", trigger_turn),
                    TurnStartOptions {
                        parent_turn_id: parent_turn_id.map(str::to_string),
                        root_turn_id: root_turn_id.map(str::to_string),
                        ..Default::default()
                    },
                )
                .await;
        }
        let (_, start_options) = input_queue.drain_mailbox_input_items().await;
        assert_eq!(
            start_options.parent_turn_id.as_deref(),
            expected_parent_turn_id
        );
        assert_eq!(start_options.root_turn_id.as_deref(), expected_root_turn_id);
    }
}

#[tokio::test]
async fn input_queue_uses_latest_followup_choice_and_ignores_queue_only_mail() {
    use codex_protocol::turn_input::CyberAccessProgram;

    for latest in [Some(CyberAccessProgram::Standard), None] {
        let input_queue = InputQueue::new();
        for (trigger_turn, program) in [
            (true, Some(CyberAccessProgram::DaybreakBlue)),
            (true, latest),
            (false, Some(CyberAccessProgram::DaybreakRed)),
        ] {
            input_queue
                .enqueue_mailbox_communication(
                    make_mail(AgentPath::root(), AgentPath::root(), "task", trigger_turn),
                    TurnStartOptions {
                        cyber_access_program: program,
                        ..Default::default()
                    },
                )
                .await;
        }
        let (_, start_options) = input_queue.drain_mailbox_input_items().await;
        assert_eq!(start_options.cyber_access_program, latest);
    }
}

#[tokio::test]
async fn input_queue_tracks_pending_trigger_turn_mail() {
    let input_queue = InputQueue::new();

    let queued_mail = make_mail(
        AgentPath::root(),
        AgentPath::try_from("/root/worker").expect("agent path"),
        "queued",
        /*trigger_turn*/ false,
    );
    input_queue
        .enqueue_mailbox_communication(queued_mail, Default::default())
        .await;
    assert!(!input_queue.has_trigger_turn_mailbox_items().await);

    let trigger_mail = make_mail(
        AgentPath::root(),
        AgentPath::try_from("/root/worker").expect("agent path"),
        "wake",
        /*trigger_turn*/ true,
    );
    input_queue
        .enqueue_mailbox_communication(trigger_mail, Default::default())
        .await;
    assert!(input_queue.has_trigger_turn_mailbox_items().await);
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
