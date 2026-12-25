use super::*;
use codex_protocol::protocol::ExecCommandOutputDeltaEvent;
use codex_protocol::protocol::ExecOutputStream;
use pretty_assertions::assert_eq;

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
