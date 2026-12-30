//! Server-side Messages search. Preserve opaque search results and citations on replay.
use std::collections::HashSet;

use codex_protocol::ResponseItemId;
use codex_protocol::models::ContentItem;
use codex_protocol::models::InternalChatMessageMetadataPassthrough;
use codex_protocol::models::ResponseItem;
use codex_protocol::models::WebSearchAction;
use serde_json::Value;
use serde_json::json;
use url::Url;

use crate::common::ResponseEvent;
use crate::error::ApiError;

pub(super) fn metadata(block: Value) -> InternalChatMessageMetadataPassthrough {
    InternalChatMessageMetadataPassthrough {
        anthropic_block: Some(Box::new(block)),
        ..Default::default()
    }
}

pub(super) fn finish_search(mut block: Value, input: &str) -> Result<ResponseItem, ApiError> {
    if !input.is_empty() {
        block["input"] = serde_json::from_str(input).map_err(|err| ApiError::InvalidRequest {
            message: format!("Malformed server search arguments: {err}"),
        })?;
    }
    let query = block["input"]["query"].as_str().map(str::to_owned);
    Ok(ResponseItem::WebSearchCall {
        id: block["id"]
            .as_str()
            .map(|id| ResponseItemId::from_server(id.to_owned())),
        status: Some("completed".into()),
        action: Some(WebSearchAction::Search {
            query,
            queries: None,
        }),
        internal_chat_message_metadata_passthrough: Some(metadata(block)),
    })
}

pub(super) fn finish_text(
    id: String,
    mut text: String,
    citations: Vec<Value>,
    displayed_citations: &mut HashSet<Url>,
) -> Vec<ResponseEvent> {
    let mut events = Vec::new();
    let original = (!citations.is_empty())
        .then(|| metadata(json!({"type":"text","text":text,"citations":citations})));
    // Multiple spans can cite the same page. Display its URL once per message,
    // but replay every original citation, including distinct encrypted indices.
    for citation in citations {
        if let Some(raw) = citation["url"].as_str()
            && let Ok(url) = Url::parse(raw)
            && matches!(url.scheme(), "http" | "https")
            && displayed_citations.insert(url.clone())
        {
            let link = format!(" <{url}>");
            text.push_str(&link);
            events.push(ResponseEvent::OutputTextDelta(link));
        }
    }
    events.push(ResponseEvent::OutputItemDone(ResponseItem::Message {
        id: Some(ResponseItemId::from_server(id)),
        role: "assistant".to_owned(),
        content: vec![ContentItem::OutputText { text }],
        phase: None,
        internal_chat_message_metadata_passthrough: original,
    }));
    events
}
