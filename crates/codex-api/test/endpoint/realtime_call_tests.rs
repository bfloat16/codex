use super::*;
use crate::auth::AuthProvider;
use crate::endpoint::realtime_websocket::RealtimeEventParser;
use crate::endpoint::realtime_websocket::RealtimeOutputModality;
use crate::endpoint::realtime_websocket::RealtimeSessionMode;
use crate::provider::RetryConfig;
use codex_client::Request;
use codex_client::Response;
use codex_client::StreamResponse;
use codex_client::TransportError;
use codex_protocol::protocol::ConversationTextParams;
use codex_protocol::protocol::ConversationTextRole;
use codex_protocol::protocol::RealtimeVoice;
use http::StatusCode;
use pretty_assertions::assert_eq;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone)]
struct CapturingTransport {
    last_request: Arc<Mutex<Option<Request>>>,
    response_headers: HeaderMap,
}

impl CapturingTransport {
    fn new() -> Self {
        Self::with_location("/v1/realtime/calls/rtc_test")
    }

    fn with_location(location: &str) -> Self {
        let mut response_headers = HeaderMap::new();
        response_headers.insert(LOCATION, HeaderValue::from_str(location).unwrap());
        Self {
            last_request: Arc::new(Mutex::new(None)),
            response_headers,
        }
    }

    fn without_location() -> Self {
        Self {
            last_request: Arc::new(Mutex::new(None)),
            response_headers: HeaderMap::new(),
        }
    }
}

impl HttpTransport for CapturingTransport {
    async fn execute(&self, req: Request) -> Result<Response, TransportError> {
        *self.last_request.lock().unwrap() = Some(req);
        Ok(Response {
            status: StatusCode::OK,
            headers: self.response_headers.clone(),
            body: Bytes::from_static(b"v=0\r\n"),
        })
    }

    async fn stream(&self, _req: Request) -> Result<StreamResponse, TransportError> {
        Err(TransportError::Build("stream should not run".to_string()))
    }
}

#[derive(Clone, Default)]
struct DummyAuth;

impl AuthProvider for DummyAuth {
    fn add_auth_headers(&self, headers: &mut HeaderMap) {
        headers.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer test-token"),
        );
    }
}

fn provider(base_url: &str) -> Provider {
    Provider {
        name: "test".to_string(),
        base_url: base_url.to_string(),
        query_params: None,
        headers: HeaderMap::new(),
        retry: RetryConfig {
            max_attempts: 1,
            base_delay: Duration::from_millis(1),
            retry_429: false,
            retry_5xx: true,
            retry_transport: true,
        },
        stream_idle_timeout: Duration::from_secs(1),
    }
}

fn realtime_session_config(session_id: &str) -> RealtimeSessionConfig {
    RealtimeSessionConfig {
        instructions: "hi".to_string(),
        initial_items: Vec::new(),
        delegation_ack_filler: None,
        model: Some("gpt-realtime".to_string()),
        session_id: Some(session_id.to_string()),
        event_parser: RealtimeEventParser::V1,
        session_mode: RealtimeSessionMode::Conversational,
        output_modality: RealtimeOutputModality::Audio,
        voice: RealtimeVoice::Cove,
    }
}

fn realtime_v2_session_config(session_id: &str) -> RealtimeSessionConfig {
    RealtimeSessionConfig {
        event_parser: RealtimeEventParser::RealtimeV2,
        voice: RealtimeVoice::Marin,
        ..realtime_session_config(session_id)
    }
}

fn frameless_bidi_session_config(session_id: &str) -> RealtimeSessionConfig {
    RealtimeSessionConfig {
        event_parser: RealtimeEventParser::FramelessBidi,
        ..realtime_session_config(session_id)
    }
}

#[tokio::test]
async fn sends_sdp_offer_as_raw_body() {
    let transport = CapturingTransport::new();
    let client = RealtimeCallClient::new(
        transport.clone(),
        provider("https://api.openai.com/v1"),
        Arc::new(DummyAuth),
    );

    let response = client
        .create("v=offer\r\n".to_string())
        .await
        .expect("request should succeed");

    assert_eq!(
        response,
        RealtimeCallResponse {
            sdp: "v=0\r\n".to_string(),
            call_id: "rtc_test".to_string(),
        }
    );

    let request = transport.last_request.lock().unwrap().clone().unwrap();
    assert_eq!(request.method, Method::POST);
    assert_eq!(request.url, "https://api.openai.com/v1/realtime/calls");
    assert_eq!(
        request.headers.get(CONTENT_TYPE).unwrap(),
        HeaderValue::from_static("application/sdp")
    );
    assert_eq!(
        request
            .headers
            .get(http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok()),
        Some("Bearer test-token")
    );
    assert_eq!(
        request.body,
        Some(RequestBody::Raw(Bytes::from_static(b"v=offer\r\n")))
    );
}

#[tokio::test]
async fn extracts_call_id_from_forwarded_backend_location() {
    let transport = CapturingTransport::with_location("/v1/realtime/calls/calls/rtc_backend_test");
    let client = RealtimeCallClient::new(
        transport.clone(),
        provider("https://chatgpt.com/backend-api/codex"),
        Arc::new(DummyAuth),
    );

    let response = client
        .create("v=offer\r\n".to_string())
        .await
        .expect("request should succeed");

    assert_eq!(
        response,
        RealtimeCallResponse {
            sdp: "v=0\r\n".to_string(),
            call_id: "rtc_backend_test".to_string(),
        }
    );

    let request = transport.last_request.lock().unwrap().clone().unwrap();
    assert_eq!(request.method, Method::POST);
    assert_eq!(
        request.url,
        "https://chatgpt.com/backend-api/codex/realtime/calls"
    );
    assert_eq!(
        request.body,
        Some(RequestBody::Raw(Bytes::from_static(b"v=offer\r\n")))
    );
}

#[tokio::test]
async fn sends_api_session_call_as_multipart_body() {
    let transport = CapturingTransport::new();
    let client = RealtimeCallClient::new(
        transport.clone(),
        provider("https://api.openai.com/v1"),
        Arc::new(DummyAuth),
    );

    let response = client
        .create_with_session(
            "v=offer\r\n".to_string(),
            realtime_session_config("sess-api"),
        )
        .await
        .expect("request should succeed");

    assert_eq!(
        response,
        RealtimeCallResponse {
            sdp: "v=0\r\n".to_string(),
            call_id: "rtc_test".to_string(),
        }
    );

    let request = transport.last_request.lock().unwrap().clone().unwrap();
    assert_eq!(request.method, Method::POST);
    assert_eq!(
        request.url,
        "https://api.openai.com/v1/realtime/calls?intent=quicksilver&architecture=avas"
    );
    assert_eq!(
        request.headers.get(CONTENT_TYPE).unwrap(),
        HeaderValue::from_static(MULTIPART_CONTENT_TYPE)
    );
    let Some(RequestBody::Raw(body)) = request.body else {
        panic!("multipart body should be raw");
    };
    let body = std::str::from_utf8(&body).expect("multipart body should be utf-8");
    let mut session =
        realtime_session_json(realtime_session_config("sess-api")).expect("session should encode");
    session
        .as_object_mut()
        .expect("session should be an object")
        .remove("id");
    let session = to_string(&session).expect("session should serialize");
    assert_eq!(
        body,
        format!(
            "--codex-realtime-call-boundary\r\n\
             Content-Disposition: form-data; name=\"sdp\"\r\n\
             Content-Type: application/sdp\r\n\
             \r\n\
             v=offer\r\n\
             \r\n\
             --codex-realtime-call-boundary\r\n\
             Content-Disposition: form-data; name=\"session\"\r\n\
             Content-Type: application/json\r\n\
             \r\n\
             {session}\r\n\
             --codex-realtime-call-boundary--\r\n"
        )
    );
}

#[tokio::test]
async fn sends_frameless_session_call_to_live_without_legacy_query_params() {
    let transport = CapturingTransport::with_location("/v1/live/rtc_frameless");
    let client = RealtimeCallClient::new(
        transport.clone(),
        provider("https://api.openai.com/v1"),
        Arc::new(DummyAuth),
    );

    let response = client
        .create_with_session(
            "v=offer\r\n".to_string(),
            frameless_bidi_session_config("sess-api"),
        )
        .await
        .expect("request should succeed");

    assert_eq!(response.call_id, "rtc_frameless");
    let request = transport.last_request.lock().unwrap().clone().unwrap();
    assert_eq!(request.method, Method::POST);
    assert_eq!(request.url, "https://api.openai.com/v1/live");
    let Some(RequestBody::Raw(body)) = request.body else {
        panic!("multipart body should be raw");
    };
    let body = std::str::from_utf8(&body).expect("multipart body should be utf-8");
    assert!(body.contains("\"model\":\"gpt-realtime\""));
    assert!(body.contains("\"delegation\":{\"type\":\"client\"}"));
    assert!(!body.contains("\"id\":\"sess-api\""));
}

#[tokio::test]
async fn sends_session_call_with_avas_query_params() {
    let transport = CapturingTransport::new();
    let client = RealtimeCallClient::new(
        transport.clone(),
        provider("https://api.openai.com/v1"),
        Arc::new(DummyAuth),
    );

    let response = client
        .create_with_session_and_headers(
            "v=offer\r\n".to_string(),
            realtime_session_config("sess-api"),
            HeaderMap::new(),
        )
        .await
        .expect("request should succeed");

    assert_eq!(
        response,
        RealtimeCallResponse {
            sdp: "v=0\r\n".to_string(),
            call_id: "rtc_test".to_string(),
        }
    );

    let request = transport.last_request.lock().unwrap().clone().unwrap();
    assert_eq!(request.method, Method::POST);
    assert_eq!(
        request.url,
        "https://api.openai.com/v1/realtime/calls?intent=quicksilver&architecture=avas"
    );
}

#[tokio::test]
async fn rejects_v2_session_call_before_sending_request() {
    let transport = CapturingTransport::new();
    let client = RealtimeCallClient::new(
        transport.clone(),
        provider("https://api.openai.com/v1"),
        Arc::new(DummyAuth),
    );

    let err = client
        .create_with_session(
            "v=offer\r\n".to_string(),
            realtime_v2_session_config("sess-api"),
        )
        .await
        .expect_err("v2 session config should be rejected");

    assert_eq!(
        err.to_string(),
        "invalid request: AVAS realtime calls require realtime v1 or v3"
    );
    assert!(transport.last_request.lock().unwrap().is_none());
}

#[tokio::test]
async fn sends_backend_session_call_as_json_body() {
    let transport = CapturingTransport::new();
    let client = RealtimeCallClient::new(
        transport.clone(),
        provider("https://chatgpt.com/backend-api/codex"),
        Arc::new(DummyAuth),
    );

    let response = client
        .create_with_session(
            "v=offer\r\n".to_string(),
            realtime_session_config("sess-backend"),
        )
        .await
        .expect("request should succeed");

    assert_eq!(
        response,
        RealtimeCallResponse {
            sdp: "v=0\r\n".to_string(),
            call_id: "rtc_test".to_string(),
        }
    );

    let request = transport.last_request.lock().unwrap().clone().unwrap();
    assert_eq!(request.method, Method::POST);
    assert_eq!(
        request.url,
        "https://chatgpt.com/backend-api/codex/realtime/calls?intent=quicksilver&architecture=avas"
    );
    let mut expected_session = realtime_session_json(realtime_session_config("sess-backend"))
        .expect("session should encode");
    expected_session
        .as_object_mut()
        .expect("session should be an object")
        .remove("id");
    assert_eq!(
        request.body,
        Some(RequestBody::Json(
            to_value(BackendRealtimeCallRequest {
                sdp: "v=offer\r\n",
                session: &expected_session,
            })
            .expect("request should encode")
        ))
    );
}

#[tokio::test]
async fn sends_backend_frameless_session_call_to_realtime_calls() {
    let transport = CapturingTransport::with_location("/v1/live/rtc_backend_frameless");
    let client = RealtimeCallClient::new(
        transport.clone(),
        provider("https://chatgpt.com/backend-api/codex"),
        Arc::new(DummyAuth),
    );
    let mut session_config = frameless_bidi_session_config("sess-backend");
    session_config.initial_items = vec![
        ConversationTextParams {
            text: "Remember this.".to_string(),
            role: ConversationTextRole::Developer,
        },
        ConversationTextParams {
            text: "Understood.".to_string(),
            role: ConversationTextRole::Assistant,
        },
    ];

    let response = client
        .create_with_session("v=offer\r\n".to_string(), session_config)
        .await
        .expect("request should succeed");

    assert_eq!(response.call_id, "rtc_backend_frameless");
    let request = transport.last_request.lock().unwrap().clone().unwrap();
    assert_eq!(request.method, Method::POST);
    assert_eq!(
        request.url,
        "https://chatgpt.com/backend-api/codex/realtime/calls?intent=quicksilver&architecture=avas"
    );
    let Some(RequestBody::Json(body)) = request.body else {
        panic!("backend request body should be JSON");
    };
    assert_eq!(body["session"]["delegation"]["type"], "client");
    assert!(body["session"].get("id").is_none());
    assert_eq!(
        body["session"]["initial_items"],
        serde_json::json!([
            {
                "type": "message",
                "role": "developer",
                "content": [{"type": "input_text", "text": "Remember this."}],
            },
            {
                "type": "message",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "Understood."}],
            },
        ])
    );
}

#[tokio::test]
async fn errors_when_location_is_missing() {
    let transport = CapturingTransport::without_location();
    let client = RealtimeCallClient::new(
        transport,
        provider("https://api.openai.com/v1"),
        Arc::new(DummyAuth),
    );

    let err = client
        .create("v=offer\r\n".to_string())
        .await
        .expect_err("request should require Location");

    assert_eq!(
        err.to_string(),
        "stream error: realtime call response missing Location"
    );
}

#[test]
fn rejects_location_without_call_id() {
    let mut headers = HeaderMap::new();
    headers.insert(LOCATION, HeaderValue::from_static("/v1/realtime/calls"));

    let err = decode_call_id_from_location(&headers)
        .expect_err("Location without rtc_ segment should fail");

    assert_eq!(
        err.to_string(),
        "stream error: realtime call Location does not contain a call id: /v1/realtime/calls"
    );
}

#[test]
fn accepts_uuid_call_id_from_location() {
    let mut headers = HeaderMap::new();
    headers.insert(
        LOCATION,
        HeaderValue::from_static("/v1/realtime/calls/019eb97d-8e9a-7ff3-94b0-ea019babd5d7"),
    );

    let call_id = decode_call_id_from_location(&headers).expect("UUID call id should parse");

    assert_eq!(call_id, "019eb97d-8e9a-7ff3-94b0-ea019babd5d7");
}
