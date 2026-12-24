use codex_exec_server_protocol::JSONRPCMessage;
use codex_exec_server_protocol::JSONRPCNotification;
use codex_exec_server_protocol::JSONRPCResponse;
use codex_http_client::HttpClientFactory;
use codex_http_client::OutboundProxyPolicy;
use codex_utils_path_uri::PathUri;
use futures::SinkExt;
use futures::StreamExt;
use http::HeaderMap;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::trace::SdkTracerProvider;
use pretty_assertions::assert_eq;
use std::collections::HashMap;
#[cfg(unix)]
use std::path::Path;
#[cfg(unix)]
use std::process::Command;
use std::sync::Arc;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWrite;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::io::duplex;
use tokio::net::TcpListener;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::sync::watch;
use tokio::time::Duration;
#[cfg(unix)]
use tokio::time::sleep;
use tokio::time::timeout;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;
use tracing::Instrument;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::prelude::*;

use super::ExecServerClient;
use super::ExecServerClientConnectOptions;
use super::LazyRemoteExecServerClient;
use crate::EnvironmentObservedStatus;
use crate::ProcessId;
#[cfg(not(windows))]
use crate::client_api::DEFAULT_REMOTE_EXEC_SERVER_INITIALIZE_TIMEOUT;
use crate::client_api::ExecServerTransportParams;
use crate::client_api::RemoteExecServerConnectArgs;
use crate::client_api::StdioExecServerCommand;
use crate::client_api::StdioExecServerConnectArgs;
use crate::connection::JsonRpcConnection;
use crate::process::ExecProcessEvent;
use crate::protocol::EXEC_CLOSED_METHOD;
use crate::protocol::EXEC_EXITED_METHOD;
use crate::protocol::EXEC_METHOD;
use crate::protocol::EXEC_OUTPUT_DELTA_METHOD;
use crate::protocol::EXEC_READ_METHOD;
use crate::protocol::EXEC_WRITE_METHOD;
use crate::protocol::EnvironmentInfo;
use crate::protocol::ExecClosedNotification;
use crate::protocol::ExecExitedNotification;
use crate::protocol::ExecOutputDeltaNotification;
use crate::protocol::ExecOutputStream;
use crate::protocol::ExecParams;
use crate::protocol::ExecResponse;
use crate::protocol::INITIALIZE_METHOD;
use crate::protocol::INITIALIZED_METHOD;
use crate::protocol::InitializeResponse;
use crate::protocol::ProcessOutputChunk;
use crate::protocol::ProcessSandboxType;
use crate::protocol::ReadResponse;
use crate::protocol::WriteParams;
use crate::protocol::WriteResponse;
use crate::protocol::WriteStatus;

async fn read_jsonrpc_line<R>(lines: &mut tokio::io::Lines<BufReader<R>>) -> JSONRPCMessage
where
    R: tokio::io::AsyncRead + Unpin,
{
    let line = timeout(Duration::from_secs(1), lines.next_line())
        .await
        .expect("json-rpc read should not time out")
        .expect("json-rpc read should succeed")
        .expect("json-rpc connection should stay open");
    serde_json::from_str(&line).expect("json-rpc line should parse")
}

async fn write_jsonrpc_line<W>(writer: &mut W, message: JSONRPCMessage)
where
    W: AsyncWrite + Unpin,
{
    let encoded = serde_json::to_string(&message).expect("json-rpc message should serialize");
    writer
        .write_all(format!("{encoded}\n").as_bytes())
        .await
        .expect("json-rpc line should write");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn process_start_propagates_caller_trace_context_across_background_task() {
    let (client_stdin, server_reader) = duplex(1 << 20);
    let (mut server_writer, client_stdout) = duplex(1 << 20);
    let server = tokio::spawn(async move {
        let mut lines = BufReader::new(server_reader).lines();
        let initialize = read_jsonrpc_line(&mut lines).await;
        let initialize = match initialize {
            JSONRPCMessage::Request(request) if request.method == INITIALIZE_METHOD => request,
            other => panic!("expected initialize request, got {other:?}"),
        };
        write_jsonrpc_line(
            &mut server_writer,
            JSONRPCMessage::Response(JSONRPCResponse {
                id: initialize.id,
                result: serde_json::to_value(InitializeResponse {
                    session_id: "trace-test".to_string(),
                    environment_info: None,
                })
                .expect("initialize response should serialize"),
            }),
        )
        .await;

        match read_jsonrpc_line(&mut lines).await {
            JSONRPCMessage::Notification(notification)
                if notification.method == INITIALIZED_METHOD => {}
            other => panic!("expected initialized notification, got {other:?}"),
        }

        let request = match read_jsonrpc_line(&mut lines).await {
            JSONRPCMessage::Request(request) if request.method == EXEC_METHOD => request,
            other => panic!("expected process start request, got {other:?}"),
        };
        let trace = request.trace.clone();
        let params: ExecParams =
            serde_json::from_value(request.params.expect("process start params should exist"))
                .expect("process start params should deserialize");
        write_jsonrpc_line(
            &mut server_writer,
            JSONRPCMessage::Response(JSONRPCResponse {
                id: request.id,
                result: serde_json::to_value(ExecResponse {
                    process_id: params.process_id,
                    sandbox_type: Some(ProcessSandboxType::LinuxSeccomp),
                })
                .expect("process start response should serialize"),
            }),
        )
        .await;
        trace
    });

    let client = ExecServerClient::connect(
        JsonRpcConnection::from_stdio(client_stdout, client_stdin, "trace-test-client".to_string()),
        ExecServerClientConnectOptions::default(),
    )
    .await
    .expect("client should connect");

    let tracer_provider = SdkTracerProvider::builder().build();
    let tracer = tracer_provider.tracer("exec-server-test");
    let subscriber = tracing_subscriber::registry().with(
        tracing_opentelemetry::layer()
            .with_tracer(tracer)
            .with_filter(filter_fn(codex_otel::OtelProvider::trace_export_filter)),
    );
    let _subscriber_guard = tracing::subscriber::set_default(subscriber);
    tracing::callsite::rebuild_interest_cache();
    let parent_span = tracing::info_span!("process-start-parent");
    let expected_trace = codex_otel::span_w3c_trace_context(&parent_span)
        .expect("parent span should have trace context");
    let process_id = ProcessId::from("trace-process");

    let session = client
        .start_process(
            ExecParams {
                metadata: Default::default(),
                process_id: process_id.clone(),
                argv: vec!["true".to_string()],
                cwd: PathUri::from_host_native_path(std::env::current_dir().expect("cwd"))
                    .expect("cwd URI"),
                shell_snapshot: None,
                env_policy: None,
                env: HashMap::new(),
                tty: false,
                pipe_stdin: false,
                arg0: None,
                sandbox: None,
                enforce_managed_network: false,
                managed_network: None,
                network_proxy: None,
            },
            /*network_policy_decider*/ None,
        )
        .instrument(parent_span)
        .await
        .expect("process start should succeed");

    assert_eq!(session.process_id(), &process_id);
    assert_eq!(
        session.sandbox_type(),
        Some(ProcessSandboxType::LinuxSeccomp)
    );
    let trace = server.await.expect("server task").expect("trace context");
    let expected_traceparent = expected_trace
        .traceparent
        .as_deref()
        .expect("parent traceparent");
    let traceparent = trace.traceparent.as_deref().expect("request traceparent");
    let expected_parts = expected_traceparent.split('-').collect::<Vec<_>>();
    let parts = traceparent.split('-').collect::<Vec<_>>();
    assert_eq!(parts[1], expected_parts[1]);
    assert_ne!(parts[2], expected_parts[2]);
    assert_eq!(trace.tracestate, expected_trace.tracestate);
}

async fn accept_websocket(listener: &TcpListener) -> WebSocketStream<TcpStream> {
    let (stream, _) = listener.accept().await.expect("listener should accept");
    accept_async(stream)
        .await
        .expect("websocket handshake should succeed")
}

async fn read_jsonrpc_websocket(websocket: &mut WebSocketStream<TcpStream>) -> JSONRPCMessage {
    loop {
        match timeout(Duration::from_secs(1), websocket.next())
            .await
            .expect("json-rpc websocket read should not time out")
            .expect("websocket should stay open")
            .expect("websocket frame should read")
        {
            Message::Text(text) => {
                return serde_json::from_str(text.as_ref())
                    .expect("json-rpc text frame should parse");
            }
            Message::Binary(bytes) => {
                return serde_json::from_slice(bytes.as_ref())
                    .expect("json-rpc binary frame should parse");
            }
            Message::Ping(_) | Message::Pong(_) => {}
            other => panic!("expected json-rpc websocket frame, got {other:?}"),
        }
    }
}

async fn write_jsonrpc_websocket(
    websocket: &mut WebSocketStream<TcpStream>,
    message: JSONRPCMessage,
) {
    let encoded = serde_json::to_string(&message).expect("json-rpc should serialize");
    websocket
        .send(Message::Text(encoded.into()))
        .await
        .expect("json-rpc websocket frame should write");
}

async fn complete_websocket_initialize(
    websocket: &mut WebSocketStream<TcpStream>,
    session_id: &str,
    expected_resume_session_id: Option<&str>,
) {
    complete_websocket_initialize_with_environment_info(
        websocket,
        session_id,
        expected_resume_session_id,
        /*environment_info*/ None,
    )
    .await;
}

async fn complete_websocket_initialize_with_environment_info(
    websocket: &mut WebSocketStream<TcpStream>,
    session_id: &str,
    expected_resume_session_id: Option<&str>,
    environment_info: Option<EnvironmentInfo>,
) {
    let initialize = read_jsonrpc_websocket(websocket).await;
    let request = match initialize {
        JSONRPCMessage::Request(request) if request.method == INITIALIZE_METHOD => request,
        other => panic!("expected initialize request, got {other:?}"),
    };
    let params: crate::protocol::InitializeParams =
        serde_json::from_value(request.params.expect("initialize params should exist"))
            .expect("initialize params should deserialize");
    assert_eq!(
        params.resume_session_id.as_deref(),
        expected_resume_session_id
    );
    write_jsonrpc_websocket(
        websocket,
        JSONRPCMessage::Response(JSONRPCResponse {
            id: request.id,
            result: serde_json::to_value(InitializeResponse {
                session_id: session_id.to_string(),
                environment_info,
            })
            .expect("initialize response should serialize"),
        }),
    )
    .await;

    let initialized = read_jsonrpc_websocket(websocket).await;
    match initialized {
        JSONRPCMessage::Notification(notification) if notification.method == INITIALIZED_METHOD => {
        }
        other => panic!("expected initialized notification, got {other:?}"),
    }
}

#[cfg(not(windows))]
#[tokio::test]
async fn connect_stdio_command_initializes_json_rpc_client() {
    let client = ExecServerClient::connect_stdio_command(StdioExecServerConnectArgs {
        command: StdioExecServerCommand {
            program: "sh".to_string(),
            args: vec![
                "-c".to_string(),
                "read _line; printf '%s\\n' '{\"id\":1,\"result\":{\"sessionId\":\"stdio-test\"}}'; read _line; sleep 60".to_string(),
            ],
            env: HashMap::new(),
            cwd: None,
        },
        client_name: "stdio-test-client".to_string(),
        initialize_timeout: Duration::from_secs(1),
        resume_session_id: None,
    })
    .await
    .expect("stdio client should connect");

    assert_eq!(client.session_id().as_deref(), Some("stdio-test"));
}

#[cfg(not(windows))]
#[tokio::test]
async fn connect_for_transport_initializes_stdio_command() {
    let client = ExecServerClient::connect_for_transport(
        ExecServerTransportParams::StdioCommand {
            command: StdioExecServerCommand {
                program: "sh".to_string(),
                args: vec![
                    "-c".to_string(),
                    "read _line; printf '%s\\n' '{\"id\":1,\"result\":{\"sessionId\":\"stdio-test\"}}'; read _line; sleep 60".to_string(),
                ],
                env: HashMap::new(),
                cwd: None,
            },
            initialize_timeout: DEFAULT_REMOTE_EXEC_SERVER_INITIALIZE_TIMEOUT,
        },
        codex_http_client::HttpClientFactory::new(
            codex_http_client::OutboundProxyPolicy::ReqwestDefault,
        ),
    )
    .await
    .expect("stdio transport should connect");

    assert_eq!(client.session_id().as_deref(), Some("stdio-test"));
}

#[cfg(windows)]
#[tokio::test]
async fn connect_stdio_command_initializes_json_rpc_client_on_windows() {
    let client = ExecServerClient::connect_stdio_command(StdioExecServerConnectArgs {
        command: StdioExecServerCommand {
            program: "powershell".to_string(),
            args: vec![
                "-NoProfile".to_string(),
                "-Command".to_string(),
                "$null = [Console]::In.ReadLine(); [Console]::Out.WriteLine('{\"id\":1,\"result\":{\"sessionId\":\"stdio-test\"}}'); $null = [Console]::In.ReadLine(); Start-Sleep -Seconds 60".to_string(),
            ],
            env: HashMap::new(),
            cwd: None,
        },
        client_name: "stdio-test-client".to_string(),
        initialize_timeout: Duration::from_secs(1),
        resume_session_id: None,
    })
    .await
    .expect("stdio client should connect");

    assert_eq!(client.session_id().as_deref(), Some("stdio-test"));
}

#[cfg(unix)]
#[tokio::test]
async fn dropping_stdio_client_terminates_spawned_process() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let pid_file = tempdir.path().join("server.pid");
    let child_pid_file = tempdir.path().join("server-child.pid");
    let stdio_script = format!(
        "read _line; \
         echo \"$$\" > {}; \
         sleep 60 >/dev/null 2>&1 & echo \"$!\" > {}; \
         printf '%s\\n' '{{\"id\":1,\"result\":{{\"sessionId\":\"stdio-test\"}}}}'; \
         read _line; \
         wait",
        shell_quote(pid_file.as_path()),
        shell_quote(child_pid_file.as_path()),
    );

    let client = ExecServerClient::connect_stdio_command(StdioExecServerConnectArgs {
        command: StdioExecServerCommand {
            program: "sh".to_string(),
            args: vec!["-c".to_string(), stdio_script],
            env: HashMap::new(),
            cwd: None,
        },
        client_name: "stdio-test-client".to_string(),
        initialize_timeout: Duration::from_secs(1),
        resume_session_id: None,
    })
    .await
    .expect("stdio client should connect");
    let server_pid = read_pid_file(pid_file.as_path()).await;
    let child_pid = read_pid_file(child_pid_file.as_path()).await;
    assert!(
        process_exists(server_pid),
        "spawned stdio process should be running before client drop"
    );
    assert!(
        process_exists(child_pid),
        "spawned stdio child process should be running before client drop"
    );

    drop(client);

    wait_for_process_exit(server_pid).await;
    wait_for_process_exit(child_pid).await;
}

#[cfg(unix)]
#[tokio::test]
async fn malformed_stdio_message_terminates_spawned_process() {
    let tempdir = tempfile::tempdir().expect("tempdir should be created");
    let pid_file = tempdir.path().join("server.pid");
    let stdio_script = format!(
        "read _line; \
         echo \"$$\" > {}; \
         printf '%s\\n' 'not-json'; \
         sleep 60",
        shell_quote(pid_file.as_path()),
    );

    let result = ExecServerClient::connect_stdio_command(StdioExecServerConnectArgs {
        command: StdioExecServerCommand {
            program: "sh".to_string(),
            args: vec!["-c".to_string(), stdio_script],
            env: HashMap::new(),
            cwd: None,
        },
        client_name: "stdio-test-client".to_string(),
        initialize_timeout: Duration::from_secs(1),
        resume_session_id: None,
    })
    .await;
    assert!(result.is_err(), "malformed stdio server should not connect");

    let server_pid = read_pid_file(pid_file.as_path()).await;
    wait_for_process_exit(server_pid).await;
}

#[cfg(unix)]
async fn read_pid_file(path: &Path) -> u32 {
    for _ in 0..20 {
        if let Ok(contents) = std::fs::read_to_string(path) {
            return contents
                .trim()
                .parse()
                .expect("pid file should contain a pid");
        }
        sleep(Duration::from_millis(50)).await;
    }
    panic!("pid file {} should be written", path.display());
}

#[cfg(unix)]
async fn wait_for_process_exit(pid: u32) {
    for _ in 0..20 {
        if !process_exists(pid) {
            return;
        }
        sleep(Duration::from_millis(100)).await;
    }
    panic!("process {pid} should exit");
}

#[cfg(unix)]
fn process_exists(pid: u32) -> bool {
    Command::new("kill")
        .arg("-0")
        .arg(pid.to_string())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(unix)]
fn shell_quote(path: &Path) -> String {
    let value = path.to_string_lossy();
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[tokio::test]
async fn process_events_are_delivered_in_seq_order_when_notifications_are_reordered() {
    let (client_stdin, server_reader) = duplex(1 << 20);
    let (mut server_writer, client_stdout) = duplex(1 << 20);
    let (notifications_tx, mut notifications_rx) = mpsc::channel(16);
    let server = tokio::spawn(async move {
        let mut lines = BufReader::new(server_reader).lines();
        let initialize = read_jsonrpc_line(&mut lines).await;
        let request = match initialize {
            JSONRPCMessage::Request(request) if request.method == INITIALIZE_METHOD => request,
            other => panic!("expected initialize request, got {other:?}"),
        };
        write_jsonrpc_line(
            &mut server_writer,
            JSONRPCMessage::Response(JSONRPCResponse {
                id: request.id,
                result: serde_json::to_value(InitializeResponse {
                    session_id: "session-1".to_string(),
                    environment_info: None,
                })
                .expect("initialize response should serialize"),
            }),
        )
        .await;

        let initialized = read_jsonrpc_line(&mut lines).await;
        match initialized {
            JSONRPCMessage::Notification(notification)
                if notification.method == INITIALIZED_METHOD => {}
            other => panic!("expected initialized notification, got {other:?}"),
        }

        while let Some(message) = notifications_rx.recv().await {
            write_jsonrpc_line(&mut server_writer, message).await;
        }
    });

    let client = ExecServerClient::connect(
        JsonRpcConnection::from_stdio(
            client_stdout,
            client_stdin,
            "test-exec-server-client".to_string(),
        ),
        ExecServerClientConnectOptions::default(),
    )
    .await
    .expect("client should connect");

    let process_id = ProcessId::from("reordered");
    let session = client
        .register_session(&process_id)
        .await
        .expect("session should register");
    let mut events = session.subscribe_events();

    for message in [
        JSONRPCMessage::Notification(JSONRPCNotification {
            method: EXEC_CLOSED_METHOD.to_string(),
            params: Some(
                serde_json::to_value(ExecClosedNotification {
                    process_id: process_id.clone(),
                    seq: 4,
                })
                .expect("closed notification should serialize"),
            ),
        }),
        JSONRPCMessage::Notification(JSONRPCNotification {
            method: EXEC_OUTPUT_DELTA_METHOD.to_string(),
            params: Some(
                serde_json::to_value(ExecOutputDeltaNotification {
                    process_id: process_id.clone(),
                    seq: 1,
                    stream: ExecOutputStream::Stdout,
                    chunk: b"one".to_vec().into(),
                })
                .expect("output notification should serialize"),
            ),
        }),
        JSONRPCMessage::Notification(JSONRPCNotification {
            method: EXEC_EXITED_METHOD.to_string(),
            params: Some(
                serde_json::to_value(ExecExitedNotification {
                    process_id: process_id.clone(),
                    seq: 3,
                    exit_code: 0,
                    sandbox_denied: Some(true),
                })
                .expect("exit notification should serialize"),
            ),
        }),
        JSONRPCMessage::Notification(JSONRPCNotification {
            method: EXEC_OUTPUT_DELTA_METHOD.to_string(),
            params: Some(
                serde_json::to_value(ExecOutputDeltaNotification {
                    process_id: process_id.clone(),
                    seq: 2,
                    stream: ExecOutputStream::Stderr,
                    chunk: b"two".to_vec().into(),
                })
                .expect("output notification should serialize"),
            ),
        }),
    ] {
        notifications_tx
            .send(message)
            .await
            .expect("notification should queue");
    }

    let mut delivered = Vec::new();
    for _ in 0..4 {
        delivered.push(
            timeout(Duration::from_secs(1), events.recv())
                .await
                .expect("process event should not time out")
                .expect("process event stream should stay open"),
        );
    }

    assert_eq!(
        delivered,
        vec![
            ExecProcessEvent::Output(ProcessOutputChunk {
                seq: 1,
                stream: ExecOutputStream::Stdout,
                chunk: b"one".to_vec().into(),
            }),
            ExecProcessEvent::Output(ProcessOutputChunk {
                seq: 2,
                stream: ExecOutputStream::Stderr,
                chunk: b"two".to_vec().into(),
            }),
            ExecProcessEvent::Exited {
                seq: 3,
                exit_code: 0,
                sandbox_denied: Some(true),
            },
            ExecProcessEvent::Closed { seq: 4 },
        ]
    );

    drop(notifications_tx);
    drop(client);
    server.await.expect("server task should finish");
}

#[tokio::test]
async fn transport_disconnect_fails_sessions_and_rejects_new_sessions() {
    let (client_stdin, server_reader) = duplex(1 << 20);
    let (mut server_writer, client_stdout) = duplex(1 << 20);
    let (disconnect_tx, disconnect_rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut lines = BufReader::new(server_reader).lines();
        let initialize = read_jsonrpc_line(&mut lines).await;
        let request = match initialize {
            JSONRPCMessage::Request(request) if request.method == INITIALIZE_METHOD => request,
            other => panic!("expected initialize request, got {other:?}"),
        };
        write_jsonrpc_line(
            &mut server_writer,
            JSONRPCMessage::Response(JSONRPCResponse {
                id: request.id,
                result: serde_json::to_value(InitializeResponse {
                    session_id: "session-1".to_string(),
                    environment_info: None,
                })
                .expect("initialize response should serialize"),
            }),
        )
        .await;

        let initialized = read_jsonrpc_line(&mut lines).await;
        match initialized {
            JSONRPCMessage::Notification(notification)
                if notification.method == INITIALIZED_METHOD => {}
            other => panic!("expected initialized notification, got {other:?}"),
        }

        let _ = disconnect_rx.await;
        drop(server_writer);
    });

    let client = ExecServerClient::connect(
        JsonRpcConnection::from_stdio(
            client_stdout,
            client_stdin,
            "test-exec-server-client".to_string(),
        ),
        ExecServerClientConnectOptions::default(),
    )
    .await
    .expect("client should connect");

    let process_id = ProcessId::from("disconnect");
    let session = client
        .register_session(&process_id)
        .await
        .expect("session should register");
    let mut events = session.subscribe_events();

    disconnect_tx.send(()).expect("disconnect should signal");

    let event = timeout(Duration::from_secs(1), events.recv())
        .await
        .expect("session failure should not time out")
        .expect("session event stream should stay open");
    let ExecProcessEvent::Failed(message) = event else {
        panic!("expected session failure after disconnect, got {event:?}");
    };
    assert_eq!(message, "exec-server transport disconnected");

    let response = session
        .read(
            /*after_seq*/ None, /*max_bytes*/ None, /*wait_ms*/ None,
        )
        .await
        .expect("disconnected session read should synthesize a response");
    assert_eq!(
        response.failure.as_deref(),
        Some("exec-server transport disconnected")
    );
    assert!(response.closed);

    let new_session = client.register_session(&ProcessId::from("new")).await;
    assert!(matches!(
        new_session,
        Err(super::ExecServerError::Disconnected(_))
    ));

    drop(client);
    server.await.expect("server task should finish");
}

#[test_case::test_case(Some(EnvironmentInfo::local()); "from_initialize")]
#[test_case::test_case(Some(EnvironmentInfo {
    executor_version: "1.2.3-alpha.4".to_string(),
    provider_id: Some("sha256:fb4f62da3e84f6864dcec8ede7bc66f1c96ecaeaf55f8a786b85df994057c8ac".to_string()),
    ..EnvironmentInfo::local()
}); "with_executor_metadata")]
#[test_case::test_case(None; "legacy_server")]
#[tokio::test]
async fn environment_info_is_cached(
    initial_environment_info: Option<EnvironmentInfo>,
) -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let websocket_url = format!("ws://{}", listener.local_addr()?);
    let expected_info = initial_environment_info
        .clone()
        .unwrap_or_else(EnvironmentInfo::local);
    let server_info = expected_info.clone();
    let server = tokio::spawn(async move {
        let mut websocket = accept_websocket(&listener).await;
        complete_websocket_initialize_with_environment_info(
            &mut websocket,
            "session-1",
            /*expected_resume_session_id*/ None,
            initial_environment_info.clone(),
        )
        .await;
        if initial_environment_info.is_none() {
            let JSONRPCMessage::Request(request) = read_jsonrpc_websocket(&mut websocket).await
            else {
                panic!("expected environment info request");
            };
            assert_eq!(request.method, "environment/info");
            write_jsonrpc_websocket(
                &mut websocket,
                JSONRPCMessage::Response(JSONRPCResponse {
                    id: request.id,
                    result: serde_json::to_value(server_info)
                        .expect("environment info should serialize"),
                }),
            )
            .await;
        }
    });
    let client = ExecServerClient::connect_websocket(RemoteExecServerConnectArgs {
        websocket_url,
        client_name: "metadata-test".to_string(),
        connect_timeout: Duration::from_secs(1),
        initialize_timeout: Duration::from_secs(1),
        resume_session_id: None,
        http_client_factory: HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    })
    .await?;

    assert_eq!(client.environment_info().await?, expected_info);
    server.await?;
    // The server is gone, so a cloned client must use the shared cache.
    assert_eq!(client.clone().environment_info().await?, expected_info);
    Ok(())
}

#[tokio::test]
async fn remote_websocket_client_resumes_session() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener should bind");
    let websocket_url = format!(
        "ws://{}",
        listener.local_addr().expect("listener should have address")
    );
    let (resumed_tx, resumed_rx) = oneshot::channel();
    let (finish_tx, finish_rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut first = accept_websocket(&listener).await;
        complete_websocket_initialize(
            &mut first,
            "session-1",
            /*expected_resume_session_id*/ None,
        )
        .await;
        first.close(None).await.expect("websocket should close");

        let mut resumed = accept_websocket(&listener).await;
        complete_websocket_initialize(
            &mut resumed,
            "session-1",
            /*expected_resume_session_id*/ Some("session-1"),
        )
        .await;
        resumed_tx.send(()).expect("resume should signal");
        finish_rx.await.expect("test should finish");
    });

    let client = LazyRemoteExecServerClient::new(
        ExecServerTransportParams::WebSocketUrl {
            websocket_url,
            connect_timeout: Duration::from_secs(1),
            initialize_timeout: Duration::from_secs(1),
            http_headers: HeaderMap::new(),
        },
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    );
    let stable_client = client.get().await.expect("client should connect");
    timeout(Duration::from_secs(1), resumed_rx)
        .await
        .expect("session resume should not time out")
        .expect("session resume should signal");
    let reused_client = client.get().await.expect("client should stay connected");
    assert_eq!(stable_client.session_id().as_deref(), Some("session-1"));
    assert!(Arc::ptr_eq(&stable_client.inner, &reused_client.inner));
    finish_tx.send(()).expect("test should finish");
    server.await.expect("server task should finish");
}

#[tokio::test]
async fn session_write_retries_same_write_id_after_recovery() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener should bind");
    let websocket_url = format!(
        "ws://{}",
        listener.local_addr().expect("listener should have address")
    );
    let (finish_tx, finish_rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut first = accept_websocket(&listener).await;
        complete_websocket_initialize(
            &mut first,
            "session-1",
            /*expected_resume_session_id*/ None,
        )
        .await;

        let first_write = read_jsonrpc_websocket(&mut first).await;
        let first_write = match first_write {
            JSONRPCMessage::Request(request) if request.method == EXEC_WRITE_METHOD => request,
            other => panic!("expected first process/write request, got {other:?}"),
        };
        let first_write_params: WriteParams =
            serde_json::from_value(first_write.params.expect("write params should exist"))
                .expect("write params should deserialize");
        assert_eq!(first_write_params.process_id.as_str(), "proc-write");
        assert_eq!(first_write_params.chunk.into_inner(), b"hello\n".to_vec());
        let write_id = first_write_params.write_id;
        assert!(!write_id.is_empty());
        drop(first);

        let mut resumed = accept_websocket(&listener).await;
        complete_websocket_initialize(
            &mut resumed,
            "session-1",
            /*expected_resume_session_id*/ Some("session-1"),
        )
        .await;

        let recovery_read = read_jsonrpc_websocket(&mut resumed).await;
        let recovery_read = match recovery_read {
            JSONRPCMessage::Request(request) if request.method == EXEC_READ_METHOD => request,
            other => panic!("expected recovery process/read request, got {other:?}"),
        };
        write_jsonrpc_websocket(
            &mut resumed,
            JSONRPCMessage::Response(JSONRPCResponse {
                id: recovery_read.id,
                result: serde_json::to_value(ReadResponse {
                    chunks: Vec::new(),
                    next_seq: 1,
                    exited: false,
                    exit_code: None,
                    closed: false,
                    failure: None,
                    sandbox_denied: false,
                })
                .expect("read response should serialize"),
            }),
        )
        .await;

        let retried_write = read_jsonrpc_websocket(&mut resumed).await;
        let retried_write = match retried_write {
            JSONRPCMessage::Request(request) if request.method == EXEC_WRITE_METHOD => request,
            other => panic!("expected retried process/write request, got {other:?}"),
        };
        let retried_write_params: WriteParams =
            serde_json::from_value(retried_write.params.expect("write params should exist"))
                .expect("write params should deserialize");
        assert_eq!(retried_write_params.process_id.as_str(), "proc-write");
        assert_eq!(retried_write_params.chunk.into_inner(), b"hello\n".to_vec());
        assert_eq!(retried_write_params.write_id, write_id);
        write_jsonrpc_websocket(
            &mut resumed,
            JSONRPCMessage::Response(JSONRPCResponse {
                id: retried_write.id,
                result: serde_json::to_value(WriteResponse {
                    status: WriteStatus::Accepted,
                })
                .expect("write response should serialize"),
            }),
        )
        .await;

        finish_rx.await.expect("test should finish");
    });

    let client = LazyRemoteExecServerClient::new(
        ExecServerTransportParams::WebSocketUrl {
            websocket_url,
            connect_timeout: Duration::from_secs(1),
            initialize_timeout: Duration::from_secs(1),
            http_headers: HeaderMap::new(),
        },
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    );
    let stable_client = client.get().await.expect("client should connect");
    let session = stable_client
        .register_session(&ProcessId::from("proc-write"))
        .await
        .expect("session should register");

    let response = timeout(Duration::from_secs(2), session.write(b"hello\n".to_vec()))
        .await
        .expect("write should not time out")
        .expect("write should recover");
    assert_eq!(
        response,
        WriteResponse {
            status: WriteStatus::Accepted
        }
    );

    finish_tx.send(()).expect("test should finish");
    server.await.expect("server task should finish");
}

#[tokio::test]
async fn explicit_resume_drains_notifications_before_initialize_response() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener should bind");
    let websocket_url = format!(
        "ws://{}",
        listener.local_addr().expect("listener should have address")
    );
    let (initialized_tx, initialized_rx) = oneshot::channel();
    let (finish_tx, finish_rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        let mut websocket = accept_websocket(&listener).await;
        let initialize = read_jsonrpc_websocket(&mut websocket).await;
        let request = match initialize {
            JSONRPCMessage::Request(request) if request.method == INITIALIZE_METHOD => request,
            other => panic!("expected initialize request, got {other:?}"),
        };
        let params: crate::protocol::InitializeParams =
            serde_json::from_value(request.params.expect("initialize params should exist"))
                .expect("initialize params should deserialize");
        assert_eq!(params.resume_session_id.as_deref(), Some("session-1"));

        for seq in 1..=256 {
            write_jsonrpc_websocket(
                &mut websocket,
                JSONRPCMessage::Notification(JSONRPCNotification {
                    method: EXEC_OUTPUT_DELTA_METHOD.to_string(),
                    params: Some(
                        serde_json::to_value(ExecOutputDeltaNotification {
                            process_id: ProcessId::from("busy-process"),
                            seq,
                            stream: ExecOutputStream::Stdout,
                            chunk: b"output".to_vec().into(),
                        })
                        .expect("output notification should serialize"),
                    ),
                }),
            )
            .await;
        }
        write_jsonrpc_websocket(
            &mut websocket,
            JSONRPCMessage::Response(JSONRPCResponse {
                id: request.id,
                result: serde_json::to_value(InitializeResponse {
                    session_id: "session-1".to_string(),
                    environment_info: None,
                })
                .expect("initialize response should serialize"),
            }),
        )
        .await;

        let initialized = read_jsonrpc_websocket(&mut websocket).await;
        match initialized {
            JSONRPCMessage::Notification(notification)
                if notification.method == INITIALIZED_METHOD => {}
            other => panic!("expected initialized notification, got {other:?}"),
        }
        initialized_tx
            .send(())
            .expect("initialized notification should signal");
        finish_rx.await.expect("test should finish");
    });

    let client = timeout(
        Duration::from_secs(1),
        ExecServerClient::connect_websocket(RemoteExecServerConnectArgs {
            websocket_url,
            client_name: "test-client".to_string(),
            connect_timeout: Duration::from_secs(1),
            initialize_timeout: Duration::from_secs(1),
            resume_session_id: Some("session-1".to_string()),
            http_client_factory: codex_http_client::HttpClientFactory::new(
                codex_http_client::OutboundProxyPolicy::ReqwestDefault,
            ),
        }),
    )
    .await
    .expect("explicit resume should not time out")
    .expect("explicit resume should connect");
    assert_eq!(client.session_id().as_deref(), Some("session-1"));

    timeout(Duration::from_secs(1), initialized_rx)
        .await
        .expect("initialized notification should not time out")
        .expect("initialized notification should signal");
    finish_tx.send(()).expect("test should finish");
    server.await.expect("server task should finish");
}

#[tokio::test]
async fn initial_connection_is_shared_by_all_waiters() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener should bind");
    let websocket_url = format!(
        "ws://{}",
        listener.local_addr().expect("listener should have address")
    );
    let server = tokio::spawn(async move {
        let mut connection = accept_websocket(&listener).await;
        complete_websocket_initialize(
            &mut connection,
            "startup-session",
            /*expected_resume_session_id*/ None,
        )
        .await;
        timeout(Duration::from_secs(1), connection.next())
            .await
            .expect("client should close after the test");
    });
    let client = LazyRemoteExecServerClient::new(
        ExecServerTransportParams::WebSocketUrl {
            websocket_url,
            connect_timeout: Duration::from_secs(1),
            initialize_timeout: Duration::from_secs(1),
            http_headers: HeaderMap::new(),
        },
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    );

    assert!(!client.startup_finished());
    let _startup_task = client.start_connecting();
    let (ready, first, second) =
        tokio::join!(client.wait_until_ready(), client.get(), client.get());
    ready.expect("background startup should finish");
    let first = first.expect("first waiter should receive the client");
    let second = second.expect("second waiter should receive the same client");

    assert!(client.startup_finished());
    assert_eq!(first.session_id().as_deref(), Some("startup-session"));
    assert!(Arc::ptr_eq(&first.inner, &second.inner));

    drop(first);
    drop(second);
    drop(client);
    server.await.expect("server task should finish");
}

#[tokio::test]
async fn terminal_stdio_startup_failure_is_remembered() {
    let client = LazyRemoteExecServerClient::new(
        ExecServerTransportParams::StdioCommand {
            command: StdioExecServerCommand {
                program: "codex-missing-exec-server-for-test".to_string(),
                args: Vec::new(),
                env: HashMap::new(),
                cwd: None,
            },
            initialize_timeout: Duration::from_secs(1),
        },
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    );

    assert!(client.start_connecting().is_none());
    assert!(!client.startup_finished());
    let first = match client.get().await {
        Ok(_) => panic!("missing executable should fail"),
        Err(error) => error,
    };
    assert!(client.startup_finished());
    let second = match client.get().await {
        Ok(_) => panic!("burned environment should stay failed"),
        Err(error) => error,
    };
    assert!(matches!(
        client.status().await,
        EnvironmentObservedStatus::Disconnected { .. }
    ));

    let (
        super::ExecServerError::ConnectionAttempt(first),
        super::ExecServerError::ConnectionAttempt(second),
    ) = (first, second)
    else {
        panic!("expected saved connection failures");
    };
    assert!(Arc::ptr_eq(&first, &second));
}

#[tokio::test]
async fn retryable_startup_failure_does_not_burn_environment() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener should bind");
    let websocket_url = format!(
        "ws://{}",
        listener.local_addr().expect("listener should have address")
    );
    let (replacement_initialized_tx, replacement_initialized_rx) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut failed_startup, _) = listener.accept().await.expect("startup should arrive");
        failed_startup
            .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n")
            .await
            .expect("failed handshake response should write");

        let mut replacement = accept_websocket(&listener).await;
        complete_websocket_initialize(
            &mut replacement,
            "replacement-session",
            /*expected_resume_session_id*/ None,
        )
        .await;
        replacement_initialized_tx
            .send(())
            .expect("replacement initialization should be observed");
        timeout(Duration::from_secs(1), replacement.next())
            .await
            .expect("client should close after the test");
    });
    let client = LazyRemoteExecServerClient::new(
        ExecServerTransportParams::WebSocketUrl {
            websocket_url,
            connect_timeout: Duration::from_secs(1),
            initialize_timeout: Duration::from_secs(1),
            http_headers: HeaderMap::new(),
        },
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    );

    let failed_startup = match client.get().await {
        Ok(_) => panic!("initial connection should fail"),
        Err(error) => error,
    };
    assert!(matches!(
        failed_startup,
        super::ExecServerError::ConnectionAttempt(_)
    ));
    assert!(client.startup_finished());
    assert!(matches!(
        client.status().await,
        EnvironmentObservedStatus::Disconnected { .. }
    ));

    let (ready, first, second) =
        tokio::join!(client.wait_until_ready(), client.get(), client.get());
    ready.expect("later readiness check should retry startup");
    let first = first.expect("first waiter should receive the replacement client");
    let second = second.expect("second waiter should receive the same replacement client");
    assert_eq!(first.session_id().as_deref(), Some("replacement-session"));
    assert!(Arc::ptr_eq(&first.inner, &second.inner));
    replacement_initialized_rx
        .await
        .expect("server should observe replacement initialization");

    drop(first);
    drop(second);
    drop(client);
    server.await.expect("server task should finish");
}

#[tokio::test]
async fn failed_reconnect_does_not_burn_environment() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("listener should bind");
    let websocket_url = format!(
        "ws://{}",
        listener.local_addr().expect("listener should have address")
    );
    let (replacement_initialized_tx, replacement_initialized_rx) = oneshot::channel();
    let (allow_replacement_tx, allow_replacement_rx) = watch::channel(false);
    let server = tokio::spawn(async move {
        let mut first = accept_websocket(&listener).await;
        complete_websocket_initialize(
            &mut first,
            "startup-session",
            /*expected_resume_session_id*/ None,
        )
        .await;
        first
            .close(None)
            .await
            .expect("startup websocket should close");

        let successful_reconnect = loop {
            let (stream, _) = listener.accept().await.expect("reconnect should arrive");
            if *allow_replacement_rx.borrow() {
                break stream;
            }
            let mut failed_reconnect = stream;
            failed_reconnect
                .write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n")
                .await
                .expect("failed handshake response should write");
        };
        let mut successful_reconnect = accept_async(successful_reconnect)
            .await
            .expect("replacement websocket handshake should succeed");
        complete_websocket_initialize(
            &mut successful_reconnect,
            "replacement-session",
            /*expected_resume_session_id*/ None,
        )
        .await;
        replacement_initialized_tx
            .send(())
            .expect("replacement initialization should be observed");
        timeout(Duration::from_secs(1), successful_reconnect.next())
            .await
            .expect("client should close after the test");
    });
    let client = LazyRemoteExecServerClient::new(
        ExecServerTransportParams::WebSocketUrl {
            websocket_url,
            connect_timeout: Duration::from_secs(1),
            initialize_timeout: Duration::from_secs(1),
            http_headers: HeaderMap::new(),
        },
        HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault),
    );

    let initial = client.get().await.expect("startup should connect");
    timeout(Duration::from_secs(1), async {
        while !initial.is_disconnected() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("client should observe disconnect");
    let failed_reconnect = match client.get().await {
        Ok(_) => panic!("first lazy reconnect should fail"),
        Err(error) => error,
    };
    assert!(matches!(
        failed_reconnect,
        super::ExecServerError::ConnectionAttempt(_)
    ));
    allow_replacement_tx
        .send(true)
        .expect("server should allow a fresh client");
    let replacement = client.get().await.expect("later reconnect should succeed");

    assert_eq!(
        replacement.session_id().as_deref(),
        Some("replacement-session")
    );
    replacement_initialized_rx
        .await
        .expect("server should observe replacement initialization");

    drop(initial);
    drop(replacement);
    drop(client);
    server.await.expect("server task should finish");
}

#[tokio::test]
async fn wake_notifications_do_not_block_other_sessions() {
    let (client_stdin, server_reader) = duplex(1 << 20);
    let (mut server_writer, client_stdout) = duplex(1 << 20);
    let (notifications_tx, mut notifications_rx) = mpsc::channel(16);
    let server = tokio::spawn(async move {
        let mut lines = BufReader::new(server_reader).lines();
        let initialize = read_jsonrpc_line(&mut lines).await;
        let request = match initialize {
            JSONRPCMessage::Request(request) if request.method == INITIALIZE_METHOD => request,
            other => panic!("expected initialize request, got {other:?}"),
        };
        write_jsonrpc_line(
            &mut server_writer,
            JSONRPCMessage::Response(JSONRPCResponse {
                id: request.id,
                result: serde_json::to_value(InitializeResponse {
                    session_id: "session-1".to_string(),
                    environment_info: None,
                })
                .expect("initialize response should serialize"),
            }),
        )
        .await;

        let initialized = read_jsonrpc_line(&mut lines).await;
        match initialized {
            JSONRPCMessage::Notification(notification)
                if notification.method == INITIALIZED_METHOD => {}
            other => panic!("expected initialized notification, got {other:?}"),
        }

        while let Some(message) = notifications_rx.recv().await {
            write_jsonrpc_line(&mut server_writer, message).await;
        }
    });

    let client = ExecServerClient::connect(
        JsonRpcConnection::from_stdio(
            client_stdout,
            client_stdin,
            "test-exec-server-client".to_string(),
        ),
        ExecServerClientConnectOptions::default(),
    )
    .await
    .expect("client should connect");

    let noisy_process_id = ProcessId::from("noisy");
    let quiet_process_id = ProcessId::from("quiet");
    let _noisy_session = client
        .register_session(&noisy_process_id)
        .await
        .expect("noisy session should register");
    let quiet_session = client
        .register_session(&quiet_process_id)
        .await
        .expect("quiet session should register");
    let mut quiet_wake_rx = quiet_session.subscribe_wake();

    for seq in 0..=4096 {
        notifications_tx
            .send(JSONRPCMessage::Notification(JSONRPCNotification {
                method: EXEC_OUTPUT_DELTA_METHOD.to_string(),
                params: Some(
                    serde_json::to_value(ExecOutputDeltaNotification {
                        process_id: noisy_process_id.clone(),
                        seq,
                        stream: ExecOutputStream::Stdout,
                        chunk: b"x".to_vec().into(),
                    })
                    .expect("output notification should serialize"),
                ),
            }))
            .await
            .expect("output notification should queue");
    }

    notifications_tx
        .send(JSONRPCMessage::Notification(JSONRPCNotification {
            method: EXEC_EXITED_METHOD.to_string(),
            params: Some(
                serde_json::to_value(ExecExitedNotification {
                    process_id: quiet_process_id,
                    seq: 1,
                    exit_code: 17,
                    sandbox_denied: Some(false),
                })
                .expect("exit notification should serialize"),
            ),
        }))
        .await
        .expect("exit notification should queue");

    timeout(Duration::from_secs(1), quiet_wake_rx.changed())
        .await
        .expect("quiet session should receive wake before timeout")
        .expect("quiet wake channel should stay open");
    assert_eq!(*quiet_wake_rx.borrow(), 1);

    drop(notifications_tx);
    drop(client);
    server.await.expect("server task should finish");
}

#[path = "client/tests/network_policy_tests.rs"]
mod network_policy_tests;
