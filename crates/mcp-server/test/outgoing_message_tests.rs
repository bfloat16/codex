use anyhow::Result;
use codex_protocol::ThreadId;
use codex_protocol::models::PermissionProfile;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::SessionConfiguredEvent;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;
use serde_json::json;
use tempfile::NamedTempFile;

use super::*;

#[test]
fn outgoing_request_serializes_as_jsonrpc_request() {
    let msg: OutgoingJsonRpcMessage = OutgoingMessage::Request(OutgoingRequest {
        id: RequestId::Number(1),
        method: "elicitation/create".to_string(),
        params: Some(json!({ "k": "v" })),
    })
    .into();

    let value = serde_json::to_value(msg).expect("message should serialize");
    let obj = value.as_object().expect("json object");

    assert_eq!(obj.get("jsonrpc"), Some(&json!("2.0")));
    assert_eq!(obj.get("id"), Some(&json!(1)));
    assert_eq!(obj.get("method"), Some(&json!("elicitation/create")));
    assert_eq!(obj.get("params"), Some(&json!({ "k": "v" })));
    assert!(
        obj.get("request").is_none(),
        "rmcp request must flatten to JSON-RPC method/params"
    );
}

#[test]
fn outgoing_notification_serializes_as_jsonrpc_notification() {
    let msg: OutgoingJsonRpcMessage = OutgoingMessage::Notification(OutgoingNotification {
        method: "notifications/initialized".to_string(),
        params: None,
    })
    .into();

    let value = serde_json::to_value(msg).expect("message should serialize");
    let obj = value.as_object().expect("json object");

    assert_eq!(obj.get("jsonrpc"), Some(&json!("2.0")));
    assert_eq!(obj.get("method"), Some(&json!("notifications/initialized")));
    assert_eq!(obj.get("params"), Some(&serde_json::Value::Null));
    assert!(
        obj.get("notification").is_none(),
        "rmcp notification must flatten to JSON-RPC method/params"
    );
}

#[tokio::test]
async fn outgoing_tool_response_preserves_legacy_wire_format() {
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<OutgoingMessage>();
    let outgoing_message_sender = OutgoingMessageSender::new(outgoing_tx);

    outgoing_message_sender.send_response(
        RequestId::Number(1),
        rmcp::model::CallToolResult::success(Vec::new()),
    );

    let Some(OutgoingMessage::Response(response)) = outgoing_rx.recv().await else {
        panic!("expected a tool-call response");
    };
    assert_eq!(response.id, RequestId::Number(1));
    assert_eq!(response.result, json!({ "content": [], "isError": false }));
}

#[tokio::test]
async fn test_send_event_as_notification() -> Result<()> {
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<OutgoingMessage>();
    let outgoing_message_sender = OutgoingMessageSender::new(outgoing_tx);

    let thread_id = ThreadId::new();
    let rollout_file = NamedTempFile::new()?;
    let event = Event {
        id: "1".to_string(),
        msg: EventMsg::SessionConfigured(SessionConfiguredEvent {
            session_id: codex_protocol::SessionId::new(),
            thread_id,
            forked_from_id: None,
            parent_thread_id: None,
            thread_source: None,
            thread_name: None,
            model: "gpt-4o".to_string(),
            model_provider_id: "test-provider".to_string(),
            service_tier: None,
            approval_policy: AskForApproval::Never,
            approvals_reviewer: codex_protocol::config_types::ApprovalsReviewer::User,
            permission_profile: PermissionProfile::read_only(),
            active_permission_profile: None,
            cwd: test_path_buf("/home/user/project").abs(),
            reasoning_effort: Some(ReasoningEffort::default()),
            initial_messages: None,
            network_proxy: None,
            rollout_path: Some(rollout_file.path().to_path_buf()),
        }),
    };

    outgoing_message_sender.send_event_as_notification(&event, /*meta*/ None);

    let result = outgoing_rx.recv().await.unwrap();
    let OutgoingMessage::Notification(OutgoingNotification { method, params }) = result else {
        panic!("expected Notification for first message");
    };
    assert_eq!(method, "codex/event");

    let Ok(expected_params) = serde_json::to_value(&event) else {
        panic!("Event must serialize");
    };
    assert_eq!(params, Some(expected_params));
    Ok(())
}

#[tokio::test]
async fn test_send_event_as_notification_with_meta() -> Result<()> {
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<OutgoingMessage>();
    let outgoing_message_sender = OutgoingMessageSender::new(outgoing_tx);

    let thread_id = ThreadId::new();
    let rollout_file = NamedTempFile::new()?;
    let session_configured_event = SessionConfiguredEvent {
        session_id: codex_protocol::SessionId::new(),
        thread_id,
        forked_from_id: None,
        parent_thread_id: None,
        thread_source: None,
        thread_name: None,
        model: "gpt-4o".to_string(),
        model_provider_id: "test-provider".to_string(),
        service_tier: None,
        approval_policy: AskForApproval::Never,
        approvals_reviewer: codex_protocol::config_types::ApprovalsReviewer::User,
        permission_profile: PermissionProfile::read_only(),
        active_permission_profile: None,
        cwd: test_path_buf("/home/user/project").abs(),
        reasoning_effort: Some(ReasoningEffort::default()),
        initial_messages: None,
        network_proxy: None,
        rollout_path: Some(rollout_file.path().to_path_buf()),
    };
    let event = Event {
        id: "1".to_string(),
        msg: EventMsg::SessionConfigured(session_configured_event.clone()),
    };
    let meta = OutgoingNotificationMeta {
        request_id: Some(RequestId::String("123".into())),
        thread_id: None,
    };

    outgoing_message_sender.send_event_as_notification(&event, Some(meta));

    let result = outgoing_rx.recv().await.unwrap();
    let OutgoingMessage::Notification(OutgoingNotification { method, params }) = result else {
        panic!("expected Notification for first message");
    };
    assert_eq!(method, "codex/event");
    let expected_params = json!({
        "_meta": {
            "requestId": "123",
        },
        "id": "1",
        "msg": {
            "type": "session_configured",
            "session_id": session_configured_event.session_id,
            "thread_id": session_configured_event.thread_id,
            "model": "gpt-4o",
            "model_provider_id": "test-provider",
            "approval_policy": "never",
            "approvals_reviewer": "user",
            "permission_profile": session_configured_event.permission_profile,
            "cwd": test_path_buf("/home/user/project"),
            "reasoning_effort": session_configured_event.reasoning_effort,
            "rollout_path": rollout_file.path().to_path_buf(),
        }
    });
    assert_eq!(params.unwrap(), expected_params);
    Ok(())
}

#[tokio::test]
async fn test_send_event_as_notification_with_meta_and_thread_id() -> Result<()> {
    let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<OutgoingMessage>();
    let outgoing_message_sender = OutgoingMessageSender::new(outgoing_tx);

    let thread_id = ThreadId::new();
    let rollout_file = NamedTempFile::new()?;
    let session_configured_event = SessionConfiguredEvent {
        session_id: codex_protocol::SessionId::new(),
        thread_id,
        forked_from_id: None,
        parent_thread_id: None,
        thread_source: None,
        thread_name: None,
        model: "gpt-4o".to_string(),
        model_provider_id: "test-provider".to_string(),
        service_tier: None,
        approval_policy: AskForApproval::Never,
        approvals_reviewer: codex_protocol::config_types::ApprovalsReviewer::User,
        permission_profile: PermissionProfile::read_only(),
        active_permission_profile: None,
        cwd: test_path_buf("/home/user/project").abs(),
        reasoning_effort: Some(ReasoningEffort::default()),
        initial_messages: None,
        network_proxy: None,
        rollout_path: Some(rollout_file.path().to_path_buf()),
    };
    let event = Event {
        id: "1".to_string(),
        msg: EventMsg::SessionConfigured(session_configured_event.clone()),
    };
    let meta = OutgoingNotificationMeta {
        request_id: Some(RequestId::String("123".into())),
        thread_id: Some(thread_id),
    };

    outgoing_message_sender.send_event_as_notification(&event, Some(meta));

    let result = outgoing_rx.recv().await.unwrap();
    let OutgoingMessage::Notification(OutgoingNotification { method, params }) = result else {
        panic!("expected Notification for first message");
    };
    assert_eq!(method, "codex/event");
    let expected_params = json!({
        "_meta": {
            "requestId": "123",
            "threadId": thread_id.to_string(),
        },
        "id": "1",
        "msg": {
            "type": "session_configured",
            "session_id": session_configured_event.session_id,
            "thread_id": session_configured_event.thread_id,
            "model": "gpt-4o",
            "model_provider_id": "test-provider",
            "approval_policy": "never",
            "approvals_reviewer": "user",
            "permission_profile": session_configured_event.permission_profile,
            "cwd": test_path_buf("/home/user/project"),
            "reasoning_effort": session_configured_event.reasoning_effort,
            "rollout_path": rollout_file.path().to_path_buf(),
        }
    });
    assert_eq!(params.unwrap(), expected_params);
    Ok(())
}
