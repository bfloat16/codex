use super::*;
use codex_app_server_protocol::ClientInfo;
use codex_app_server_protocol::ConfigRequirementsReadResponse;
use codex_app_server_protocol::ExternalAgentConfigImportCompletedNotification;
use codex_app_server_protocol::SessionSource as ApiSessionSource;
use codex_app_server_protocol::ThreadQueueChangedNotification;
use codex_app_server_protocol::ThreadStartParams;
use codex_app_server_protocol::ThreadStartResponse;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnCompletedNotification;
use codex_app_server_protocol::TurnItemsView;
use codex_app_server_protocol::TurnStatus;
use codex_core::config::ConfigBuilder;
use pretty_assertions::assert_eq;
use std::path::Path;
use tempfile::TempDir;

async fn build_test_config(codex_home: &Path) -> Config {
    match ConfigBuilder::default()
        .codex_home(codex_home.to_path_buf())
        .build()
        .await
    {
        Ok(config) => config,
        Err(_) => Config::load_default_with_cli_overrides_for_codex_home(
            codex_home.to_path_buf(),
            Vec::new(),
        )
        .await
        .expect("default config should load"),
    }
}

async fn start_test_client_with_capacity(
    session_source: SessionSource,
    channel_capacity: usize,
) -> InProcessClientHandle {
    let codex_home = TempDir::new().expect("temp dir");
    let config = Arc::new(build_test_config(codex_home.path()).await);
    let state_db = codex_rollout::state_db::try_init(config.as_ref())
        .await
        .expect("state db should initialize for in-process test");
    let args = InProcessStartArgs {
        arg0_paths: Arg0DispatchPaths::default(),
        config,
        cli_overrides: Vec::new(),
        loader_overrides: LoaderOverrides::default(),
        strict_config: false,
        cloud_config_bundle: CloudConfigBundleLoader::default(),
        thread_config_loader: Arc::new(codex_config::NoopThreadConfigLoader),
        feedback: CodexFeedback::new(),
        log_db: None,
        state_db: Some(state_db),
        environment_manager: Arc::new(EnvironmentManager::default_for_tests()),
        config_warnings: Vec::new(),
        session_source,
        enable_codex_api_key_env: false,
        initialize: InitializeParams {
            client_info: ClientInfo {
                name: "codex-in-process-test".to_string(),
                title: None,
                version: "0.0.0".to_string(),
            },
            capabilities: None,
        },
        channel_capacity,
    };
    let mut client = start(args).await.expect("in-process runtime should start");
    client._test_codex_home = Some(codex_home);
    client
}

async fn start_test_client(session_source: SessionSource) -> InProcessClientHandle {
    start_test_client_with_capacity(session_source, DEFAULT_IN_PROCESS_CHANNEL_CAPACITY).await
}

#[tokio::test]
async fn in_process_start_initializes_and_handles_typed_v2_request() {
    let client = start_test_client(SessionSource::Cli).await;
    let response = client
        .request(ClientRequest::ConfigRequirementsRead {
            request_id: RequestId::Integer(1),
            params: None,
        })
        .await
        .expect("request transport should work")
        .expect("request should succeed");
    assert!(response.is_object());

    let _parsed: ConfigRequirementsReadResponse =
        serde_json::from_value(response).expect("response should match v2 schema");
    client
        .shutdown()
        .await
        .expect("in-process runtime should shutdown cleanly");
}

#[tokio::test]
async fn in_process_start_uses_requested_session_source_for_thread_start() {
    for (requested_source, expected_source) in [
        (SessionSource::Cli, ApiSessionSource::Cli),
        (SessionSource::Exec, ApiSessionSource::Exec),
    ] {
        let client = start_test_client(requested_source).await;
        let response = client
            .request(ClientRequest::ThreadStart {
                request_id: RequestId::Integer(2),
                params: ThreadStartParams {
                    ephemeral: Some(true),
                    ..ThreadStartParams::default()
                },
            })
            .await
            .expect("request transport should work")
            .expect("thread/start should succeed");
        let parsed: ThreadStartResponse =
            serde_json::from_value(response).expect("thread/start response should parse");
        assert_eq!(parsed.thread.source, expected_source);
        client
            .shutdown()
            .await
            .expect("in-process runtime should shutdown cleanly");
    }
}

#[tokio::test]
async fn in_process_start_clamps_zero_channel_capacity() {
    let client = start_test_client_with_capacity(SessionSource::Cli, /*channel_capacity*/ 0).await;
    let response = loop {
        match client
            .request(ClientRequest::ConfigRequirementsRead {
                request_id: RequestId::Integer(4),
                params: None,
            })
            .await
        {
            Ok(response) => break response.expect("request should succeed"),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                tokio::task::yield_now().await;
            }
            Err(err) => panic!("request transport should work: {err}"),
        }
    };
    let _parsed: ConfigRequirementsReadResponse =
        serde_json::from_value(response).expect("response should match v2 schema");
    client
        .shutdown()
        .await
        .expect("in-process runtime should shutdown cleanly");
}

#[tokio::test(start_paused = true)]
async fn in_process_outbound_router_shutdown_does_not_wait_for_retained_sender() {
    let (outgoing_tx, outgoing_rx) = mpsc::channel(/*buffer*/ 1);
    let retained_outgoing_tx = outgoing_tx.clone();
    drop(outgoing_tx);

    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let mut outbound_handle = tokio::spawn(run_outbound_router(
        outgoing_rx,
        HashMap::new(),
        shutdown_rx,
    ));

    assert!(!retained_outgoing_tx.is_closed());
    shutdown_tx
        .send(())
        .expect("outbound router should accept explicit shutdown");
    timeout(SHUTDOWN_TIMEOUT, &mut outbound_handle)
        .await
        .expect("outbound router should not wait for its retained sender")
        .expect("outbound router should complete successfully");
    assert!(retained_outgoing_tx.is_closed());
}

#[tokio::test(start_paused = true)]
async fn in_process_shutdown_waits_for_analytics_flush_budget() {
    let (client_tx, mut client_rx) = mpsc::channel(/*buffer*/ 1);
    let (_event_tx, event_rx) = mpsc::channel(/*buffer*/ 1);
    let completed = Arc::new(AtomicBool::new(false));
    let runtime_completed = Arc::clone(&completed);
    let runtime_handle = tokio::spawn(async move {
        let done_tx = match client_rx.recv().await {
            Some(InProcessClientMessage::Shutdown { done_tx }) => done_tx,
            _ => panic!("expected in-process shutdown request"),
        };
        tokio::time::sleep(SHUTDOWN_TIMEOUT + SHUTDOWN_TIMEOUT + Duration::from_secs(24)).await;
        runtime_completed.store(true, Ordering::Release);
        let _ = done_tx.send(());
    });
    let client = InProcessClientHandle {
        client: InProcessClientSender { client_tx },
        event_rx,
        runtime_handle,
        _test_codex_home: None,
    };

    client
        .shutdown()
        .await
        .expect("in-process runtime should shutdown cleanly");
    assert!(completed.load(Ordering::Acquire));
}

#[test]
fn guaranteed_delivery_helpers_cover_terminal_server_notifications() {
    assert!(server_notification_requires_delivery(
        &ServerNotification::TurnCompleted(TurnCompletedNotification {
            thread_id: "thread-1".to_string(),
            turn: Turn {
                id: "turn-1".to_string(),
                items: Vec::new(),
                items_view: TurnItemsView::NotLoaded,
                status: TurnStatus::Completed,
                error: None,
                started_at: None,
                completed_at: Some(0),
                duration_ms: None,
            },
        })
    ));
    assert!(server_notification_requires_delivery(
        &ServerNotification::ThreadQueueChanged(ThreadQueueChangedNotification {
            thread_id: "thread-1".to_string(),
        })
    ));
    assert!(server_notification_requires_delivery(
        &ServerNotification::ExternalAgentConfigImportCompleted(
            ExternalAgentConfigImportCompletedNotification {
                import_id: "import".to_string(),
                item_type_results: Vec::new(),
            },
        )
    ));
    assert!(server_notification_requires_delivery(
        &ServerNotification::ItemCompleted(ItemCompletedNotification {
            item: ThreadItem::AgentMessage {
                id: "item-1".to_string(),
                text: "Still working".to_string(),
                phase: None,
                memory_citation: None,
                delivery: Some(AgentMessageDelivery::Async),
                questions: None,
            },
            thread_id: "thread-1".to_string(),
            turn_id: "turn-1".to_string(),
            completed_at_ms: 0,
        })
    ));
}
