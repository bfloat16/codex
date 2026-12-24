use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseItem;
use codex_utils_output_truncation::TruncationPolicy;
use codex_utils_output_truncation::truncate_text;
use pretty_assertions::assert_eq;

use super::retain_tail_from_last_n_user_messages;
use super::truncate_assistant_output_text_to_token_budget;

fn message(role: &str, text: &str) -> ResponseItem {
    ResponseItem::Message {
        id: None,
        role: role.to_string(),
        content: vec![if role == "assistant" {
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
fn retains_tail_through_latest_user_message() {
    let mut items = vec![
        message("system", "system"),
        message("user", "old user"),
        message("assistant", "old assistant"),
        message("user", "previous user"),
        message("assistant", "previous assistant"),
        message("user", "current user"),
        message("assistant", "later assistant"),
    ];

    retain_tail_from_last_n_user_messages(&mut items, /*user_message_count*/ 2);

    assert_eq!(
        items,
        vec![
            message("user", "previous user"),
            message("assistant", "previous assistant"),
            message("user", "current user"),
        ]
    );
}

#[test]
fn truncates_assistant_output_text_across_items() {
    let long_assistant = "a".repeat(16);
    let mut items = vec![
        message("user", "previous user"),
        message("assistant", &long_assistant),
        message("assistant", "after budget"),
        message("user", "current user"),
    ];

    truncate_assistant_output_text_to_token_budget(&mut items, /*max_tokens*/ 2);

    assert_eq!(
        items,
        vec![
            message("user", "previous user"),
            message(
                "assistant",
                &truncate_text(&long_assistant, TruncationPolicy::Tokens(2)),
            ),
            message("user", "current user"),
        ]
    );
}
