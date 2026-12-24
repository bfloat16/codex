use super::*;
use crate::outgoing_message::OutgoingResponse;
use codex_app_server_protocol::ClientResponsePayload;
use codex_app_server_protocol::ConfigWarningNotification;
use codex_app_server_protocol::JSONRPCNotification;
use codex_app_server_protocol::JSONRPCRequest;
use codex_app_server_protocol::JSONRPCResponse;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ServerNotificationEnvelope;
use codex_app_server_protocol::ThreadArchiveResponse;
use pretty_assertions::assert_eq;
use serde_json::json;
use tokio::time::Duration;
use tokio::time::timeout;

#[test]
fn listen_off_parses_as_off_transport() {
    assert_eq!(
        AppServerTransport::from_listen_url("off"),
        Ok(AppServerTransport::Off)
    );
}

#[test]
fn serialize_outgoing_message_preserves_wire_shape() {
    let message = OutgoingMessage::AppServerNotification(ServerNotificationEnvelope {
        notification: ServerNotification::ConfigWarning(ConfigWarningNotification {
            summary: "summary".to_string(),
            details: None,
            path: None,
            range: None,
        }),
        emitted_at_ms: Some(1_234),
    });

    let json = serialize_outgoing_message(message).expect("message should serialize");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).expect("message should be valid JSON"),
        json!({
            "method": "configWarning",
            "params": {
                "summary": "summary",
                "details": null,
            },
            "emittedAtMs": 1_234,
        })
    );
}

#[test]
fn serialize_typed_response_preserves_wire_shape() {
    let message = OutgoingMessage::Response(OutgoingResponse {
        id: RequestId::Integer(7),
        result: Box::new(ClientResponsePayload::ThreadArchive(
            ThreadArchiveResponse {},
        )),
    });

    let json = serialize_outgoing_message(message).expect("message should serialize");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).expect("message should be valid JSON"),
        json!({ "id": 7, "result": {} })
    );
}

#[cfg(unix)]
#[test]
fn serialize_invalid_typed_response_returns_jsonrpc_error() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::path::PathBuf;

    let codex_home = AbsolutePathBuf::from_absolute_path(PathBuf::from(OsString::from_vec(vec![
        b'/', b'b', b'a', b'd', 0xff,
    ])))
    .expect("non-UTF-8 Unix paths are valid absolute paths");
    let message = OutgoingMessage::Response(OutgoingResponse {
        id: RequestId::Integer(7),
        result: Box::new(ClientResponsePayload::Initialize(
            codex_app_server_protocol::InitializeResponse {
                user_agent: "codex-test-agent".to_string(),
                codex_home,
                platform_family: "unix".to_string(),
                platform_os: "linux".to_string(),
            },
        )),
    });

    let json = serialize_outgoing_message(message)
        .expect("invalid response should serialize as a JSON-RPC error");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&json).expect("message should be valid JSON"),
        json!({
            "id": 7,
            "error": {
                "code": -32603,
                "message": "failed to serialize response: path contains invalid UTF-8 characters",
            }
        })
    );
}

#[tokio::test]
async fn enqueue_incoming_request_returns_overload_error_when_queue_is_full() {
    let connection_id = ConnectionId(42);
    let (transport_event_tx, mut transport_event_rx) = mpsc::channel(1);
    let (writer_tx, mut writer_rx) = mpsc::channel(1);

    let first_message = JSONRPCMessage::Notification(JSONRPCNotification {
        method: "initialized".to_string(),
        params: None,
    });
    transport_event_tx
        .send(TransportEvent::IncomingMessage {
            connection_id,
            message: first_message.clone(),
        })
        .await
        .expect("queue should accept first message");

    let request = JSONRPCMessage::Request(JSONRPCRequest {
        id: RequestId::Integer(7),
        method: "config/read".to_string(),
        params: Some(json!({ "includeLayers": false })),
        trace: None,
    });
    assert!(
        enqueue_incoming_message(&transport_event_tx, &writer_tx, connection_id, request).await
    );

    let queued_event = transport_event_rx
        .recv()
        .await
        .expect("first event should stay queued");
    match queued_event {
        TransportEvent::IncomingMessage {
            connection_id: queued_connection_id,
            message,
        } => {
            assert_eq!(queued_connection_id, connection_id);
            assert_eq!(message, first_message);
        }
        _ => panic!("expected queued incoming message"),
    }

    let overload = writer_rx
        .recv()
        .await
        .expect("request should receive overload error");
    let overload_json = serde_json::to_value(overload.message).expect("serialize overload error");
    assert_eq!(
        overload_json,
        json!({
            "id": 7,
            "error": {
                "code": OVERLOADED_ERROR_CODE,
                "message": "Server overloaded; retry later."
            }
        })
    );
}

#[tokio::test]
async fn enqueue_incoming_response_waits_instead_of_dropping_when_queue_is_full() {
    let connection_id = ConnectionId(42);
    let (transport_event_tx, mut transport_event_rx) = mpsc::channel(1);
    let (writer_tx, _writer_rx) = mpsc::channel(1);

    let first_message = JSONRPCMessage::Notification(JSONRPCNotification {
        method: "initialized".to_string(),
        params: None,
    });
    transport_event_tx
        .send(TransportEvent::IncomingMessage {
            connection_id,
            message: first_message.clone(),
        })
        .await
        .expect("queue should accept first message");

    let response = JSONRPCMessage::Response(JSONRPCResponse {
        id: RequestId::Integer(7),
        result: json!({"ok": true}),
    });
    let transport_event_tx_for_enqueue = transport_event_tx.clone();
    let writer_tx_for_enqueue = writer_tx.clone();
    let enqueue_handle = tokio::spawn(async move {
        enqueue_incoming_message(
            &transport_event_tx_for_enqueue,
            &writer_tx_for_enqueue,
            connection_id,
            response,
        )
        .await
    });

    let queued_event = transport_event_rx
        .recv()
        .await
        .expect("first event should be dequeued");
    match queued_event {
        TransportEvent::IncomingMessage {
            connection_id: queued_connection_id,
            message,
        } => {
            assert_eq!(queued_connection_id, connection_id);
            assert_eq!(message, first_message);
        }
        _ => panic!("expected queued incoming message"),
    }

    let enqueue_result = enqueue_handle.await.expect("enqueue task should not panic");
    assert!(enqueue_result);

    let forwarded_event = transport_event_rx
        .recv()
        .await
        .expect("response should be forwarded instead of dropped");
    match forwarded_event {
        TransportEvent::IncomingMessage {
            connection_id: queued_connection_id,
            message: JSONRPCMessage::Response(JSONRPCResponse { id, result }),
        } => {
            assert_eq!(queued_connection_id, connection_id);
            assert_eq!(id, RequestId::Integer(7));
            assert_eq!(result, json!({"ok": true}));
        }
        _ => panic!("expected forwarded response message"),
    }
}

#[tokio::test]
async fn enqueue_incoming_request_does_not_block_when_writer_queue_is_full() {
    let connection_id = ConnectionId(42);
    let (transport_event_tx, _transport_event_rx) = mpsc::channel(1);
    let (writer_tx, mut writer_rx) = mpsc::channel(1);

    transport_event_tx
        .send(TransportEvent::IncomingMessage {
            connection_id,
            message: JSONRPCMessage::Notification(JSONRPCNotification {
                method: "initialized".to_string(),
                params: None,
            }),
        })
        .await
        .expect("transport queue should accept first message");

    writer_tx
        .send(QueuedOutgoingMessage::new(
            OutgoingMessage::AppServerNotification(ServerNotificationEnvelope {
                notification: ServerNotification::ConfigWarning(ConfigWarningNotification {
                    summary: "queued".to_string(),
                    details: None,
                    path: None,
                    range: None,
                }),
                emitted_at_ms: Some(1_234),
            }),
        ))
        .await
        .expect("writer queue should accept first message");

    let request = JSONRPCMessage::Request(JSONRPCRequest {
        id: RequestId::Integer(7),
        method: "config/read".to_string(),
        params: Some(json!({ "includeLayers": false })),
        trace: None,
    });

    let enqueue_result = timeout(
        Duration::from_millis(100),
        enqueue_incoming_message(&transport_event_tx, &writer_tx, connection_id, request),
    )
    .await
    .expect("enqueue should not block while writer queue is full");
    assert!(enqueue_result);

    let queued_outgoing = writer_rx
        .recv()
        .await
        .expect("writer queue should still contain original message");
    let queued_json =
        serde_json::to_value(queued_outgoing.message).expect("serialize queued message");
    assert_eq!(
        queued_json,
        json!({
            "method": "configWarning",
            "params": {
                "summary": "queued",
                "details": null,
            },
            "emittedAtMs": 1_234,
        })
    );
}
