use codex_api::SearchInput;
use codex_protocol::ResponseItemId;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseItem;
use pretty_assertions::assert_eq;

use super::ASSISTANT_ROLE;
use super::USER_ROLE;
use super::recent_input;

fn message(role: &str, text: &str) -> ResponseItem {
    ResponseItem::Message {
        id: None,
        role: role.to_string(),
        content: vec![if role == ASSISTANT_ROLE {
            ContentItem::OutputText {
                text: text.to_string(),
            }
        } else {
            ContentItem::InputText {
                text: text.to_string(),
            }
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    }
}

#[test]
fn keeps_current_user_and_previous_visible_turn() {
    let mut previous_user = message(USER_ROLE, "previous user");
    previous_user.set_id(Some(ResponseItemId::with_suffix("msg", "previous_user")));
    let mut previous_assistant = message(ASSISTANT_ROLE, "previous assistant");
    previous_assistant.set_id(Some(ResponseItemId::with_suffix(
        "msg",
        "previous_assistant",
    )));
    let items = vec![
        message("system", "system"),
        message(USER_ROLE, "old user"),
        message(ASSISTANT_ROLE, "old assistant"),
        previous_user,
        ResponseItem::FunctionCall {
            id: None,
            name: "tool".to_string(),
            namespace: None,
            arguments: "{}".to_string(),
            call_id: "call-1".to_string(),
            encrypted_function_args: None,
            internal_chat_message_metadata_passthrough: None,
        },
        previous_assistant,
        message("developer", "developer"),
        message(USER_ROLE, "current user"),
        message(ASSISTANT_ROLE, "current commentary"),
    ];

    assert_eq!(
        recent_input(&items),
        Some(SearchInput::Items(vec![
            message(USER_ROLE, "previous user"),
            message(ASSISTANT_ROLE, "previous assistant"),
            message(USER_ROLE, "current user"),
        ]))
    );
}

#[test]
fn keeps_only_text_from_recent_user_messages() {
    let previous_user = ResponseItem::Message {
        id: None,
        role: USER_ROLE.to_string(),
        content: vec![
            ContentItem::InputText {
                text: "previous user".to_string(),
            },
            ContentItem::InputImage {
                image_url: "data:image/png;base64,image".to_string(),
                detail: None,
            },
        ],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    };
    let items = vec![
        previous_user,
        message(ASSISTANT_ROLE, "previous assistant"),
        message(USER_ROLE, "current user"),
    ];

    assert_eq!(
        recent_input(&items),
        Some(SearchInput::Items(vec![
            message(USER_ROLE, "previous user"),
            message(ASSISTANT_ROLE, "previous assistant"),
            message(USER_ROLE, "current user"),
        ]))
    );
}

#[test]
fn ignores_contextual_user_messages_when_selecting_recent_turns() {
    let items = vec![
        message(USER_ROLE, "previous user"),
        message(ASSISTANT_ROLE, "previous assistant"),
        message(
            USER_ROLE,
            "<environment_context>\n<cwd>/tmp</cwd>\n</environment_context>",
        ),
        message(USER_ROLE, "current user"),
    ];

    assert_eq!(
        recent_input(&items),
        Some(SearchInput::Items(vec![
            message(USER_ROLE, "previous user"),
            message(ASSISTANT_ROLE, "previous assistant"),
            message(USER_ROLE, "current user"),
        ]))
    );
}
