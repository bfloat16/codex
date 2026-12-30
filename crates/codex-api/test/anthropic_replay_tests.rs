use super::base_request;
use crate::common::ResponseEvent;
use crate::requests::anthropic::AnthropicThinkingReplay;
use crate::requests::anthropic::build_anthropic_messages_request;
use crate::sse::anthropic::AnthropicSseState;
use codex_protocol::models::ContentItem;
use codex_protocol::models::InternalChatMessageMetadataPassthrough;
use codex_protocol::models::ResponseItem;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn signed_compaction_precedes_either_role_without_inventing_a_turn() {
    let block = json!({
        "type": "compaction",
        "content": "summary",
        "signature": "signed",
        "encrypted_content": "opaque"
    });
    let summary = ResponseItem::ContextCompaction {
        id: None,
        encrypted_content: None,
        internal_chat_message_metadata_passthrough: Some(InternalChatMessageMetadataPassthrough {
            anthropic_block: Some(Box::new(block.clone())),
            ..Default::default()
        }),
    };
    let user = ResponseItem::Message {
        id: None,
        role: "user".into(),
        content: vec![ContentItem::InputText {
            text: "next".into(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    };
    let assistant = ResponseItem::Message {
        id: None,
        role: "assistant".into(),
        content: vec![ContentItem::OutputText {
            text: "kept".into(),
        }],
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    };
    let next = json!({"role":"user","content":[{"type":"text","text":"next","cache_control":{"type":"ephemeral"}}]});
    for (input, expected) in [
        (
            vec![summary.clone(), user.clone()],
            json!([{"role":"assistant","content":[block]}, next]),
        ),
        (
            vec![summary, assistant, user],
            json!([{"role":"assistant","content":[block, {"type":"text","text":"kept"}]}, next]),
        ),
    ] {
        let built = build_anthropic_messages_request(
            &base_request(input),
            AnthropicThinkingReplay::SignedOnly,
        );
        assert_eq!(serde_json::to_value(built.body.messages).unwrap(), expected);
    }
}

#[test]
fn repeated_citations_render_once_across_blocks_and_replay_verbatim() {
    let mut state = AnthropicSseState::default();
    let mut replay = Vec::new();
    let mut links = Vec::new();
    let mut displayed = Vec::new();
    let first = json!({"url":"https://EXAMPLE.com:443", "encrypted_index":"a"});
    let repeated = json!({"url":"https://example.com/", "encrypted_index":"b"});
    let other = json!({"url":"https://example.com/other", "encrypted_index":"c"});
    for (index, text, initial, extra) in [
        (0, "first", &first, &repeated),
        (1, "second", &repeated, &other),
    ] {
        let start = json!({"index":index, "content_block":{"type":"text","text":text,"citations":[initial]}});
        let delta = json!({"index":index, "delta":{"type":"citations_delta","citation":extra}});
        state
            .handle_event("content_block_start", &start.to_string())
            .unwrap();
        state
            .handle_event("content_block_delta", &delta.to_string())
            .unwrap();
        for event in state
            .handle_event("content_block_stop", &json!({"index":index}).to_string())
            .unwrap()
        {
            match event {
                ResponseEvent::OutputTextDelta(link) => links.push(link),
                ResponseEvent::OutputItemDone(item) => {
                    let ResponseItem::Message { content, .. } = &item else {
                        panic!("expected a text block");
                    };
                    displayed.extend_from_slice(content);
                    replay.push(item);
                }
                other => panic!("unexpected event {other:?}"),
            }
        }
    }
    assert_eq!(
        links,
        [" <https://example.com/>", " <https://example.com/other>"]
    );
    assert_eq!(
        displayed,
        [
            ContentItem::OutputText {
                text: "first <https://example.com/>".into()
            },
            ContentItem::OutputText {
                text: "second <https://example.com/other>".into()
            },
        ]
    );
    let built = build_anthropic_messages_request(
        &base_request(replay),
        AnthropicThinkingReplay::SignedOnly,
    );
    assert_eq!(
        built.body.messages.last().unwrap().content,
        [
            json!({"type":"text","text":"first","citations":[first, repeated]}),
            json!({"type":"text","text":"second","citations":[repeated, other]}),
        ]
    );
}
