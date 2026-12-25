use super::*;
use pretty_assertions::assert_eq;

#[test]
fn workspace_messages_response_deserializes_messages() {
    let response: CodexWorkspaceMessagesResponse = serde_json::from_value(serde_json::json!({
        "messages": [
            {
                "message_id": "headline-id",
                "message_type": "headline",
                "message_body": "Headline body",
                "created_at": "2026-06-14T00:00:00Z",
                "archived_at": null
            },
            {
                "message_id": "announcement-id",
                "message_type": "announcement",
                "message_body": "Announcement body",
                "created_at": "2026-06-14T01:00:00Z",
                "archived_at": null
            },
            {
                "message_id": "unknown-id",
                "message_type": "unknown",
                "message_body": "Unknown body"
            }
        ]
    }))
    .expect("workspace messages response should deserialize");

    assert_eq!(
        response,
        CodexWorkspaceMessagesResponse {
            messages: vec![
                CodexWorkspaceMessage {
                    message_id: "headline-id".to_string(),
                    message_type: CodexWorkspaceMessageType::Headline,
                    message_body: "Headline body".to_string(),
                    created_at: Some("2026-06-14T00:00:00Z".to_string()),
                    archived_at: None,
                },
                CodexWorkspaceMessage {
                    message_id: "announcement-id".to_string(),
                    message_type: CodexWorkspaceMessageType::Announcement,
                    message_body: "Announcement body".to_string(),
                    created_at: Some("2026-06-14T01:00:00Z".to_string()),
                    archived_at: None,
                },
                CodexWorkspaceMessage {
                    message_id: "unknown-id".to_string(),
                    message_type: CodexWorkspaceMessageType::Unknown,
                    message_body: "Unknown body".to_string(),
                    created_at: None,
                    archived_at: None,
                },
            ],
        }
    );
}
