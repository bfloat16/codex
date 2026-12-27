//! HTTP client for Anthropic Messages API (`POST /messages`).

use std::sync::Arc;

use codex_client::EncodedJsonBody;
use codex_client::HttpTransport;
use codex_client::RequestCompression;
use codex_client::RequestTelemetry;
use http::HeaderMap;
use http::HeaderName;
use http::HeaderValue;
use http::Method;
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

/// Streaming client for providers speaking the Anthropic Messages API.
pub struct AnthropicMessagesClient<T: HttpTransport> {
    session: EndpointSession<T>,
    sse_telemetry: Option<Arc<dyn SseTelemetry>>,
    thinking_replay: AnthropicThinkingReplay,
}

impl<T: HttpTransport> AnthropicMessagesClient<T> {
    pub fn new(transport: T, provider: Provider, auth: SharedAuthProvider) -> Self {
        Self {
            session: EndpointSession::new(transport, provider, auth),
            sse_telemetry: None,
            thinking_replay: AnthropicThinkingReplay::SignedOnly,
        }
    }

    pub fn with_thinking_replay(mut self, thinking_replay: AnthropicThinkingReplay) -> Self {
        self.thinking_replay = thinking_replay;
        self
    }

    pub fn with_telemetry(
        self,
        request: Option<Arc<dyn RequestTelemetry>>,
        sse: Option<Arc<dyn SseTelemetry>>,
    ) -> Self {
        Self {
            session: self.session.with_request_telemetry(request),
            sse_telemetry: sse,
            thinking_replay: self.thinking_replay,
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
                    if !req.headers.contains_key(&ANTHROPIC_VERSION_HEADER) {
                        req.headers.insert(
                            ANTHROPIC_VERSION_HEADER,
                            HeaderValue::from_static(DEFAULT_ANTHROPIC_VERSION),
                        );
                    }
                    req.compression = RequestCompression::None;
                },
            )
            .await?;

        Ok(spawn_anthropic_response_stream(
            stream_response,
            Some(request_bytes),
            self.session.provider().stream_idle_timeout,
            self.sse_telemetry.clone(),
            built.freeform_tool_names,
        ))
    }
}
