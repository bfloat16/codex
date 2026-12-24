use super::*;
use codex_protocol::ThreadId;
use codex_protocol::protocol::CollabResumeBeginEvent;
use codex_protocol::protocol::CollabResumeEndEvent;
use codex_protocol::protocol::ExecCommandOutputDeltaEvent;
use codex_protocol::protocol::ExecOutputStream;
use pretty_assertions::assert_eq;

fn assert_item_started_server_notification(
    notification: ServerNotification,
    expected: ItemStartedNotification,
) {
    match notification {
        ServerNotification::ItemStarted(payload) => assert_eq!(payload, expected),
        other => panic!("expected item started notification, got {other:?}"),
    }
}

fn assert_item_completed_server_notification(
    notification: ServerNotification,
    expected: ItemCompletedNotification,
) {
    match notification {
        ServerNotification::ItemCompleted(payload) => assert_eq!(payload, expected),
        other => panic!("expected item completed notification, got {other:?}"),
    }
}

fn assert_command_execution_output_delta_server_notification(
    notification: ServerNotification,
    expected: CommandExecutionOutputDeltaNotification,
) {
    match notification {
        ServerNotification::CommandExecutionOutputDelta(payload) => {
            assert_eq!(payload, expected)
        }
        other => panic!("expected command execution output delta, got {other:?}"),
    }
}

#[test]
fn collab_resume_begin_maps_to_item_started_resume_agent() {
    let event = CollabResumeBeginEvent {
        call_id: "call-1".to_string(),
        started_at_ms: 123,
        sender_thread_id: ThreadId::new(),
        receiver_thread_id: ThreadId::new(),
        receiver_agent_nickname: None,
        receiver_agent_role: None,
    };

    let notification = item_event_to_server_notification(
        EventMsg::CollabResumeBegin(event.clone()),
        "thread-1",
        "turn-1",
    );
    assert_item_started_server_notification(
        notification,
        ItemStartedNotification {
            thread_id: "thread-1".to_string(),
            turn_id: "turn-1".to_string(),
            started_at_ms: event.started_at_ms,
            item: ThreadItem::CollabAgentToolCall {
                id: event.call_id,
                tool: CollabAgentTool::ResumeAgent,
                status: CollabAgentToolCallStatus::InProgress,
                sender_thread_id: event.sender_thread_id.to_string(),
                receiver_thread_ids: vec![event.receiver_thread_id.to_string()],
                prompt: None,
                model: None,
                reasoning_effort: None,
                agents_states: HashMap::new(),
            },
        },
    );
}

#[test]
fn collab_resume_end_maps_to_item_completed_resume_agent() {
    let event = CollabResumeEndEvent {
        call_id: "call-2".to_string(),
        completed_at_ms: 456,
        sender_thread_id: ThreadId::new(),
        receiver_thread_id: ThreadId::new(),
        receiver_agent_nickname: None,
        receiver_agent_role: None,
        status: codex_protocol::protocol::AgentStatus::NotFound,
    };

    let receiver_id = event.receiver_thread_id.to_string();
    let notification = item_event_to_server_notification(
        EventMsg::CollabResumeEnd(event.clone()),
        "thread-2",
        "turn-2",
    );
    assert_item_completed_server_notification(
        notification,
        ItemCompletedNotification {
            thread_id: "thread-2".to_string(),
            turn_id: "turn-2".to_string(),
            completed_at_ms: event.completed_at_ms,
            item: ThreadItem::CollabAgentToolCall {
                id: event.call_id,
                tool: CollabAgentTool::ResumeAgent,
                status: CollabAgentToolCallStatus::Failed,
                sender_thread_id: event.sender_thread_id.to_string(),
                receiver_thread_ids: vec![receiver_id.clone()],
                prompt: None,
                model: None,
                reasoning_effort: None,
                agents_states: [(
                    receiver_id,
                    CollabAgentState::from(codex_protocol::protocol::AgentStatus::NotFound),
                )]
                .into_iter()
                .collect(),
            },
        },
    );
}

#[test]
fn exec_command_output_delta_maps_to_command_execution_output_delta() {
    let notification = item_event_to_server_notification(
        EventMsg::ExecCommandOutputDelta(ExecCommandOutputDeltaEvent {
            call_id: "call-1".to_string(),
            stream: ExecOutputStream::Stdout,
            chunk: b"hello".to_vec(),
        }),
        "thread-1",
        "turn-1",
    );

    assert_command_execution_output_delta_server_notification(
        notification,
        CommandExecutionOutputDeltaNotification {
            thread_id: "thread-1".to_string(),
            turn_id: "turn-1".to_string(),
            item_id: "call-1".to_string(),
            delta: "hello".to_string(),
        },
    );
}
