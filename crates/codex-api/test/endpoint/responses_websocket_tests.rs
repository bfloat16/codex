use super::*;
use crate::common::ResponseCreateWsRequest;
use crate::common::ResponsesApiRequest;
use codex_protocol::ResponseItemId;
use codex_protocol::models::ContentItem;
use codex_protocol::models::ResponseItem;
use pretty_assertions::assert_eq;
use serde_json::json;
use serde_json::value::RawValue;
use serde_json::value::to_raw_value;
use std::collections::HashMap;
use std::sync::Arc;

#[test]
fn direct_serialization_preserves_websocket_request_payload() {
    let mut api_request = ResponsesApiRequest {
        model: "gpt-test".to_string(),
        instructions: "Use the available tools.".to_string(),
        input: vec![ResponseItem::Message {
            id: Some(ResponseItemId::with_suffix("msg", "1")),
            role: "user".to_string(),
            content: vec![ContentItem::InputText {
                text: "hello".to_string(),
            }],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        }],
        tools: Some(
            Arc::<RawValue>::from(
                to_raw_value(&vec![json!({
                    "type": "function",
                    "name": "lookup",
                    "parameters": {"type": "object"}
                })])
                .expect("serialize tools"),
            )
            .into(),
        ),
        tool_choice: "auto".to_string(),
        parallel_tool_calls: true,
        reasoning: None,
        store: false,
        stream: true,
        stream_options: None,
        include: vec!["reasoning.encrypted_content".to_string()],
        service_tier: Some("priority".to_string()),
        prompt_cache_key: Some("cache-key".to_string()),
        text: None,
        access_programs: Some(codex_protocol::turn_input::CyberAccessProgram::DaybreakBlue.into()),
        client_metadata: Some(HashMap::from([(
            "traceparent".to_string(),
            "00-0123456789abcdef0123456789abcdef-0123456789abcdef-01".to_string(),
        )])),
    };
    let reasoning = json!({
        "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "final"
    });
    let call = json!({
        "type": "function_call", "id": "fc_1", "call_id": "call_1",
        "name": "lookup", "arguments": "{\"query\":\"name\"}"
    });
    for item in [&reasoning, &call] {
        let event =
            serde_json::from_value(json!({"type": "response.output_item.done", "item": item}))
                .expect("parse completed item");
        let Some(ResponseEvent::OutputItemDone(item)) =
            process_responses_event(event).expect("decode completed item")
        else {
            panic!("missing completed item");
        };
        api_request.input.push(item);
    }
    let output = json!({
        "type": "function_call_output", "call_id": "call_1",
        "output": [{"type": "input_text", "text": "result"}]
    });
    api_request
        .input
        .push(serde_json::from_value(output.clone()).expect("parse function call output"));
    let request = ResponsesWsRequest::ResponseCreate(ResponseCreateWsRequest {
        previous_response_id: Some("resp-1".to_string()),
        generate: Some(false),
        ..ResponseCreateWsRequest::from(&api_request)
    });

    let http_body = codex_client::EncodedJsonBody::encode(&api_request).expect("encode HTTP body");
    let mut expected_payload: Value =
        serde_json::from_slice(http_body.as_bytes()).expect("parse HTTP body");
    assert_eq!(
        expected_payload["input"],
        json!([
            {"type": "message", "id": "msg_1", "role": "user",
             "content": [{"type": "input_text", "text": "hello"}]},
            reasoning,
            call,
            output
        ])
    );
    expected_payload["type"] = json!("response.create");
    expected_payload["previous_response_id"] = json!("resp-1");
    expected_payload["generate"] = json!(false);
    let request_text = serialize_websocket_request(&request).expect("serialize websocket request");
    let wire_payload =
        serde_json::from_str::<Value>(&request_text).expect("parse websocket request");

    assert_eq!(wire_payload, expected_payload);
}

#[test]
fn websocket_config_enables_permessage_deflate() {
    let config = websocket_config();
    assert!(config.extensions.permessage_deflate.is_some());
}

#[test]
fn parse_wrapped_websocket_error_event_maps_to_transport_http() {
    let payload = json!({
        "type": "error",
        "status": 429,
        "error": {
            "type": "usage_limit_reached",
            "message": "The usage limit has been reached",
            "plan_type": "pro",
            "resets_at": 1738888888
        },
        "headers": {
            "x-codex-primary-used-percent": "100.0",
            "x-codex-primary-window-minutes": 15
        }
    })
    .to_string();

    let wrapped_error = parse_wrapped_websocket_error_event(&payload)
        .expect("expected websocket error payload to be parsed");
    let api_error = map_wrapped_websocket_error_event(wrapped_error, payload)
        .expect("expected websocket error payload to map to ApiError");

    let ApiError::Transport(TransportError::Http {
        status,
        headers,
        body,
        ..
    }) = api_error
    else {
        panic!("expected ApiError::Transport(Http)");
    };

    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let headers = headers.expect("expected headers");
    assert_eq!(
        headers
            .get("x-codex-primary-used-percent")
            .and_then(|value| value.to_str().ok()),
        Some("100.0")
    );
    assert_eq!(
        headers
            .get("x-codex-primary-window-minutes")
            .and_then(|value| value.to_str().ok()),
        Some("15")
    );
    let body = body.expect("expected body");
    assert!(body.contains("usage_limit_reached"));
    assert!(body.contains("The usage limit has been reached"));
}

#[test]
fn websocket_error_preserves_nested_retry_after_and_gateway_headers() {
    let payload = json!({
        "type": "error",
        "status": 429,
        "error": {
            "type": "rate_limit_error",
            "code": "rate_limit_exceeded",
            "message": "Request limit reached",
            "headers": {"Retry-After": "17", "x-request-id": "req_model"}
        },
        "headers": {"retry-after": "3", "x-gateway-id": "gateway"}
    })
    .to_string();
    let event = parse_wrapped_websocket_error_event(&payload).expect("websocket error");
    let error = map_wrapped_websocket_error_event(event, payload.clone()).expect("HTTP error");
    let ApiError::Transport(TransportError::Http {
        status,
        headers: Some(headers),
        body,
        ..
    }) = error
    else {
        panic!("expected HTTP error with headers");
    };
    let mut expected = HeaderMap::new();
    expected.insert("retry-after", HeaderValue::from_static("17"));
    expected.insert("x-request-id", HeaderValue::from_static("req_model"));
    expected.insert("x-gateway-id", HeaderValue::from_static("gateway"));
    assert_eq!(
        (status, headers, body),
        (StatusCode::TOO_MANY_REQUESTS, expected, Some(payload))
    );
}

#[test]
fn websocket_rate_limit_without_status_uses_nested_retry_after() {
    let event = serde_json::from_value(json!({
        "type": "error",
        "error": {
            "type": "rate_limit_error",
            "code": null,
            "message": "Try again in 1s.",
            "headers": {"Retry-After": "17"}
        }
    }))
    .expect("websocket error");
    let error = process_responses_event(event)
        .expect_err("rate limit")
        .into_api_error();
    let ApiError::RateLimitExceeded { message, delay } = error else {
        panic!("expected rate limit error");
    };
    assert_eq!(
        (message.as_str(), delay),
        ("Try again in 1s.", Some(Duration::from_secs(17)))
    );
}

#[test]
fn parse_wrapped_websocket_error_event_ignores_non_error_payloads() {
    let payload = json!({
        "type": "response.created",
        "response": {
            "id": "resp-1"
        }
    })
    .to_string();

    let wrapped_error = parse_wrapped_websocket_error_event(&payload);
    assert!(wrapped_error.is_none());
}

#[test]
fn parse_wrapped_websocket_error_event_with_status_maps_invalid_request() {
    let payload = json!({
        "type": "error",
        "status": 400,
        "error": {
            "type": "invalid_request_error",
            "message": "Model does not support image inputs"
        }
    })
    .to_string();

    let wrapped_error = parse_wrapped_websocket_error_event(&payload)
        .expect("expected websocket error payload to be parsed");
    let api_error = map_wrapped_websocket_error_event(wrapped_error, payload)
        .expect("expected websocket error payload to map to ApiError");
    let ApiError::Transport(TransportError::Http { status, body, .. }) = api_error else {
        panic!("expected ApiError::Transport(Http)");
    };
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let body = body.expect("expected body");
    assert!(body.contains("invalid_request_error"));
    assert!(body.contains("Model does not support image inputs"));
}

#[test]
fn parse_wrapped_websocket_error_event_with_connection_limit_maps_retryable() {
    let payload = json!({
        "type": "error",
        "status": 400,
        "error": {
            "type": "invalid_request_error",
            "code": "websocket_connection_limit_reached",
            "message": "Responses websocket connection limit reached (60 minutes). Create a new websocket connection to continue."
        }
    })
    .to_string();

    let wrapped_error = parse_wrapped_websocket_error_event(&payload)
        .expect("expected websocket error payload to be parsed");
    let api_error = map_wrapped_websocket_error_event(wrapped_error, payload)
        .expect("expected websocket error payload to map to ApiError");
    let ApiError::Retryable { message, delay } = api_error else {
        panic!("expected ApiError::Retryable");
    };
    assert_eq!(message, WEBSOCKET_CONNECTION_LIMIT_REACHED_MESSAGE);
    assert_eq!(delay, None);
}

#[test]
fn parse_wrapped_websocket_error_event_without_status_is_not_mapped() {
    let payload = json!({
        "type": "error",
        "error": {
            "type": "usage_limit_reached",
            "message": "The usage limit has been reached"
        },
        "headers": {
            "x-codex-primary-used-percent": "100.0",
            "x-codex-primary-window-minutes": 15
        }
    })
    .to_string();

    let wrapped_error = parse_wrapped_websocket_error_event(&payload)
        .expect("expected websocket error payload to be parsed");
    let api_error = map_wrapped_websocket_error_event(wrapped_error, payload);
    assert!(api_error.is_none());
}

#[test]
fn merge_request_headers_matches_http_precedence() {
    let mut provider_headers = HeaderMap::new();
    provider_headers.insert(
        "originator",
        HeaderValue::from_static("provider-originator"),
    );
    provider_headers.insert("x-priority", HeaderValue::from_static("provider"));

    let mut extra_headers = HeaderMap::new();
    extra_headers.insert("x-priority", HeaderValue::from_static("extra"));

    let mut default_headers = HeaderMap::new();
    default_headers.insert("originator", HeaderValue::from_static("default-originator"));
    default_headers.insert("x-priority", HeaderValue::from_static("default"));
    default_headers.insert("x-default-only", HeaderValue::from_static("default-only"));

    let merged = merge_request_headers(&provider_headers, extra_headers, default_headers);

    assert_eq!(
        merged.get("originator"),
        Some(&HeaderValue::from_static("provider-originator"))
    );
    assert_eq!(
        merged.get("x-priority"),
        Some(&HeaderValue::from_static("extra"))
    );
    assert_eq!(
        merged.get("x-default-only"),
        Some(&HeaderValue::from_static("default-only"))
    );
}

#[test]
fn websocket_safety_buffering_uses_event_before_header_fallback() {
    let metadata: ResponsesStreamEvent = serde_json::from_value(json!({
        "type": "codex.response.metadata",
        "headers": {
            "x-codex-safety-buffering-enabled": "true",
            "x-codex-safety-buffering-faster-model": "gpt-fast-header"
        }
    }))
    .expect("deserialize treatment metadata");
    let event: ResponsesStreamEvent = serde_json::from_value(json!({
        "type": "response.output_text.delta",
        "safety_buffering": {
            "use_cases": ["cyber"],
            "reasons": ["user_risk"],
            "retry_model": "gpt-fast-wire"
        }
    }))
    .expect("deserialize safety buffering event");
    let mut treatment = SafetyBufferingTreatment::default();

    assert!(safety_buffering_for_event(&metadata, &mut treatment).is_none());
    let buffering = safety_buffering_for_event(&event, &mut treatment)
        .expect("expected safety buffering payload");

    assert_eq!(
        buffering,
        crate::common::SafetyBuffering {
            use_cases: vec!["cyber".to_string()],
            reasons: vec!["user_risk".to_string()],
            show_buffering_ui: true,
            faster_model: Some("gpt-fast-wire".to_string()),
        }
    );
}

#[test]
fn websocket_safety_buffering_event_controls_visibility_when_header_disables_it() {
    let metadata: ResponsesStreamEvent = serde_json::from_value(json!({
        "type": "codex.response.metadata",
        "headers": {
            "x-codex-safety-buffering-enabled": "false",
            "x-codex-safety-buffering-faster-model": "gpt-fast-header"
        }
    }))
    .expect("deserialize treatment metadata");
    let event: ResponsesStreamEvent = serde_json::from_value(json!({
        "type": "response.output_text.delta",
        "safety_buffering": {
            "use_cases": ["cyber"],
            "reasons": ["user_risk"]
        }
    }))
    .expect("deserialize safety buffering event");
    let mut treatment = SafetyBufferingTreatment::default();

    assert!(safety_buffering_for_event(&metadata, &mut treatment).is_none());
    let buffering = safety_buffering_for_event(&event, &mut treatment)
        .expect("expected safety buffering payload");

    assert_eq!(
        buffering,
        crate::common::SafetyBuffering {
            use_cases: vec!["cyber".to_string()],
            reasons: vec!["user_risk".to_string()],
            show_buffering_ui: true,
            faster_model: Some("gpt-fast-header".to_string()),
        }
    );
}
