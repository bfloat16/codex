use super::*;

#[tokio::test]
async fn shutdown_tolerates_worker_exit_after_command_is_queued() {
    let (command_tx, mut command_rx) = mpsc::channel(1);
    let (_event_tx, event_rx) = mpsc::unbounded_channel::<AppServerEvent>();
    let worker_handle = tokio::spawn(async move {
        let _ = command_rx.recv().await;
    });
    let client = RemoteAppServerClient {
        command_tx,
        event_rx,
        pending_events: VecDeque::new(),
        metadata: RemoteServerMetadata::default(),
        worker_handle,
    };

    client
        .shutdown()
        .await
        .expect("shutdown should complete when worker exits first");
}
