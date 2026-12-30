//! HTTP client for Anthropic Messages API (`POST /messages`).

use std::sync::Arc;

use codex_client::EncodedJsonBody;
use codex_client::HttpTransport;
use codex_client::RequestCompression;
use codex_client::RequestTelemetry;
use codex_protocol::models::InternalChatMessageMetadataPassthrough;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::ModelInfo;
use http::HeaderMap;
use http::HeaderName;
use http::HeaderValue;
use http::Method;
use serde_json::Value;
use serde_json::json;
use std::time::Duration;
use tracing::instrument;

use crate::auth::SharedAuthProvider;
use crate::common::ResponseStream;
use crate::common::ResponsesApiRequest;
use crate::endpoint::responses::ResponsesOptions;
use crate::endpoint::session::EndpointSession;
use crate::error::ApiError;
use crate::provider::Provider;
use crate::requests::anthropic::AnthropicThinkingReplay;
use crate::requests::anthropic::build_anthropic_messages_request;
use crate::requests::headers::build_session_headers;
use crate::sse::anthropic::spawn_anthropic_response_stream;
use crate::telemetry::SseTelemetry;

pub const ANTHROPIC_MESSAGES_PATH: &str = "/messages";
const ANTHROPIC_VERSION_HEADER: HeaderName = HeaderName::from_static("anthropic-version");
const DEFAULT_ANTHROPIC_VERSION: &str = "2023-06-01";
const CONTEXT_1M_BETA: &str = "context-1m-2025-08-07";

const COMPACT_BETA: &str = "compact-2026-09-04";

/// Streaming client for providers speaking the Anthropic Messages API.
pub struct AnthropicMessagesClient<T: HttpTransport> {
    session: EndpointSession<T>,
    sse_telemetry: Option<Arc<dyn SseTelemetry>>,
    thinking_replay: AnthropicThinkingReplay,
    long_context: bool,
}

impl<T: HttpTransport> AnthropicMessagesClient<T> {
    pub fn new(transport: T, provider: Provider, auth: SharedAuthProvider) -> Self {
        Self {
            session: EndpointSession::new(transport, provider, auth),
            sse_telemetry: None,
            thinking_replay: AnthropicThinkingReplay::SignedOnly,
            long_context: false,
        }
    }

    pub fn with_thinking_replay(mut self, thinking_replay: AnthropicThinkingReplay) -> Self {
        self.thinking_replay = thinking_replay;
        self
    }

    /// Use the merged catalog limit before reserving local compaction headroom.
    pub fn with_model_info(mut self, model: &ModelInfo) -> Self {
        self.thinking_replay = if model.open_source {
            AnthropicThinkingReplay::AllowUnsigned
        } else {
            AnthropicThinkingReplay::SignedOnly
        };
        self.long_context = model
            .max_context_window
            .or(model.context_window)
            .is_some_and(|window| window >= 1_000_000);
        self
    }

    fn configure_headers(&self, headers: &mut HeaderMap, compact: bool) {
        if !headers.contains_key(&ANTHROPIC_VERSION_HEADER) {
            let version = if url::Url::parse(&self.session.provider().base_url)
                .is_ok_and(|url| url.host_str() == Some("api.anthropic.com"))
            {
                "2026-10-21"
            } else {
                DEFAULT_ANTHROPIC_VERSION
            };
            headers.insert(ANTHROPIC_VERSION_HEADER, HeaderValue::from_static(version));
        }
        let mut flags = headers
            .get_all("anthropic-beta")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .collect::<Vec<_>>();
        for (enabled, beta) in [
            (self.long_context, CONTEXT_1M_BETA),
            (compact, COMPACT_BETA),
        ] {
            if enabled && !flags.contains(&beta) {
                flags.push(beta);
            }
        }
        if !flags.is_empty()
            && let Ok(value) = HeaderValue::from_str(&flags.join(","))
        {
            headers.insert("anthropic-beta", value);
        }
    }

    /// Request an exact input count without sampling or adding an extra call to normal turns.
    pub async fn count_input_tokens(&self, request: &ResponsesApiRequest) -> Result<u64, ApiError> {
        let built = build_anthropic_messages_request(request, self.thinking_replay);
        let mut body =
            serde_json::to_value(built.body).map_err(|err| ApiError::InvalidRequest {
                message: err.to_string(),
            })?;
        if let Some(fields) = body.as_object_mut() {
            fields.remove("max_tokens");
            fields.remove("stream");
        }
        let compact = body["messages"][0]["content"][0]["type"] == "compaction";
        self.session
            .count_input_tokens("/messages/count_tokens", body, |req| {
                self.configure_headers(&mut req.headers, compact);
            })
            .await
    }

    /// Summarize via Messages, retaining the signed block for subsequent requests.
    pub async fn compact(
        &self,
        request: &ResponsesApiRequest,
        headers: HeaderMap,
        timeout: Duration,
    ) -> Result<Vec<ResponseItem>, ApiError> {
        let mut built = build_anthropic_messages_request(request, self.thinking_replay);
        built.body.stream = false;
        let mut body =
            serde_json::to_value(built.body).map_err(|err| ApiError::InvalidRequest {
                message: err.to_string(),
            })?;
        body["compaction"] = json!({"type":"summarize"});
        // The server runs its own summarizer. Avoid a high effort budget requiring streaming.
        if let Some(fields) = body.as_object_mut() {
            fields.remove("thinking");
            fields.remove("output_config");
        }
        let response = self
            .session
            .execute_with(
                Method::POST,
                ANTHROPIC_MESSAGES_PATH,
                headers,
                Some(body),
                |req| {
                    self.configure_headers(&mut req.headers, /*compact*/ true);
                    req.timeout = Some(timeout);
                },
            )
            .await?;
        let mut message: Value = serde_json::from_slice(&response.body)
            .map_err(|err| ApiError::Stream(err.to_string()))?;
        let block = message
            .pointer_mut("/content/0")
            .map(Value::take)
            .unwrap_or_default();
        if message["stop_reason"] != "compaction"
            || block["type"] != "compaction"
            || !block["content"]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty())
            || !block["signature"].as_str().is_some_and(|s| !s.is_empty())
        {
            return Err(ApiError::InvalidRequest {
                message: format!(
                    "Messages returned no signed summary (stop_reason: {})",
                    message["stop_reason"]
                ),
            });
        }
        Ok(vec![ResponseItem::ContextCompaction {
            id: None,
            encrypted_content: None,
            internal_chat_message_metadata_passthrough: Some(
                InternalChatMessageMetadataPassthrough {
                    anthropic_block: Some(Box::new(block)),
                    ..Default::default()
                },
            ),
        }])
    }

    pub fn with_telemetry(
        self,
        request: Option<Arc<dyn RequestTelemetry>>,
        sse: Option<Arc<dyn SseTelemetry>>,
    ) -> Self {
        Self {
            session: self.session.with_request_telemetry(request),
            sse_telemetry: sse,
            ..self
        }
    }

    #[instrument(
        name = "anthropic.stream_request",
        level = "info",
        skip_all,
        fields(
            transport = "anthropic_messages_http",
            http.method = "POST",
            api.path = ANTHROPIC_MESSAGES_PATH
        )
    )]
    pub async fn stream_request(
        &self,
        request: ResponsesApiRequest,
        options: ResponsesOptions,
    ) -> Result<ResponseStream, ApiError> {
        let built = build_anthropic_messages_request(&request, self.thinking_replay);
        let compact = built
            .body
            .messages
            .first()
            .and_then(|msg| msg.content.first())
            .is_some_and(|block| block["type"] == "compaction");
        let body = EncodedJsonBody::encode(&built.body).map_err(|err| {
            ApiError::Stream(format!(
                "failed to encode Anthropic messages request: {err}"
            ))
        })?;

        let mut headers: HeaderMap = options.extra_headers;
        headers.extend(build_session_headers(options.session_id, options.thread_id));

        let (stream_response, request_bytes) = self
            .session
            .stream_encoded_json_with(
                Method::POST,
                ANTHROPIC_MESSAGES_PATH,
                headers,
                Some(body),
                |req| {
                    req.headers.insert(
                        http::header::ACCEPT,
                        HeaderValue::from_static("text/event-stream"),
                    );
                    self.configure_headers(&mut req.headers, compact);
                    req.compression = RequestCompression::None;
                },
            )
            .await?;

        Ok(spawn_anthropic_response_stream(
            stream_response,
            Some(request_bytes),
            self.session.provider().stream_idle_timeout,
            self.sse_telemetry.clone(),
            built.tools,
        ))
    }
}
