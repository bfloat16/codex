//! Translates Codex [`ResponsesApiRequest`] payloads into Anthropic Messages API JSON requests.

use std::collections::HashSet;

use codex_protocol::models::AgentMessageInputContent;
use codex_protocol::models::ContentItem;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::FunctionCallOutputPayload;
use codex_protocol::models::ReasoningItemContent;
use codex_protocol::models::ReasoningItemReasoningSummary;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::ReasoningEffort;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::common::ResponsesApiRequest;

const DEFAULT_MAX_TOKENS: u32 = 16_384;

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
    pub(crate) thinking: Option<AnthropicThinking>,
    pub(crate) stream: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AnthropicMessage {
    pub(crate) role: &'static str,
    pub(crate) content: Vec<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct AnthropicThinking {
    #[serde(rename = "type")]
    pub(crate) kind: &'static str,
    pub(crate) budget_tokens: u32,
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
    pub(crate) freeform_tool_names: HashSet<String>,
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

    let mut raw_tools: Vec<Value> = Vec::new();
    if let Some(tools) = &request.tools
        && let Ok(Value::Array(items)) = serde_json::from_str::<Value>(tools.as_raw_value().get())
    {
        flatten_tool_entries(&items, &mut raw_tools);
    }

    let mut messages: Vec<AnthropicMessage> = Vec::new();
    for item in &request.input {
        match item {
            ResponseItem::AdditionalTools { tools, .. } => {
                flatten_tool_entries(tools, &mut raw_tools);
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
                        "name": name,
                        "input": input,
                    })],
                );
            }
            ResponseItem::CustomToolCall {
                call_id,
                name,
                input,
                ..
            } => {
                push_message_blocks(
                    &mut messages,
                    "assistant",
                    vec![json!({
                        "type": "tool_use",
                        "id": call_id,
                        "name": name,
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
            ResponseItem::FunctionCallOutput { call_id: None, .. }
            | ResponseItem::LocalShellCall { .. }
            | ResponseItem::ToolSearchCall { .. }
            | ResponseItem::ToolSearchOutput { .. }
            | ResponseItem::WebSearchCall { .. }
            | ResponseItem::ImageGenerationCall { .. }
            | ResponseItem::Compaction { .. }
            | ResponseItem::ContextCompaction { .. }
            | ResponseItem::ConfigurationUpdate { .. }
            | ResponseItem::CompactionTrigger { .. }
            | ResponseItem::Other => {}
        }
    }

    let (mut tools, freeform_tool_names) = convert_tools(&raw_tools);

    if messages.is_empty() {
        messages.push(AnthropicMessage {
            role: "user",
            content: vec![json!({ "type": "text", "text": "Continue." })],
        });
    } else if messages[0].role != "user" {
        messages.insert(
            0,
            AnthropicMessage {
                role: "user",
                content: vec![json!({ "type": "text", "text": "Continue." })],
            },
        );
    }

    // Apply ephemeral cache_control breakpoints for Anthropic prompt caching.
    if let Some(Value::Object(last_sys)) = system_blocks.last_mut() {
        last_sys.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
    }
    if let Some(Value::Object(last_tool)) = tools.last_mut() {
        last_tool.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
    }
    if let Some(last_user) = messages.iter_mut().rev().find(|msg| msg.role == "user")
        && let Some(Value::Object(last_block)) = last_user.content.last_mut()
    {
        last_block.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
    }

    let (thinking, max_tokens) = resolve_thinking_and_max_tokens(request);

    BuiltAnthropicRequest {
        body: AnthropicMessagesRequest {
            model: request.model.clone(),
            max_tokens,
            system: system_blocks,
            messages,
            tools,
            thinking,
            stream: true,
        },
        freeform_tool_names,
    }
}

fn resolve_thinking_and_max_tokens(
    request: &ResponsesApiRequest,
) -> (Option<AnthropicThinking>, u32) {
    let Some(effort) = request
        .reasoning
        .as_ref()
        .and_then(|reasoning| reasoning.effort.as_ref())
    else {
        return (None, DEFAULT_MAX_TOKENS);
    };

    let budget_tokens = match effort {
        ReasoningEffort::None => return (None, DEFAULT_MAX_TOKENS),
        ReasoningEffort::Minimal | ReasoningEffort::Low => 2_048,
        ReasoningEffort::Medium => 8_192,
        ReasoningEffort::High => 16_384,
        ReasoningEffort::XHigh
        | ReasoningEffort::Max
        | ReasoningEffort::Ultra
        | ReasoningEffort::Persistent => 24_576,
        ReasoningEffort::Custom(value) if value == "disabled" => 24_576,
        ReasoningEffort::Custom(_) => 8_192,
    };

    // Anthropic requires `max_tokens` to be strictly greater than `thinking.budget_tokens`.
    let max_tokens = DEFAULT_MAX_TOKENS.max(budget_tokens + 8_192);
    (
        Some(AnthropicThinking {
            kind: "enabled",
            budget_tokens,
        }),
        max_tokens,
    )
}

fn flatten_tool_entries(entries: &[Value], out: &mut Vec<Value>) {
    for entry in entries {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        if obj.get("type").and_then(Value::as_str) == Some("namespace")
            && let Some(Value::Array(nested)) = obj.get("tools")
        {
            flatten_tool_entries(nested, out);
        } else {
            out.push(entry.clone());
        }
    }
}

fn convert_tools(raw_tools: &[Value]) -> (Vec<Value>, HashSet<String>) {
    let mut tools = Vec::new();
    let mut seen_names = HashSet::new();
    let mut freeform_tool_names = HashSet::new();

    for tool in raw_tools {
        let Some(obj) = tool.as_object() else {
            continue;
        };
        let Some(tool_type) = obj.get("type").and_then(Value::as_str) else {
            continue;
        };
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        if !seen_names.insert(name.to_string()) {
            continue;
        }
        let description = obj
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default();

        match tool_type {
            "function" => {
                let input_schema = normalize_input_schema(obj.get("parameters"));
                tools.push(json!({
                    "name": name,
                    "description": description,
                    "input_schema": input_schema,
                }));
            }
            "custom" => {
                freeform_tool_names.insert(name.to_string());
                let full_description = if description.is_empty() {
                    "Pass the raw tool input string in the `input` property.".to_string()
                } else {
                    format!(
                        "{description}\nPass the raw tool input string in the `input` property."
                    )
                };
                tools.push(json!({
                    "name": name,
                    "description": full_description,
                    "input_schema": {
                        "type": "object",
                        "properties": {
                            "input": {
                                "type": "string",
                                "description": "Raw freeform input payload for this tool."
                            }
                        },
                        "required": ["input"],
                        "additionalProperties": false
                    }
                }));
            }
            _ => {
                // Skip OpenAI-only hosted tools (e.g. `web_search`).
            }
        }
    }

    (tools, freeform_tool_names)
}

fn normalize_input_schema(parameters: Option<&Value>) -> Value {
    match parameters {
        Some(Value::Object(map)) => {
            let mut normalized = map.clone();
            normalized
                .entry("type".to_string())
                .or_insert_with(|| Value::String("object".to_string()));
            Value::Object(normalized)
        }
        _ => json!({
            "type": "object",
            "properties": {}
        }),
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
            "type": "image",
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
