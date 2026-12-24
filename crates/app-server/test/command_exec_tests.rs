use std::collections::HashMap;

use crate::error_code::INVALID_REQUEST_ERROR_CODE;
use codex_protocol::config_types::WindowsSandboxLevel;
use codex_protocol::models::PermissionProfile;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
#[cfg(not(target_os = "windows"))]
use tokio::time::Duration;
#[cfg(not(target_os = "windows"))]
use tokio::time::timeout;
#[cfg(not(target_os = "windows"))]
use tokio_util::sync::CancellationToken;

use super::*;
#[cfg(not(target_os = "windows"))]
use crate::outgoing_message::OutgoingEnvelope;
#[cfg(not(target_os = "windows"))]
use crate::outgoing_message::OutgoingMessage;

fn windows_sandbox_exec_request() -> ExecRequest {
    let cwd = AbsolutePathBuf::current_dir().expect("current dir");
    ExecRequest::new(
        vec!["cmd".to_string()],
        cwd.clone(),
        HashMap::new(),
        /*network*/ None,
        /*network_environment_id*/ None,
        ExecExpiration::DefaultTimeout,
        codex_core::exec::ExecCapturePolicy::ShellTool,
        SandboxType::WindowsRestrictedToken,
        vec![cwd],
        WindowsSandboxLevel::Disabled,
        /*windows_sandbox_private_desktop*/ false,
        PermissionProfile::read_only(),
        /*arg0*/ None,
    )
}

#[tokio::test]
async fn windows_sandbox_streaming_exec_is_rejected() {
    let (tx, _rx) = mpsc::channel(1);
    let manager = CommandExecManager::default();
    let err = manager
        .start(StartCommandExecParams {
            outgoing: Arc::new(OutgoingMessageSender::new(
                tx,
                codex_analytics::AnalyticsEventsClient::disabled(),
            )),
            request_id: ConnectionRequestId {
                connection_id: ConnectionId(1),
                request_id: codex_app_server_protocol::RequestId::Integer(42),
            },
            process_id: Some("proc-42".to_string()),
            exec_request: windows_sandbox_exec_request(),
            started_network_proxy: None,
            tty: false,
            stream_stdin: false,
            stream_stdout_stderr: true,
            output_bytes_cap: None,
            size: None,
        })
        .await
        .expect_err("streaming windows sandbox exec should be rejected");

    assert_eq!(err.code, INVALID_REQUEST_ERROR_CODE);
    assert_eq!(
        err.message,
        "streaming command/exec is not supported with windows sandbox"
    );
}

#[cfg(not(target_os = "windows"))]
#[tokio::test]
async fn windows_sandbox_non_streaming_exec_uses_execution_path() {
    let (tx, mut rx) = mpsc::channel(1);
    let manager = CommandExecManager::default();
    let request_id = ConnectionRequestId {
        connection_id: ConnectionId(7),
        request_id: codex_app_server_protocol::RequestId::Integer(99),
    };

    manager
        .start(StartCommandExecParams {
            outgoing: Arc::new(OutgoingMessageSender::new(
                tx,
                codex_analytics::AnalyticsEventsClient::disabled(),
            )),
            request_id: request_id.clone(),
            process_id: Some("proc-99".to_string()),
            exec_request: windows_sandbox_exec_request(),
            started_network_proxy: None,
            tty: false,
            stream_stdin: false,
            stream_stdout_stderr: false,
            output_bytes_cap: Some(DEFAULT_OUTPUT_BYTES_CAP),
            size: None,
        })
        .await
        .expect("non-streaming windows sandbox exec should start");

    let envelope = timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("timed out waiting for outgoing message")
        .expect("channel closed before outgoing message");
    let OutgoingEnvelope::ToConnection {
        connection_id,
        message,
        ..
    } = envelope
    else {
        panic!("expected connection-scoped outgoing message");
    };
    assert_eq!(connection_id, request_id.connection_id);
    let OutgoingMessage::Error(error) = message else {
        panic!("expected execution failure to be reported as an error");
    };
    assert_eq!(error.id, request_id.request_id);
    assert!(error.error.message.starts_with("exec failed:"));
}

#[cfg(not(target_os = "windows"))]
#[tokio::test]
async fn cancellation_expiration_keeps_process_alive_until_terminated() {
    let (tx, mut rx) = mpsc::channel(4);
    let manager = CommandExecManager::default();
    let request_id = ConnectionRequestId {
        connection_id: ConnectionId(8),
        request_id: codex_app_server_protocol::RequestId::Integer(100),
    };
    let cwd = AbsolutePathBuf::current_dir().expect("current dir");

    manager
        .start(StartCommandExecParams {
            outgoing: Arc::new(OutgoingMessageSender::new(
                tx,
                codex_analytics::AnalyticsEventsClient::disabled(),
            )),
            request_id: request_id.clone(),
            process_id: Some("proc-100".to_string()),
            exec_request: ExecRequest::new(
                vec!["sh".to_string(), "-lc".to_string(), "sleep 30".to_string()],
                cwd.clone(),
                HashMap::new(),
                /*network*/ None,
                /*network_environment_id*/ None,
                ExecExpiration::Cancellation(CancellationToken::new()),
                codex_core::exec::ExecCapturePolicy::ShellTool,
                SandboxType::None,
                vec![cwd.clone()],
                WindowsSandboxLevel::Disabled,
                /*windows_sandbox_private_desktop*/ false,
                PermissionProfile::read_only(),
                /*arg0*/ None,
            ),
            started_network_proxy: None,
            tty: false,
            stream_stdin: false,
            stream_stdout_stderr: false,
            output_bytes_cap: Some(DEFAULT_OUTPUT_BYTES_CAP),
            size: None,
        })
        .await
        .expect("cancellation-based exec should start");

    assert!(
        timeout(Duration::from_millis(250), rx.recv())
            .await
            .is_err(),
        "command/exec should remain active until explicit termination",
    );

    manager
        .terminate(
            request_id.clone(),
            CommandExecTerminateParams {
                process_id: "proc-100".to_string(),
            },
        )
        .await
        .expect("terminate should succeed");

    let envelope = timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("timed out waiting for outgoing message")
        .expect("channel closed before outgoing message");
    let OutgoingEnvelope::ToConnection {
        connection_id,
        message,
        ..
    } = envelope
    else {
        panic!("expected connection-scoped outgoing message");
    };
    assert_eq!(connection_id, request_id.connection_id);
    let OutgoingMessage::Response(response) = message else {
        panic!("expected execution response after termination");
    };
    assert_eq!(response.id, request_id.request_id);
    let codex_app_server_protocol::ClientResponsePayload::OneOffCommandExec(response) =
        *response.result
    else {
        panic!("expected command/exec response");
    };
    assert_ne!(response.exit_code, 0);
    assert_eq!(response.stdout, "");
    // The deferred response now drains any already-emitted stderr before
    // replying, so shell startup noise is allowed here.
}

#[cfg(not(target_os = "windows"))]
#[tokio::test]
async fn timeout_or_cancellation_reports_cancellation_without_timeout_exit_code() {
    let (tx, mut rx) = mpsc::channel(4);
    let manager = CommandExecManager::default();
    let request_id = ConnectionRequestId {
        connection_id: ConnectionId(9),
        request_id: codex_app_server_protocol::RequestId::Integer(101),
    };
    let cancellation = CancellationToken::new();
    let cancel = cancellation.clone();
    let cwd = AbsolutePathBuf::current_dir().expect("current dir");

    manager
        .start(StartCommandExecParams {
            outgoing: Arc::new(OutgoingMessageSender::new(
                tx,
                codex_analytics::AnalyticsEventsClient::disabled(),
            )),
            request_id: request_id.clone(),
            process_id: Some("proc-101".to_string()),
            exec_request: ExecRequest::new(
                vec!["sh".to_string(), "-lc".to_string(), "sleep 30".to_string()],
                cwd.clone(),
                HashMap::new(),
                /*network*/ None,
                /*network_environment_id*/ None,
                ExecExpiration::TimeoutOrCancellation {
                    timeout: Duration::from_secs(30),
                    cancellation,
                },
                codex_core::exec::ExecCapturePolicy::ShellTool,
                SandboxType::None,
                vec![cwd],
                WindowsSandboxLevel::Disabled,
                /*windows_sandbox_private_desktop*/ false,
                PermissionProfile::read_only(),
                /*arg0*/ None,
            ),
            started_network_proxy: None,
            tty: false,
            stream_stdin: false,
            stream_stdout_stderr: false,
            output_bytes_cap: Some(DEFAULT_OUTPUT_BYTES_CAP),
            size: None,
        })
        .await
        .expect("timeout-or-cancellation exec should start");

    cancel.cancel();

    let envelope = timeout(Duration::from_secs(1), rx.recv())
        .await
        .expect("timed out waiting for outgoing message")
        .expect("channel closed before outgoing message");
    let OutgoingEnvelope::ToConnection {
        connection_id,
        message,
        ..
    } = envelope
    else {
        panic!("expected connection-scoped outgoing message");
    };
    assert_eq!(connection_id, request_id.connection_id);
    let OutgoingMessage::Response(response) = message else {
        panic!("expected execution response after cancellation");
    };
    assert_eq!(response.id, request_id.request_id);
    let codex_app_server_protocol::ClientResponsePayload::OneOffCommandExec(response) =
        *response.result
    else {
        panic!("expected command/exec response");
    };
    assert_ne!(response.exit_code, EXEC_TIMEOUT_EXIT_CODE);
}

#[tokio::test]
async fn windows_sandbox_process_ids_reject_write_requests() {
    let manager = CommandExecManager::default();
    let request_id = ConnectionRequestId {
        connection_id: ConnectionId(11),
        request_id: codex_app_server_protocol::RequestId::Integer(1),
    };
    let process_id = ConnectionProcessId {
        connection_id: request_id.connection_id,
        process_id: InternalProcessId::Client("proc-11".to_string()),
    };
    manager
        .sessions
        .lock()
        .await
        .insert(process_id, CommandExecSession::UnsupportedWindowsSandbox);

    let err = manager
        .write(
            request_id,
            CommandExecWriteParams {
                process_id: "proc-11".to_string(),
                delta_base64: Some(STANDARD.encode("hello")),
                close_stdin: false,
            },
        )
        .await
        .expect_err("windows sandbox process ids should reject command/exec/write");

    assert_eq!(err.code, INVALID_REQUEST_ERROR_CODE);
    assert_eq!(
        err.message,
        "command/exec/write, command/exec/terminate, and command/exec/resize are not supported for windows sandbox processes"
    );
}

#[tokio::test]
async fn windows_sandbox_process_ids_reject_terminate_requests() {
    let manager = CommandExecManager::default();
    let request_id = ConnectionRequestId {
        connection_id: ConnectionId(12),
        request_id: codex_app_server_protocol::RequestId::Integer(2),
    };
    let process_id = ConnectionProcessId {
        connection_id: request_id.connection_id,
        process_id: InternalProcessId::Client("proc-12".to_string()),
    };
    manager
        .sessions
        .lock()
        .await
        .insert(process_id, CommandExecSession::UnsupportedWindowsSandbox);

    let err = manager
        .terminate(
            request_id,
            CommandExecTerminateParams {
                process_id: "proc-12".to_string(),
            },
        )
        .await
        .expect_err("windows sandbox process ids should reject command/exec/terminate");

    assert_eq!(err.code, INVALID_REQUEST_ERROR_CODE);
    assert_eq!(
        err.message,
        "command/exec/write, command/exec/terminate, and command/exec/resize are not supported for windows sandbox processes"
    );
}

#[tokio::test]
async fn dropped_control_request_is_reported_as_not_running() {
    let manager = CommandExecManager::default();
    let request_id = ConnectionRequestId {
        connection_id: ConnectionId(13),
        request_id: codex_app_server_protocol::RequestId::Integer(3),
    };
    let process_id = InternalProcessId::Client("proc-13".to_string());
    let (control_tx, mut control_rx) = mpsc::channel(1);
    manager.sessions.lock().await.insert(
        ConnectionProcessId {
            connection_id: request_id.connection_id,
            process_id: process_id.clone(),
        },
        CommandExecSession::Active { control_tx },
    );

    tokio::spawn(async move {
        let _request = control_rx
            .recv()
            .await
            .expect("expected queued control request");
    });

    let err = manager
        .terminate(
            request_id,
            CommandExecTerminateParams {
                process_id: "proc-13".to_string(),
            },
        )
        .await
        .expect_err("dropped control request should be treated as not running");

    assert_eq!(err.code, INVALID_REQUEST_ERROR_CODE);
    assert_eq!(err.message, "command/exec \"proc-13\" is no longer running");
}
