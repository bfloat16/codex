use codex_protocol::protocol::ThreadGoal as CoreThreadGoal;
use codex_protocol::protocol::ThreadGoalStatus;
use codex_protocol::protocol::ThreadGoalUpdatedEvent;
use pretty_assertions::assert_eq;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::outgoing_message::ConnectionId;
use crate::outgoing_message::OutgoingEnvelope;
use crate::outgoing_message::OutgoingMessage;
use crate::thread_state::ConnectionCapabilities;

use super::*;

#[tokio::test]
async fn app_server_event_sink_uses_listener_fifo_for_goal_updates_warnings_and_clears() {
    let (outgoing_tx, _outgoing_rx) = mpsc::channel(4);
    let outgoing = Arc::new(OutgoingMessageSender::new(
        outgoing_tx,
        AnalyticsEventsClient::disabled(),
    ));
    let thread_state_manager = ThreadStateManager::new();
    let thread_id = ThreadId::default();
    let (listener_command_tx, mut listener_command_rx) = mpsc::unbounded_channel();
    thread_state_manager.register_listener_command_tx(thread_id, listener_command_tx.clone());
    let sink = app_server_extension_event_sink(outgoing, thread_state_manager);

    sink.emit(thread_goal_updated_event(thread_id, "turn-1"));
    sink.emit_warning(ExtensionWarning {
        thread_id: thread_id.to_string(),
        turn_id: Some("turn-warning".to_string()),
        message: "catalog was shortened".to_string(),
    });
    sink.emit(thread_goal_updated_event(thread_id, "turn-2"));
    listener_command_tx
        .send(ThreadListenerCommand::EmitThreadGoalCleared)
        .expect("listener command channel should be open");

    let mut observed = Vec::new();
    for _ in 0..4 {
        let command = timeout(Duration::from_secs(1), listener_command_rx.recv())
            .await
            .expect("timed out waiting for listener command")
            .expect("listener command channel closed unexpectedly");
        match command {
            ThreadListenerCommand::EmitThreadGoalUpdated { turn_id, .. } => {
                observed.push(turn_id.expect("extension goal updates should include turn ids"));
            }
            ThreadListenerCommand::EmitWarning { message } => observed.push(message),
            ThreadListenerCommand::EmitThreadGoalCleared => observed.push("cleared".to_string()),
            _ => panic!("unexpected listener command"),
        }
    }

    assert_eq!(
        vec![
            "turn-1".to_string(),
            "catalog was shortened".to_string(),
            "turn-2".to_string(),
            "cleared".to_string()
        ],
        observed
    );
}

#[tokio::test]
async fn app_server_event_sink_truncates_warning_before_listener_enqueue() {
    let (outgoing_tx, _outgoing_rx) = mpsc::channel(4);
    let outgoing = Arc::new(OutgoingMessageSender::new(
        outgoing_tx,
        AnalyticsEventsClient::disabled(),
    ));
    let thread_state_manager = ThreadStateManager::new();
    let thread_id = ThreadId::default();
    let (listener_command_tx, mut listener_command_rx) = mpsc::unbounded_channel();
    thread_state_manager.register_listener_command_tx(thread_id, listener_command_tx);
    let sink = app_server_extension_event_sink(outgoing, thread_state_manager);

    sink.emit_warning(ExtensionWarning {
        thread_id: thread_id.to_string(),
        turn_id: Some("turn-warning".to_string()),
        message: "🙂".repeat(65),
    });

    let command = timeout(Duration::from_secs(1), listener_command_rx.recv())
        .await
        .expect("timed out waiting for listener command")
        .expect("listener command channel closed unexpectedly");
    let ThreadListenerCommand::EmitWarning { message } = command else {
        panic!("expected warning listener command");
    };
    assert_eq!(message, "🙂".repeat(64));
}

#[tokio::test]
async fn app_server_event_sink_targets_subscriber_without_listener() {
    let (outgoing_tx, mut outgoing_rx) = mpsc::channel(4);
    let outgoing = Arc::new(OutgoingMessageSender::new(
        outgoing_tx,
        AnalyticsEventsClient::disabled(),
    ));
    let thread_id = ThreadId::new();
    let subscribed_connection = ConnectionId(1);
    let unrelated_connection = ConnectionId(2);
    let thread_state_manager = ThreadStateManager::new();
    for connection_id in [subscribed_connection, unrelated_connection] {
        thread_state_manager
            .connection_initialized(connection_id, ConnectionCapabilities::default())
            .await;
    }
    thread_state_manager
        .try_ensure_connection_subscribed(
            thread_id,
            subscribed_connection,
            /*experimental_raw_events*/ false,
        )
        .await
        .expect("connection should be subscribed");
    let sink = app_server_extension_event_sink(outgoing, thread_state_manager);

    sink.emit_warning(ExtensionWarning {
        thread_id: thread_id.to_string(),
        turn_id: Some("turn-1".to_string()),
        message: "catalog was shortened".to_string(),
    });

    let envelope = timeout(Duration::from_secs(1), outgoing_rx.recv())
        .await
        .expect("timed out waiting for warning notification")
        .expect("outgoing channel closed unexpectedly");
    let OutgoingEnvelope::ToConnection {
        connection_id,
        message,
        write_complete_tx: _,
    } = envelope
    else {
        panic!("expected connection-targeted warning notification");
    };
    assert_eq!(connection_id, subscribed_connection);
    let OutgoingMessage::AppServerNotification(envelope) = message else {
        panic!("expected app-server warning notification");
    };
    let ServerNotification::Warning(notification) = envelope.notification else {
        panic!("expected warning notification");
    };
    assert_eq!(
        notification,
        WarningNotification {
            thread_id: Some(thread_id.to_string()),
            message: "catalog was shortened".to_string(),
        }
    );
    assert!(outgoing_rx.try_recv().is_err());
}

#[tokio::test]
async fn app_server_event_sink_waits_for_subscriber_without_listener() {
    let (outgoing_tx, mut outgoing_rx) = mpsc::channel(4);
    let outgoing = Arc::new(OutgoingMessageSender::new(
        outgoing_tx,
        AnalyticsEventsClient::disabled(),
    ));
    let thread_id = ThreadId::new();
    let subscribed_connection = ConnectionId(1);
    let thread_state_manager = ThreadStateManager::new();
    thread_state_manager
        .connection_initialized(subscribed_connection, ConnectionCapabilities::default())
        .await;
    let sink = app_server_extension_event_sink(outgoing, thread_state_manager.clone());

    sink.emit_warning(ExtensionWarning {
        thread_id: thread_id.to_string(),
        turn_id: Some("turn-1".to_string()),
        message: "catalog was shortened".to_string(),
    });
    tokio::task::yield_now().await;
    thread_state_manager
        .try_ensure_connection_subscribed(
            thread_id,
            subscribed_connection,
            /*experimental_raw_events*/ false,
        )
        .await
        .expect("connection should be subscribed");

    let envelope = timeout(Duration::from_secs(1), outgoing_rx.recv())
        .await
        .expect("timed out waiting for warning notification")
        .expect("outgoing channel closed unexpectedly");
    let OutgoingEnvelope::ToConnection {
        connection_id,
        message,
        write_complete_tx: _,
    } = envelope
    else {
        panic!("expected connection-targeted warning notification");
    };
    assert_eq!(connection_id, subscribed_connection);
    let OutgoingMessage::AppServerNotification(envelope) = message else {
        panic!("expected app-server warning notification");
    };
    let ServerNotification::Warning(notification) = envelope.notification else {
        panic!("expected warning notification");
    };
    assert_eq!(
        notification,
        WarningNotification {
            thread_id: Some(thread_id.to_string()),
            message: "catalog was shortened".to_string(),
        }
    );
}

#[tokio::test]
async fn app_server_event_sink_targets_subscriber_after_listener_closes() {
    let (outgoing_tx, mut outgoing_rx) = mpsc::channel(4);
    let outgoing = Arc::new(OutgoingMessageSender::new(
        outgoing_tx,
        AnalyticsEventsClient::disabled(),
    ));
    let thread_id = ThreadId::new();
    let subscribed_connection = ConnectionId(1);
    let thread_state_manager = ThreadStateManager::new();
    thread_state_manager
        .connection_initialized(subscribed_connection, ConnectionCapabilities::default())
        .await;
    thread_state_manager
        .try_ensure_connection_subscribed(
            thread_id,
            subscribed_connection,
            /*experimental_raw_events*/ false,
        )
        .await
        .expect("connection should be subscribed");
    let (listener_command_tx, listener_command_rx) = mpsc::unbounded_channel();
    drop(listener_command_rx);
    thread_state_manager.register_listener_command_tx(thread_id, listener_command_tx);
    let sink = app_server_extension_event_sink(outgoing, thread_state_manager);

    sink.emit_warning(ExtensionWarning {
        thread_id: thread_id.to_string(),
        turn_id: Some("turn-1".to_string()),
        message: "catalog was shortened".to_string(),
    });

    let envelope = timeout(Duration::from_secs(1), outgoing_rx.recv())
        .await
        .expect("timed out waiting for warning notification")
        .expect("outgoing channel closed unexpectedly");
    let OutgoingEnvelope::ToConnection {
        connection_id,
        message,
        write_complete_tx: _,
    } = envelope
    else {
        panic!("expected connection-targeted warning notification");
    };
    assert_eq!(connection_id, subscribed_connection);
    let OutgoingMessage::AppServerNotification(envelope) = message else {
        panic!("expected app-server warning notification");
    };
    let ServerNotification::Warning(notification) = envelope.notification else {
        panic!("expected warning notification");
    };
    assert_eq!(
        notification,
        WarningNotification {
            thread_id: Some(thread_id.to_string()),
            message: "catalog was shortened".to_string(),
        }
    );
    assert!(outgoing_rx.try_recv().is_err());
}

#[tokio::test]
async fn app_server_event_sink_drops_warning_with_invalid_thread_id() {
    let (outgoing_tx, mut outgoing_rx) = mpsc::channel(4);
    let outgoing = Arc::new(OutgoingMessageSender::new(
        outgoing_tx,
        AnalyticsEventsClient::disabled(),
    ));
    let sink = app_server_extension_event_sink(outgoing, ThreadStateManager::new());

    sink.emit_warning(ExtensionWarning {
        thread_id: "not-a-thread-id".to_string(),
        turn_id: Some("turn-1".to_string()),
        message: "catalog was shortened".to_string(),
    });

    assert!(outgoing_rx.try_recv().is_err());
}

fn thread_goal_updated_event(thread_id: ThreadId, turn_id: &str) -> Event {
    Event {
        id: turn_id.to_string(),
        msg: EventMsg::ThreadGoalUpdated(ThreadGoalUpdatedEvent {
            thread_id,
            turn_id: Some(turn_id.to_string()),
            goal: CoreThreadGoal {
                thread_id,
                objective: "wire extension events".to_string(),
                status: ThreadGoalStatus::Active,
                token_budget: Some(123),
                tokens_used: 45,
                time_used_seconds: 6,
                created_at: 7,
                updated_at: 8,
            },
        }),
    }
}
