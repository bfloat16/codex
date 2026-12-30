//! Translates Anthropic Messages API SSE streams into Codex [`ResponseEvent`] streams.

use crate::requests::anthropic_tools::AnthropicTools;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use super::anthropic_web;
use codex_client::ByteStream;
use codex_client::StreamResponse;
use codex_protocol::ResponseItemId;
use codex_protocol::models::ReasoningItemContent;
use codex_protocol::models::ReasoningItemReasoningSummary;
use codex_protocol::models::ResponseItem;
use codex_protocol::protocol::TokenUsage;
use eventsource_stream::Eventsource;
use futures::StreamExt;
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio::time::timeout;
use tracing::debug;
use tracing::trace;
use url::Url;

use crate::common::ResponseEvent;
use crate::common::ResponseStream;
use crate::error::ApiError;
use crate::telemetry::SseTelemetry;

const REQUEST_ID_HEADER: &str = "request-id";

pub(crate) fn spawn_anthropic_response_stream(
    stream_response: StreamResponse,
    request_bytes: Option<u64>,
    idle_timeout: Duration,
    telemetry: Option<Arc<dyn SseTelemetry>>,
    tools: AnthropicTools,
) -> ResponseStream {
    let upstream_request_id = stream_response
        .headers
        .get(REQUEST_ID_HEADER)
        .or_else(|| stream_response.headers.get("x-request-id"))
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);

    let (tx_event, rx_event) = mpsc::channel::<Result<ResponseEvent, ApiError>>(1600);
    tokio::spawn(async move {
        if let Some(request_bytes) = request_bytes {
            let _ = tx_event
                .send(Ok(ResponseEvent::RequestBytesSent(request_bytes)))
                .await;
        }
        process_anthropic_sse(
            stream_response.bytes,
            tx_event,
            idle_timeout,
            telemetry,
            tools,
        )
        .await;
    });

    ResponseStream {
        rx_event,
        upstream_request_id,
    }
}

#[derive(Debug)]
enum ActiveBlock {
    Text {
        id: String,
        text: String,
        citations: Vec<Value>,
    },
    ServerSearch {
        block: Value,
        input: String,
    },
    SearchResult(Value),
    Thinking {
        id: String,
        summary_index: i64,
        thinking: String,
        signature: String,
    },
    RedactedThinking {
        id: String,
        data: String,
    },
    ToolUse {
        id: String,
        name: String,
        json_buf: String,
    },
}

#[derive(Debug, Default)]
pub(crate) struct AnthropicSseState {
    tools: AnthropicTools,
    message_id: String,
    active_blocks: HashMap<usize, ActiveBlock>,
    displayed_citations: HashSet<Url>,
    next_summary_index: i64,
    input_tokens: i64,
    cached_input_tokens: i64,
    cache_creation_input_tokens: i64,
    output_tokens: i64,
    thinking_tokens: i64,
    stop_explanation: Option<String>,
    saw_tool_use: bool,
    saw_search: bool,
    stop_reason: Option<String>,
    completed: bool,
}

impl AnthropicSseState {
    pub(crate) fn new(tools: AnthropicTools) -> Self {
        Self {
            tools,
            ..Self::default()
        }
    }

    pub(crate) fn handle_event(
        &mut self,
        event_type: &str,
        data: &str,
    ) -> Result<Vec<ResponseEvent>, ApiError> {
        let parsed: Value = serde_json::from_str(data).map_err(|err| {
            ApiError::Stream(format!(
                "failed to parse Anthropic SSE event `{event_type}`: {err}"
            ))
        })?;
        let kind = parsed
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(event_type);

        match kind {
            "ping" => Ok(Vec::new()),
            "message_start" => self.handle_message_start(&parsed),
            "content_block_start" => self.handle_content_block_start(&parsed),
            "content_block_delta" => self.handle_content_block_delta(&parsed),
            "content_block_stop" => self.handle_content_block_stop(&parsed),
            "message_delta" => self.handle_message_delta(&parsed),
            "message_stop" => self.handle_message_stop(),
            "error" => Err(map_anthropic_stream_error(&parsed)),
            other => {
                trace!("ignoring unhandled Anthropic SSE event: {other}");
                Ok(Vec::new())
            }
        }
    }

    fn handle_message_start(&mut self, value: &Value) -> Result<Vec<ResponseEvent>, ApiError> {
        if let Some(message) = value.get("message") {
            if let Some(id) = message.get("id").and_then(Value::as_str) {
                self.message_id = id.to_string();
            }
            if let Some(usage) = message.get("usage") {
                self.update_usage(usage);
            }
        }
        Ok(vec![ResponseEvent::Created {
            response_id: (!self.message_id.is_empty()).then(|| self.message_id.clone()),
        }])
    }

    fn handle_content_block_start(
        &mut self,
        value: &Value,
    ) -> Result<Vec<ResponseEvent>, ApiError> {
        let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        let Some(block) = value.get("content_block") else {
            return Ok(Vec::new());
        };
        let block_type = block
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();

        match block_type {
            "text" => {
                let id = format!("{}-text-{index}", self.message_id);
                let initial_text = block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let mut events = vec![ResponseEvent::OutputItemAdded(ResponseItem::Message {
                    id: Some(ResponseItemId::from_server(id.clone())),
                    role: "assistant".to_string(),
                    content: Vec::new(),
                    phase: None,
                    internal_chat_message_metadata_passthrough: None,
                })];
                if !initial_text.is_empty() {
                    events.push(ResponseEvent::OutputTextDelta(initial_text.clone()));
                }
                self.active_blocks.insert(
                    index,
                    ActiveBlock::Text {
                        id,
                        text: initial_text,
                        citations: block["citations"].as_array().cloned().unwrap_or_default(),
                    },
                );
                Ok(events)
            }
            "thinking" => {
                let id = format!("{}-thinking-{index}", self.message_id);
                let summary_index = self.next_summary_index;
                self.next_summary_index += 1;
                let initial_thinking = block
                    .get("thinking")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let initial_sig = block
                    .get("signature")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let mut events = vec![
                    ResponseEvent::OutputItemAdded(ResponseItem::Reasoning {
                        id: Some(ResponseItemId::from_server(id.clone())),
                        summary: Vec::new(),
                        content: None,
                        encrypted_content: None,
                        internal_chat_message_metadata_passthrough: None,
                    }),
                    ResponseEvent::ReasoningSummaryPartAdded { summary_index },
                ];
                if !initial_thinking.is_empty() {
                    events.push(ResponseEvent::ReasoningSummaryDelta {
                        delta: initial_thinking.clone(),
                        summary_index,
                    });
                }
                self.active_blocks.insert(
                    index,
                    ActiveBlock::Thinking {
                        id,
                        summary_index,
                        thinking: initial_thinking,
                        signature: initial_sig,
                    },
                );
                Ok(events)
            }
            "redacted_thinking" => {
                let id = format!("{}-redacted-thinking-{index}", self.message_id);
                let data = block
                    .get("data")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let events = vec![ResponseEvent::OutputItemAdded(ResponseItem::Reasoning {
                    id: Some(ResponseItemId::from_server(id.clone())),
                    summary: Vec::new(),
                    content: None,
                    encrypted_content: (!data.is_empty()).then_some(data.clone()),
                    internal_chat_message_metadata_passthrough: None,
                })];
                self.active_blocks
                    .insert(index, ActiveBlock::RedactedThinking { id, data });
                Ok(events)
            }
            "server_tool_use" if block["name"] == "web_search" => {
                self.active_blocks.insert(
                    index,
                    ActiveBlock::ServerSearch {
                        block: block.clone(),
                        input: String::new(),
                    },
                );
                Ok(Vec::new())
            }
            "web_search_tool_result" => {
                self.active_blocks
                    .insert(index, ActiveBlock::SearchResult(block.clone()));
                Ok(Vec::new())
            }
            "tool_use" => {
                let id = block
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{}-tool-{index}", self.message_id));
                let name = block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let initial_json = block
                    .get("input")
                    .filter(|v| v.as_object().is_some_and(|map| !map.is_empty()))
                    .and_then(|v| serde_json::to_string(v).ok())
                    .unwrap_or_default();
                self.active_blocks.insert(
                    index,
                    ActiveBlock::ToolUse {
                        id,
                        name,
                        json_buf: initial_json,
                    },
                );
                Ok(Vec::new())
            }
            other => {
                debug!("ignoring unsupported Anthropic content_block type: {other}");
                Ok(Vec::new())
            }
        }
    }

    fn handle_content_block_delta(
        &mut self,
        value: &Value,
    ) -> Result<Vec<ResponseEvent>, ApiError> {
        let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        let Some(delta) = value.get("delta") else {
            return Ok(Vec::new());
        };
        let delta_type = delta
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();

        let Some(active) = self.active_blocks.get_mut(&index) else {
            return Ok(Vec::new());
        };

        match (active, delta_type) {
            (ActiveBlock::Text { text, .. }, "text_delta") => {
                if let Some(chunk) = delta.get("text").and_then(Value::as_str) {
                    text.push_str(chunk);
                    return Ok(vec![ResponseEvent::OutputTextDelta(chunk.to_string())]);
                }
            }
            (
                ActiveBlock::Thinking {
                    thinking,
                    summary_index,
                    ..
                },
                "thinking_delta",
            ) => {
                if let Some(chunk) = delta.get("thinking").and_then(Value::as_str) {
                    thinking.push_str(chunk);
                    return Ok(vec![
                        ResponseEvent::ReasoningSummaryDelta {
                            delta: chunk.to_string(),
                            summary_index: *summary_index,
                        },
                        ResponseEvent::ReasoningContentDelta {
                            delta: chunk.to_string(),
                            content_index: *summary_index,
                        },
                    ]);
                }
            }
            (ActiveBlock::Thinking { signature, .. }, "signature_delta") => {
                if let Some(chunk) = delta.get("signature").and_then(Value::as_str) {
                    signature.push_str(chunk);
                }
            }
            (ActiveBlock::Text { citations, .. }, "citations_delta") => {
                if let Some(citation) = delta.get("citation") {
                    citations.push(citation.clone());
                }
            }
            (
                ActiveBlock::ServerSearch {
                    input: json_buf, ..
                }
                | ActiveBlock::ToolUse { json_buf, .. },
                "input_json_delta",
            ) => {
                if let Some(partial) = delta.get("partial_json").and_then(Value::as_str) {
                    json_buf.push_str(partial);
                }
            }
            _ => {}
        }
        Ok(Vec::new())
    }

    fn handle_content_block_stop(&mut self, value: &Value) -> Result<Vec<ResponseEvent>, ApiError> {
        let index = value.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
        let Some(active) = self.active_blocks.remove(&index) else {
            return Ok(Vec::new());
        };

        match active {
            ActiveBlock::Text {
                id,
                text,
                citations,
            } => Ok(anthropic_web::finish_text(
                id,
                text,
                citations,
                &mut self.displayed_citations,
            )),
            ActiveBlock::ServerSearch { block, input } => {
                self.saw_search = true;
                Ok(vec![ResponseEvent::OutputItemDone(
                    anthropic_web::finish_search(block, &input)?,
                )])
            }
            ActiveBlock::SearchResult(block) => {
                self.saw_search = true;
                Ok(vec![ResponseEvent::OutputItemDone(ResponseItem::Message {
                    id: Some(ResponseItemId::from_server(format!(
                        "{}-search-{index}",
                        self.message_id
                    ))),
                    role: "assistant".into(),
                    content: Vec::new(),
                    phase: None,
                    internal_chat_message_metadata_passthrough: Some(anthropic_web::metadata(
                        block,
                    )),
                })])
            }
            ActiveBlock::Thinking {
                id,
                summary_index,
                thinking,
                signature,
            } => Ok(vec![
                ResponseEvent::ReasoningSummaryDone {
                    item_id: id.clone(),
                    text: thinking.clone(),
                    summary_index,
                },
                ResponseEvent::OutputItemDone(ResponseItem::Reasoning {
                    id: Some(ResponseItemId::from_server(id)),
                    summary: vec![ReasoningItemReasoningSummary::SummaryText {
                        text: thinking.clone(),
                    }],
                    content: Some(vec![ReasoningItemContent::ReasoningText { text: thinking }]),
                    encrypted_content: (!signature.is_empty()).then_some(signature),
                    internal_chat_message_metadata_passthrough: None,
                }),
            ]),
            ActiveBlock::RedactedThinking { id, data } => {
                if data.is_empty() {
                    Ok(Vec::new())
                } else {
                    Ok(vec![ResponseEvent::OutputItemDone(
                        ResponseItem::Reasoning {
                            id: Some(ResponseItemId::from_server(id)),
                            summary: Vec::new(),
                            content: None,
                            encrypted_content: Some(data),
                            internal_chat_message_metadata_passthrough: None,
                        },
                    )])
                }
            }
            ActiveBlock::ToolUse { id, name, json_buf } => {
                self.saw_tool_use = true;
                let json_buf = if json_buf.trim().is_empty() {
                    "{}".to_owned()
                } else {
                    json_buf
                };
                if self.tools.search.as_deref() == Some(&name) {
                    let arguments = serde_json::from_str(&json_buf).map_err(|err| {
                        ApiError::InvalidRequest {
                            message: format!("Invalid tool_search input: {err}"),
                        }
                    })?;
                    return Ok(vec![ResponseEvent::OutputItemDone(
                        ResponseItem::ToolSearchCall {
                            id: Some(ResponseItemId::from_server(id.clone())),
                            call_id: Some(id),
                            status: Some("completed".into()),
                            execution: "client".into(),
                            arguments,
                            internal_chat_message_metadata_passthrough: None,
                        },
                    )]);
                }
                let is_freeform = self.tools.freeform.contains(&name);
                let codex_protocol::ToolName { name, namespace } = self
                    .tools
                    .names
                    .get(&name)
                    .cloned()
                    .unwrap_or_else(|| codex_protocol::ToolName::plain(name));
                if is_freeform {
                    let input = extract_freeform_input(&json_buf);
                    Ok(vec![ResponseEvent::OutputItemDone(
                        ResponseItem::CustomToolCall {
                            id: Some(ResponseItemId::from_server(id.clone())),
                            status: None,
                            call_id: id,
                            name,
                            namespace,
                            input,
                            internal_chat_message_metadata_passthrough: None,
                        },
                    )])
                } else {
                    Ok(vec![ResponseEvent::OutputItemDone(
                        ResponseItem::FunctionCall {
                            id: Some(ResponseItemId::from_server(id.clone())),
                            name,
                            namespace,
                            arguments: json_buf,
                            encrypted_function_args: None,
                            call_id: id,
                            internal_chat_message_metadata_passthrough: None,
                        },
                    )])
                }
            }
        }
    }

    fn handle_message_delta(&mut self, value: &Value) -> Result<Vec<ResponseEvent>, ApiError> {
        if let Some(delta) = value.get("delta")
            && let Some(reason) = delta.get("stop_reason").and_then(Value::as_str)
        {
            self.stop_reason = Some(reason.to_string());
            self.stop_explanation = delta["stop_details"]["explanation"]
                .as_str()
                .map(str::to_owned);
        }
        if let Some(usage) = value.get("usage") {
            self.update_usage(usage);
        }
        Ok(Vec::new())
    }

    fn update_usage(&mut self, usage: &Value) {
        // Delta counts are cumulative. Some compatible providers send zero
        // placeholders for the input counts already sent at message_start.
        if let Some(input) = usage.get("input_tokens").and_then(Value::as_i64)
            && input > 0
        {
            self.input_tokens = input;
        }
        if let Some(cache_read) = usage.get("cache_read_input_tokens").and_then(Value::as_i64)
            && cache_read > 0
        {
            self.cached_input_tokens = cache_read;
        }
        if let Some(cache_creation) = usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_i64)
            && cache_creation > 0
        {
            self.cache_creation_input_tokens = cache_creation;
        }
        if let Some(out) = usage.get("output_tokens").and_then(Value::as_i64) {
            self.output_tokens = out;
        }
        if let Some(tokens) = usage["output_tokens_details"]["thinking_tokens"].as_i64() {
            self.thinking_tokens = tokens;
        }
    }

    fn handle_message_stop(&mut self) -> Result<Vec<ResponseEvent>, ApiError> {
        self.completed = true;
        let end_turn = match self.stop_reason.as_deref() {
            Some("tool_use") if self.saw_tool_use => Some(false),
            Some("pause_turn")
                if self.saw_search
                    && !self.saw_tool_use
                    && self.tools.remaining_search_turns > 0 =>
            {
                Some(false)
            }
            Some("end_turn" | "stop_sequence") => Some(true),
            Some("model_context_window_exceeded") => return Err(ApiError::ContextWindowExceeded),
            // A retry of a refusal, truncated response or unsupported server-tool
            // continuation would prefill an assistant message or repeat the turn.
            Some(reason) => {
                let mut message = format!("Anthropic response stopped: {reason}");
                if let Some(explanation) = self.stop_explanation.as_deref() {
                    message.push_str(". ");
                    message.push_str(explanation);
                }
                return Err(ApiError::InvalidRequest { message });
            }
            None => None,
        };

        let total_input_tokens =
            self.input_tokens + self.cached_input_tokens + self.cache_creation_input_tokens;
        let token_usage = TokenUsage {
            input_tokens: total_input_tokens,
            cached_input_tokens: self.cached_input_tokens,
            cache_write_input_tokens: self.cache_creation_input_tokens,
            output_tokens: self.output_tokens,
            reasoning_output_tokens: self.thinking_tokens,
            total_tokens: total_input_tokens + self.output_tokens,
            codex_rollout_budget_units: None,
        };
        Ok(vec![ResponseEvent::Completed {
            response_id: self.message_id.clone(),
            token_usage: Some(token_usage),
            usage_metadata: None,
            end_turn,
        }])
    }
}

fn extract_freeform_input(json_buf: &str) -> String {
    if let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(json_buf)
        && let Some(Value::String(input)) = map.remove("input")
    {
        return input;
    }
    json_buf.to_string()
}

#[derive(Debug, Deserialize)]
struct AnthropicErrorBody {
    #[serde(rename = "type")]
    kind: Option<String>,
    message: Option<String>,
}

fn map_anthropic_stream_error(value: &Value) -> ApiError {
    let err: Option<AnthropicErrorBody> = value
        .get("error")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let Some(err) = err else {
        return ApiError::Stream("Anthropic error event received".to_string());
    };
    let message = err.message.unwrap_or_default();
    match err.kind.as_deref() {
        Some("overloaded_error") => ApiError::ServerOverloaded,
        Some("rate_limit_error") => ApiError::RateLimitExceeded {
            message,
            delay: None,
        },
        Some(
            "invalid_request_error"
            | "request_too_large"
            | "authentication_error"
            | "permission_error"
            | "not_found_error",
        ) => {
            if crate::api_bridge::is_context_error(&message) {
                ApiError::ContextWindowExceeded
            } else {
                ApiError::InvalidRequest { message }
            }
        }
        _ => ApiError::Stream(if message.is_empty() {
            "Anthropic error event received".to_string()
        } else {
            message
        }),
    }
}

async fn process_anthropic_sse(
    stream: ByteStream,
    tx_event: mpsc::Sender<Result<ResponseEvent, ApiError>>,
    idle_timeout: Duration,
    telemetry: Option<Arc<dyn SseTelemetry>>,
    tools: AnthropicTools,
) {
    let mut response_bytes_received: u64 = 0;
    let progress_tx = tx_event.clone();
    let tracked_stream = stream.inspect(move |chunk| {
        if let Ok(bytes) = chunk {
            response_bytes_received = response_bytes_received
                .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
            let _ = progress_tx.try_send(Ok(ResponseEvent::ResponseBytesReceived(
                response_bytes_received,
            )));
        }
    });
    let mut sse_stream = tracked_stream.eventsource();
    let mut state = AnthropicSseState::new(tools);
    // Do not dispatch side effects from a truncated or schema-invalid message.
    let mut pending = Vec::new();

    loop {
        let start = Instant::now();
        let next_event = timeout(idle_timeout, sse_stream.next()).await;
        let duration = start.elapsed();
        if let Some(telemetry) = &telemetry {
            telemetry.on_sse_poll(&next_event, duration);
        }

        let item = match next_event {
            Ok(Some(item)) => item,
            Ok(None) => {
                if !state.completed {
                    let _ = tx_event
                        .send(Err(ApiError::Stream(
                            "stream closed before message_stop".to_string(),
                        )))
                        .await;
                }
                return;
            }
            Err(_) => {
                let err = ApiError::Stream("idle timeout waiting for Anthropic SSE".to_string());
                let _ = tx_event.send(Err(err)).await;
                return;
            }
        };

        let event = match item {
            Ok(event) => event,
            Err(err) => {
                let api_err = ApiError::Stream(format!("Anthropic SSE transport error: {err}"));
                let _ = tx_event.send(Err(api_err)).await;
                return;
            }
        };

        if event.data.trim().is_empty() {
            continue;
        }

        match state.handle_event(&event.event, &event.data) {
            Ok(events) => {
                if state.saw_tool_use && !state.completed {
                    pending.extend(events);
                    continue;
                }
                for response_event in pending.drain(..).chain(events) {
                    let is_completed = matches!(response_event, ResponseEvent::Completed { .. });
                    if tx_event.send(Ok(response_event)).await.is_err() {
                        return;
                    }
                    if is_completed {
                        return;
                    }
                }
            }
            Err(err) => {
                let _ = tx_event.send(Err(err)).await;
                return;
            }
        }
    }
}
