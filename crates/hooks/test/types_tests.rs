use chrono::TimeZone;
use chrono::Utc;
use codex_protocol::ThreadId;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;
use serde_json::json;

use super::HookEvent;
use super::HookEventAfterAgent;
use super::HookPayload;

#[test]
fn hook_payload_serializes_stable_wire_shape() {
    let session_id = ThreadId::new();
    let thread_id = ThreadId::new();
    let cwd = test_path_buf("/tmp").abs();
    let payload = HookPayload {
        session_id,
        cwd: cwd.clone(),
        client: None,
        triggered_at: Utc
            .with_ymd_and_hms(2025, 1, 1, 0, 0, 0)
            .single()
            .expect("valid timestamp"),
        hook_event: HookEvent::AfterAgent {
            event: HookEventAfterAgent {
                thread_id,
                turn_id: "turn-1".to_string(),
                input_messages: vec!["hello".to_string()],
                last_assistant_message: Some("hi".to_string()),
            },
        },
    };

    let actual = serde_json::to_value(payload).expect("serialize hook payload");
    let expected = json!({
        "session_id": session_id.to_string(),
        "cwd": cwd.display().to_string(),
        "triggered_at": "2025-01-01T00:00:00Z",
        "hook_event": {
            "event_type": "after_agent",
            "thread_id": thread_id.to_string(),
            "turn_id": "turn-1",
            "input_messages": ["hello"],
            "last_assistant_message": "hi",
        },
    });

    assert_eq!(actual, expected);
}
