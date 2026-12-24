
use super::*;
use pretty_assertions::assert_eq;

fn fixture(name: &str) -> CodeTaskDetailsResponse {
    let json = match name {
        "diff" => include_str!("../tests/fixtures/task_details_with_diff.json"),
        "error" => include_str!("../tests/fixtures/task_details_with_error.json"),
        other => panic!("unknown fixture {other}"),
    };
    serde_json::from_str(json).expect("fixture should deserialize")
}

#[test]
fn unified_diff_prefers_current_diff_task_turn() {
    let details = fixture("diff");
    let diff = details.unified_diff().expect("diff present");
    assert!(diff.contains("diff --git"));
}

#[test]
fn unified_diff_falls_back_to_pr_output_diff() {
    let details = fixture("error");
    let diff = details.unified_diff().expect("diff from pr output");
    assert!(diff.contains("lib.rs"));
}

#[test]
fn assistant_text_messages_extracts_text_content() {
    let details = fixture("diff");
    let messages = details.assistant_text_messages();
    assert_eq!(messages, vec!["Assistant response".to_string()]);
}

#[test]
fn user_text_prompt_joins_parts_with_spacing() {
    let details = fixture("diff");
    let prompt = details.user_text_prompt().expect("prompt present");
    assert_eq!(
        prompt,
        "First line

Second line"
    );
}

#[test]
fn assistant_error_message_combines_code_and_message() {
    let details = fixture("error");
    let msg = details
        .assistant_error_message()
        .expect("error should be present");
    assert_eq!(msg, "APPLY_FAILED: Patch could not be applied");
}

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
