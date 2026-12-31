use super::*;
use codex_protocol::protocol::ExecCommandOutputDeltaEvent;
use codex_protocol::protocol::ExecOutputStream;
use codex_protocol::workflow::WorkflowSnapshot;
use codex_protocol::workflow::WorkflowStatus;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn workflow_update_projects_the_snapshot_under_its_owning_thread() {
    let notification = item_event_to_server_notification(
        EventMsg::WorkflowUpdated(WorkflowSnapshot {
            id: "workflow-1".to_string(),
            name: "review".to_string(),
            description: "Review patches".to_string(),
            status: WorkflowStatus::Paused,
            started_at: 1_800_000_000,
            ended_at: None,
            finished: 1,
            total: 3,
            message: "Waiting".to_string(),
        }),
        "thread-1",
        "turn-1",
    );
    assert_eq!(
        serde_json::to_value(notification).expect("serialize workflow update"),
        json!({
            "method": "thread/workflow/updated",
            "params": {
                "threadId": "thread-1",
                "task": {
                    "id": "workflow-1",
                    "name": "review",
                    "description": "Review patches",
                    "status": "paused",
                    "startedAt": 1_800_000_000,
                    "endedAt": null,
                    "finished": 1,
                    "total": 3,
                    "message": "Waiting"
                }
            }
        })
    );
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
