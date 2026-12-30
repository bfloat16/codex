//! Translates Codex [`ResponsesApiRequest`] payloads into Anthropic Messages API JSON requests.

use super::anthropic_tools::AnthropicTools;

use super::anthropic_thinking::resolve_thinking_and_max_tokens;
use codex_protocol::models::AgentMessageInputContent;
use codex_protocol::models::ContentItem;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::FunctionCallOutputPayload;
use codex_protocol::models::ReasoningItemContent;
use codex_protocol::models::ReasoningItemReasoningSummary;
use codex_protocol::models::ResponseItem;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::common::ResponsesApiRequest;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AnthropicMessagesRequest {
    pub(crate) model: String,
    pub(crate) max_tokens: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) system: Vec<Value>,
    pub(crate) messages: Vec<AnthropicMessage>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) tools: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) thinking: Option<Value>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    output_config: Map<String, Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_choice: Option<Value>,
    pub(crate) stream: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AnthropicMessage {
    pub(crate) role: &'static str,
    pub(crate) content: Vec<Value>,
}

/// Policy for replaying historical reasoning items to Anthropic-style endpoints.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AnthropicThinkingReplay {
    /// Closed-source Anthropic Claude API: only replay signed `thinking` and `redacted_thinking`.
    #[default]
    SignedOnly,
    /// Open-source Anthropic-compatible endpoints: also replay unsigned plaintext `thinking`.
    AllowUnsigned,
}

pub(crate) struct BuiltAnthropicRequest {
    pub(crate) body: AnthropicMessagesRequest,
    pub(crate) tools: AnthropicTools,
}

pub(crate) fn build_anthropic_messages_request(
    request: &ResponsesApiRequest,
    thinking_replay: AnthropicThinkingReplay,
) -> BuiltAnthropicRequest {
    let mut system_blocks: Vec<Value> = Vec::new();
    if !request.instructions.trim().is_empty() {
        system_blocks.push(json!({
            "type": "text",
            "text": request.instructions,
        }));
    }

    let mut tools = AnthropicTools::default();
    if let Some(raw) = &request.tools
        && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(raw.as_raw_value().get())
    {
        tools.register(&items);
    }

    let mut messages: Vec<AnthropicMessage> = Vec::new();
    let mut compaction = None;
    for item in &request.input {
        if let Some(block) = item.anthropic_block() {
            match (item, block["type"].as_str()) {
                (ResponseItem::ContextCompaction { .. }, Some("compaction")) => {
                    compaction = Some(block.clone());
                    continue;
                }
                (ResponseItem::WebSearchCall { .. }, Some("server_tool_use"))
                    if block["name"] == "web_search" =>
                {
                    push_message_blocks(&mut messages, "assistant", vec![block.clone()]);
                    continue;
                }
                (ResponseItem::Message { role, .. }, Some("web_search_tool_result" | "text"))
                    if role == "assistant" =>
                {
                    push_message_blocks(&mut messages, "assistant", vec![block.clone()]);
                    continue;
                }
                _ => {}
            }
        }
        match item {
            ResponseItem::AdditionalTools { tools: entries, .. } => {
                tools.register(entries);
            }
            ResponseItem::Message { role, content, .. } => {
                if role == "system" || role == "developer" {
                    let text = content_items_to_plain_text(content);
                    if !text.is_empty() {
                        system_blocks.push(json!({
                            "type": "text",
                            "text": text,
                        }));
                    }
                } else {
                    let target_role = if role == "assistant" {
                        "assistant"
                    } else {
                        "user"
                    };
                    let blocks = content_items_to_anthropic_blocks(content);
                    push_message_blocks(&mut messages, target_role, blocks);
                }
            }
            ResponseItem::AgentMessage {
                author,
                recipient,
                content,
                ..
            } => {
                let text = content
                    .iter()
                    .filter_map(|part| match part {
                        AgentMessageInputContent::InputText { text } => Some(text.as_str()),
                        AgentMessageInputContent::EncryptedContent { .. } => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                if !text.is_empty() {
                    push_message_blocks(
                        &mut messages,
                        "user",
                        vec![json!({
                            "type": "text",
                            "text": format!("[AgentMessage from {author} to {recipient}]\n{text}"),
                        })],
                    );
                }
            }
            ResponseItem::Reasoning {
                summary,
                content,
                encrypted_content,
                ..
            } => {
                // Closed-source Anthropic requires a signature on replayed `thinking` blocks and
                // preserves `redacted_thinking` blocks verbatim via `data`. Open-source
                // Anthropic-compatible endpoints emit unsigned plaintext `thinking` blocks that
                // should be replayed as `{"type": "thinking", "thinking": ...}`.
                if let Some(encrypted) = encrypted_content
                    .as_deref()
                    .filter(|value| !value.trim().is_empty())
                {
                    if content.is_none() && summary.is_empty() {
                        push_message_blocks(
                            &mut messages,
                            "assistant",
                            vec![json!({
                                "type": "redacted_thinking",
                                "data": encrypted,
                            })],
                        );
                    } else {
                        let thinking = reasoning_to_text(summary, content.as_deref());
                        push_message_blocks(
                            &mut messages,
                            "assistant",
                            vec![json!({
                                "type": "thinking",
                                "thinking": thinking,
                                "signature": encrypted,
                            })],
                        );
                    }
                } else if thinking_replay == AnthropicThinkingReplay::AllowUnsigned {
                    let thinking = reasoning_to_text(summary, content.as_deref());
                    if !thinking.is_empty() {
                        push_message_blocks(
                            &mut messages,
                            "assistant",
                            vec![json!({
                                "type": "thinking",
                                "thinking": thinking,
                            })],
                        );
                    }
                }
            }
            ResponseItem::FunctionCall {
                call_id,
                name,
                namespace,
                arguments,
                ..
            } => {
                let input = parse_tool_arguments_object(arguments);
                push_message_blocks(
                    &mut messages,
                    "assistant",
                    vec![json!({
                        "type": "tool_use",
                        "id": call_id,
                        "name": tools.wire_name(namespace.as_deref(), name),
                        "input": input,
                    })],
                );
            }
            ResponseItem::CustomToolCall {
                call_id,
                name,
                namespace,
                input,
                ..
            } => {
                push_message_blocks(
                    &mut messages,
                    "assistant",
                    vec![json!({
                        "type": "tool_use",
                        "id": call_id,
                        "name": tools.wire_name(namespace.as_deref(), name),
                        "input": { "input": input },
                    })],
                );
            }
            ResponseItem::FunctionCallOutput {
                call_id: Some(call_id),
                output,
                ..
            }
            | ResponseItem::CustomToolCallOutput {
                call_id, output, ..
            } => {
                let block = build_tool_result_block(call_id, output);
                push_message_blocks(&mut messages, "user", vec![block]);
            }
            ResponseItem::ToolSearchCall {
                call_id: Some(id),
                arguments,
                ..
            } => {
                push_message_blocks(
                    &mut messages,
                    "assistant",
                    vec![json!({
                        "type": "tool_use", "id": id, "name": "tool_search", "input": arguments,
                    })],
                );
            }
            ResponseItem::ToolSearchOutput {
                call_id: Some(id),
                tools: entries,
                ..
            } => {
                // Supply the discovered schemas once, in the top-level tools list.
                let names = tools.register(entries);
                push_message_blocks(
                    &mut messages,
                    "user",
                    vec![json!({
                        "type": "tool_result", "tool_use_id": id, "content": json!(names).to_string(),
                    })],
                );
            }
            ResponseItem::FunctionCallOutput { call_id: None, .. }
            | ResponseItem::LocalShellCall { .. }
            | ResponseItem::ToolSearchCall { call_id: None, .. }
            | ResponseItem::ToolSearchOutput { call_id: None, .. }
            | ResponseItem::WebSearchCall { .. }
            | ResponseItem::ImageGenerationCall { .. }
            | ResponseItem::Compaction { .. }
            | ResponseItem::ContextCompaction { .. }
            | ResponseItem::ConfigurationUpdate { .. }
            | ResponseItem::CompactionTrigger { .. }
            | ResponseItem::Other => {}
        }
    }

    // A notification can arrive between parallel results. Messages requires all
    // results to precede text in the user message immediately after tool_use.
    for message in &mut messages {
        if message.role == "user" {
            message
                .content
                .sort_by_key(|block| block["type"] != "tool_result");
        }
    }
    // Messages allows a standalone summary before either role. Keep adjacent
    // assistant blocks together for providers that require alternating roles.
    if let Some(block) = compaction {
        if let Some(first) = messages.first_mut()
            && first.role == "assistant"
        {
            first.content.insert(0, block);
        } else {
            messages.insert(
                0,
                AnthropicMessage {
                    role: "assistant",
                    content: vec![block],
                },
            );
        }
    } else if messages
        .first()
        .is_none_or(|message| message.role != "user")
    {
        messages.insert(
            0,
            AnthropicMessage {
                role: "user",
                content: vec![json!({ "type": "text", "text": "Continue." })],
            },
        );
    }

    // Limit repeated server-side pauses within a single assistant turn.
    let previous_searches = messages
        .last()
        .filter(|msg| msg.role == "assistant")
        .map_or(0, |msg| {
            msg.content
                .iter()
                .filter(|block| block["type"] == "server_tool_use")
                .count()
        });
    tools.remaining_search_turns = 5_usize.saturating_sub(previous_searches);

    // Apply ephemeral cache_control breakpoints for Anthropic prompt caching.
    if let Some(Value::Object(last_sys)) = system_blocks.last_mut() {
        last_sys.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
    }
    if let Some(Value::Object(last_tool)) = tools.definitions.last_mut() {
        last_tool.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
    }
    if let Some(last_user) = messages.iter_mut().rev().find(|msg| msg.role == "user")
        && let Some(Value::Object(last_block)) = last_user.content.last_mut()
    {
        last_block.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
    }

    let mut output_config = Map::new();
    if let Some(format) = request.text.as_ref().and_then(|text| text.format.as_ref()) {
        output_config.insert(
            "format".into(),
            json!({"type":"json_schema", "schema":format.schema}),
        );
    }
    let (thinking, max_tokens) =
        resolve_thinking_and_max_tokens(request, thinking_replay, &mut output_config);
    let tool_choice = if tools.definitions.is_empty() {
        None
    } else if request.tool_choice == "none" {
        Some(json!({"type":"none"}))
    } else if !request.parallel_tool_calls || request.tool_choice == "required" {
        let kind = if request.tool_choice == "required" {
            "any"
        } else {
            "auto"
        };
        Some(json!({"type":kind, "disable_parallel_tool_use": !request.parallel_tool_calls}))
    } else {
        None
    };

    BuiltAnthropicRequest {
        body: AnthropicMessagesRequest {
            model: request.model.clone(),
            max_tokens,
            system: system_blocks,
            messages,
            tools: std::mem::take(&mut tools.definitions),
            thinking,
            output_config,
            tool_choice,
            stream: true,
        },
        tools,
    }
}

fn parse_tool_arguments_object(arguments: &str) -> Value {
    if arguments.trim().is_empty() {
        return Value::Object(Map::new());
    }
    match serde_json::from_str::<Value>(arguments) {
        Ok(Value::Object(map)) => Value::Object(map),
        Ok(other) => json!({ "input": other }),
        Err(_) => json!({ "raw": arguments }),
    }
}

fn build_tool_result_block(call_id: &str, output: &FunctionCallOutputPayload) -> Value {
    let content = match &output.body {
        FunctionCallOutputBody::Text(text) => Value::String(text.clone()),
        FunctionCallOutputBody::ContentItems(items) => {
            let blocks: Vec<Value> = items
                .iter()
                .filter_map(|item| match item {
                    FunctionCallOutputContentItem::InputText { text } => {
                        Some(json!({ "type": "text", "text": text }))
                    }
                    FunctionCallOutputContentItem::InputImage { image_url, .. } => {
                        Some(image_url_to_anthropic_block(image_url))
                    }
                    FunctionCallOutputContentItem::InputAudio { .. }
                    | FunctionCallOutputContentItem::EncryptedContent { .. } => None,
                })
                .collect();
            if blocks.is_empty() {
                Value::String(String::new())
            } else {
                Value::Array(blocks)
            }
        }
    };

    let mut obj = Map::new();
    obj.insert("type".to_string(), Value::String("tool_result".to_string()));
    obj.insert(
        "tool_use_id".to_string(),
        Value::String(call_id.to_string()),
    );
    obj.insert("content".to_string(), content);
    if output.success == Some(false) {
        obj.insert("is_error".to_string(), Value::Bool(true));
    }
    Value::Object(obj)
}

fn content_items_to_plain_text(items: &[ContentItem]) -> String {
    items
        .iter()
        .filter_map(|item| match item {
            ContentItem::InputText { text } | ContentItem::OutputText { text } => {
                (!text.is_empty()).then_some(text.as_str())
            }
            ContentItem::InputImage { .. } | ContentItem::InputAudio { .. } => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn content_items_to_anthropic_blocks(items: &[ContentItem]) -> Vec<Value> {
    let mut blocks = Vec::new();
    for item in items {
        match item {
            ContentItem::InputText { text } | ContentItem::OutputText { text } => {
                if !text.is_empty() {
                    blocks.push(json!({ "type": "text", "text": text }));
                }
            }
            ContentItem::InputImage { image_url, .. } => {
                blocks.push(image_url_to_anthropic_block(image_url));
            }
            ContentItem::InputAudio { .. } => {}
        }
    }
    blocks
}

fn image_url_to_anthropic_block(image_url: &str) -> Value {
    if let Some(rest) = image_url.strip_prefix("data:")
        && let Some((meta, data)) = rest.split_once(',')
        && let Some(media_type) = meta.strip_suffix(";base64")
    {
        return json!({
            "type": if media_type == "application/pdf" { "document" } else { "image" },
            "source": {
                "type": "base64",
                "media_type": media_type,
                "data": data,
            }
        });
    }
    json!({
        "type": "image",
        "source": {
            "type": "url",
            "url": image_url,
        }
    })
}

fn reasoning_to_text(
    summary: &[ReasoningItemReasoningSummary],
    content: Option<&[ReasoningItemContent]>,
) -> String {
    if let Some(content) = content {
        let joined = content
            .iter()
            .map(|item| match item {
                ReasoningItemContent::ReasoningText { text }
                | ReasoningItemContent::Text { text } => text.as_str(),
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !joined.is_empty() {
            return joined;
        }
    }
    summary
        .iter()
        .map(|item| match item {
            ReasoningItemReasoningSummary::SummaryText { text } => text.as_str(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn push_message_blocks(
    messages: &mut Vec<AnthropicMessage>,
    role: &'static str,
    blocks: Vec<Value>,
) {
    if blocks.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut()
        && last.role == role
    {
        last.content.extend(blocks);
        return;
    }
    messages.push(AnthropicMessage {
        role,
        content: blocks,
    });
}

#[cfg(test)]
#[path = "../../test/anthropic_tests.rs"]
mod tests;
