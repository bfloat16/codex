use super::*;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ConfigBatchWriteParams;
use codex_app_server_protocol::HooksListParams;
use codex_app_server_protocol::RequestId;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::time::Duration;
use tokio::time::timeout;

const FIRST_REQUEST_VALUE: i32 = 1;
const SECOND_REQUEST_VALUE: i32 = 2;
const THIRD_REQUEST_VALUE: i32 = 3;

fn gate() -> Arc<ConnectionRpcGate> {
    Arc::new(ConnectionRpcGate::new())
}

fn queue_drain_timeout() -> Duration {
    Duration::from_secs(/*secs*/ 1)
}

fn shutdown_wait_timeout() -> Duration {
    Duration::from_millis(/*millis*/ 50)
}

#[tokio::test]
async fn same_key_requests_run_fifo() {
    let queues = RequestSerializationQueues::default();
    let key = RequestSerializationQueueKey::Global("test");
    let gate = gate();
    let (tx, mut rx) = mpsc::unbounded_channel();

    for value in [
        FIRST_REQUEST_VALUE,
        SECOND_REQUEST_VALUE,
        THIRD_REQUEST_VALUE,
    ] {
        let tx = tx.clone();
        queues
            .enqueue(
                key.clone(),
                RequestSerializationAccess::Exclusive,
                QueuedInitializedRequest::new(Arc::clone(&gate), async move {
                    tx.send(value).expect("receiver should be open");
                }),
            )
            .await;
    }
    drop(tx);

    let mut values = Vec::new();
    while let Some(value) = timeout(queue_drain_timeout(), rx.recv())
        .await
        .expect("timed out waiting for queued request")
    {
        values.push(value);
    }

    assert_eq!(
        values,
        vec![
            FIRST_REQUEST_VALUE,
            SECOND_REQUEST_VALUE,
            THIRD_REQUEST_VALUE
        ]
    );
}

#[tokio::test]
async fn different_keys_run_concurrently() {
    let queues = RequestSerializationQueues::default();
    let (blocked_tx, blocked_rx) = oneshot::channel::<()>();
    let (ran_tx, ran_rx) = oneshot::channel::<()>();

    queues
        .enqueue(
            RequestSerializationQueueKey::Global("blocked"),
            RequestSerializationAccess::Exclusive,
            QueuedInitializedRequest::new(gate(), async move {
                let _ = blocked_rx.await;
            }),
        )
        .await;
    queues
        .enqueue(
            RequestSerializationQueueKey::Global("other"),
            RequestSerializationAccess::Exclusive,
            QueuedInitializedRequest::new(gate(), async move {
                ran_tx.send(()).expect("receiver should be open");
            }),
        )
        .await;

    timeout(queue_drain_timeout(), ran_rx)
        .await
        .expect("other key should not be blocked")
        .expect("sender should be open");
    blocked_tx
        .send(())
        .expect("blocked request should be waiting");
}

#[tokio::test]
async fn closed_gate_request_is_skipped_and_following_requests_continue() {
    let queues = RequestSerializationQueues::default();
    let key = RequestSerializationQueueKey::Global("test");
    let live_gate = gate();
    let closed_gate = gate();
    closed_gate.close().await;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (blocked_tx, blocked_rx) = oneshot::channel::<()>();

    {
        let tx = tx.clone();
        queues
            .enqueue(
                key.clone(),
                RequestSerializationAccess::Exclusive,
                QueuedInitializedRequest::new(Arc::clone(&live_gate), async move {
                    tx.send(FIRST_REQUEST_VALUE)
                        .expect("receiver should be open");
                    let _ = blocked_rx.await;
                }),
            )
            .await;
    }
    {
        let tx = tx.clone();
        queues
            .enqueue(
                key.clone(),
                RequestSerializationAccess::Exclusive,
                QueuedInitializedRequest::new(closed_gate, async move {
                    tx.send(SECOND_REQUEST_VALUE)
                        .expect("receiver should be open");
                }),
            )
            .await;
    }
    {
        let tx = tx.clone();
        queues
            .enqueue(
                key,
                RequestSerializationAccess::Exclusive,
                QueuedInitializedRequest::new(live_gate, async move {
                    tx.send(THIRD_REQUEST_VALUE)
                        .expect("receiver should be open");
                }),
            )
            .await;
    }
    drop(tx);

    assert_eq!(
        timeout(queue_drain_timeout(), rx.recv())
            .await
            .expect("timed out waiting for first request"),
        Some(FIRST_REQUEST_VALUE)
    );
    blocked_tx
        .send(())
        .expect("blocked request should be waiting");

    let mut values = Vec::new();
    while let Some(value) = timeout(queue_drain_timeout(), rx.recv())
        .await
        .expect("timed out waiting for queue to drain")
    {
        values.push(value);
    }

    assert_eq!(values, vec![THIRD_REQUEST_VALUE]);
}

#[tokio::test]
async fn shutdown_of_live_gate_skips_already_queued_requests() {
    let queues = RequestSerializationQueues::default();
    let key = RequestSerializationQueueKey::Global("test");
    let live_gate = gate();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (blocked_tx, blocked_rx) = oneshot::channel::<()>();

    {
        let tx = tx.clone();
        queues
            .enqueue(
                key.clone(),
                RequestSerializationAccess::Exclusive,
                QueuedInitializedRequest::new(Arc::clone(&live_gate), async move {
                    tx.send(FIRST_REQUEST_VALUE)
                        .expect("receiver should be open");
                    let _ = blocked_rx.await;
                }),
            )
            .await;
    }
    {
        let tx = tx.clone();
        queues
            .enqueue(
                key,
                RequestSerializationAccess::Exclusive,
                QueuedInitializedRequest::new(live_gate.clone(), async move {
                    tx.send(SECOND_REQUEST_VALUE)
                        .expect("receiver should be open");
                }),
            )
            .await;
    }
    drop(tx);

    assert_eq!(
        timeout(queue_drain_timeout(), rx.recv())
            .await
            .expect("timed out waiting for first request"),
        Some(FIRST_REQUEST_VALUE)
    );

    let gate_for_shutdown = Arc::clone(&live_gate);
    let shutdown_task = tokio::spawn(async move {
        gate_for_shutdown.shutdown().await;
    });

    timeout(shutdown_wait_timeout(), shutdown_task)
        .await
        .expect_err("shutdown should wait for the running request");

    blocked_tx
        .send(())
        .expect("blocked request should still be waiting");

    assert_eq!(
        timeout(queue_drain_timeout(), rx.recv())
            .await
            .expect("timed out waiting for queue to drain"),
        None
    );
}

#[tokio::test]
async fn same_key_shared_reads_run_concurrently() {
    let queues = RequestSerializationQueues::default();
    let key = RequestSerializationQueueKey::Global("test");
    let (blocker_started_tx, blocker_started_rx) = oneshot::channel::<()>();
    let (blocker_release_tx, blocker_release_rx) = oneshot::channel::<()>();
    let (started_tx, mut started_rx) = mpsc::unbounded_channel();
    let (release_tx, _) = broadcast::channel::<()>(/*capacity*/ 1);

    queues
        .enqueue(
            key.clone(),
            RequestSerializationAccess::Exclusive,
            QueuedInitializedRequest::new(gate(), async move {
                blocker_started_tx
                    .send(())
                    .expect("receiver should be open");
                let _ = blocker_release_rx.await;
            }),
        )
        .await;
    timeout(queue_drain_timeout(), blocker_started_rx)
        .await
        .expect("blocker should start")
        .expect("sender should be open");

    for value in [FIRST_REQUEST_VALUE, SECOND_REQUEST_VALUE] {
        let started_tx = started_tx.clone();
        let mut release_rx = release_tx.subscribe();
        queues
            .enqueue(
                key.clone(),
                RequestSerializationAccess::SharedRead,
                QueuedInitializedRequest::new(gate(), async move {
                    started_tx.send(value).expect("receiver should be open");
                    let _ = release_rx.recv().await;
                }),
            )
            .await;
    }
    drop(started_tx);
    blocker_release_tx
        .send(())
        .expect("blocker should still be waiting");

    let mut started = Vec::new();
    for _ in 0..2 {
        started.push(
            timeout(queue_drain_timeout(), started_rx.recv())
                .await
                .expect("timed out waiting for shared read")
                .expect("sender should be open"),
        );
    }
    assert_eq!(started, vec![FIRST_REQUEST_VALUE, SECOND_REQUEST_VALUE]);

    release_tx
        .send(())
        .expect("shared reads should still be waiting");
}

#[tokio::test]
async fn later_shared_read_joins_running_shared_read() {
    let queues = RequestSerializationQueues::default();
    let key = RequestSerializationQueueKey::Global("test");
    let (first_started_tx, first_started_rx) = oneshot::channel::<()>();
    let (first_release_tx, first_release_rx) = oneshot::channel::<()>();
    let (later_started_tx, later_started_rx) = oneshot::channel::<()>();

    queues
        .enqueue(
            key.clone(),
            RequestSerializationAccess::SharedRead,
            QueuedInitializedRequest::new(gate(), async move {
                first_started_tx.send(()).expect("receiver should be open");
                let _ = first_release_rx.await;
            }),
        )
        .await;
    timeout(queue_drain_timeout(), first_started_rx)
        .await
        .expect("first read should start")
        .expect("sender should be open");

    queues
        .enqueue(
            key,
            RequestSerializationAccess::SharedRead,
            QueuedInitializedRequest::new(gate(), async move {
                later_started_tx.send(()).expect("receiver should be open");
            }),
        )
        .await;

    timeout(queue_drain_timeout(), later_started_rx)
        .await
        .expect("later read should join the running read")
        .expect("sender should be open");
    first_release_tx
        .send(())
        .expect("first read should still be waiting");
}

#[tokio::test]
async fn later_shared_read_waits_behind_writer_queued_during_running_read() {
    let queues = RequestSerializationQueues::default();
    let key = RequestSerializationQueueKey::Global("test");
    let (first_read_started_tx, first_read_started_rx) = oneshot::channel::<()>();
    let (first_read_release_tx, first_read_release_rx) = oneshot::channel::<()>();
    let (write_started_tx, write_started_rx) = oneshot::channel::<()>();
    let (write_release_tx, write_release_rx) = oneshot::channel::<()>();
    let (later_read_started_tx, later_read_started_rx) = oneshot::channel::<()>();

    queues
        .enqueue(
            key.clone(),
            RequestSerializationAccess::SharedRead,
            QueuedInitializedRequest::new(gate(), async move {
                first_read_started_tx
                    .send(())
                    .expect("receiver should be open");
                let _ = first_read_release_rx.await;
            }),
        )
        .await;
    timeout(queue_drain_timeout(), first_read_started_rx)
        .await
        .expect("first read should start")
        .expect("sender should be open");

    queues
        .enqueue(
            key.clone(),
            RequestSerializationAccess::Exclusive,
            QueuedInitializedRequest::new(gate(), async move {
                write_started_tx.send(()).expect("receiver should be open");
                let _ = write_release_rx.await;
            }),
        )
        .await;
    queues
        .enqueue(
            key,
            RequestSerializationAccess::SharedRead,
            QueuedInitializedRequest::new(gate(), async move {
                later_read_started_tx
                    .send(())
                    .expect("receiver should be open");
            }),
        )
        .await;

    let mut write_started_rx = Box::pin(write_started_rx);
    timeout(shutdown_wait_timeout(), &mut write_started_rx)
        .await
        .expect_err("write should wait for the running read");
    let mut later_read_started_rx = Box::pin(later_read_started_rx);
    timeout(shutdown_wait_timeout(), &mut later_read_started_rx)
        .await
        .expect_err("later read should wait behind the queued write");

    first_read_release_tx
        .send(())
        .expect("first read should still be waiting");
    timeout(queue_drain_timeout(), &mut write_started_rx)
        .await
        .expect("write should start after the running read finishes")
        .expect("sender should be open");
    timeout(shutdown_wait_timeout(), &mut later_read_started_rx)
        .await
        .expect_err("later read should wait for the running write");

    write_release_tx
        .send(())
        .expect("write should still be waiting");
    timeout(queue_drain_timeout(), &mut later_read_started_rx)
        .await
        .expect("later read should start after the write finishes")
        .expect("sender should be open");
}

#[tokio::test]
async fn startup_config_reads_run_concurrently_and_exclude_writes() {
    let queues = RequestSerializationQueues::default();
    let key = RequestSerializationQueueKey::Global("config");
    let (blocker_started_tx, blocker_started_rx) = oneshot::channel::<()>();
    let (blocker_release_tx, blocker_release_rx) = oneshot::channel::<()>();
    let (read_started_tx, mut read_started_rx) = mpsc::unbounded_channel();
    let (read_release_tx, _) = broadcast::channel::<()>(/*capacity*/ 1);
    let (write_started_tx, write_started_rx) = oneshot::channel::<()>();

    queues
        .enqueue(
            key.clone(),
            RequestSerializationAccess::Exclusive,
            QueuedInitializedRequest::new(gate(), async move {
                blocker_started_tx
                    .send(())
                    .expect("receiver should be open");
                let _ = blocker_release_rx.await;
            }),
        )
        .await;
    timeout(queue_drain_timeout(), blocker_started_rx)
        .await
        .expect("blocker should start")
        .expect("sender should be open");

    for (value, request) in [
        (
            FIRST_REQUEST_VALUE,
            ClientRequest::HooksList {
                request_id: RequestId::Integer(i64::from(FIRST_REQUEST_VALUE)),
                params: HooksListParams { cwds: Vec::new() },
            },
        ),
        (
            SECOND_REQUEST_VALUE,
            ClientRequest::ConfigRequirementsRead {
                request_id: RequestId::Integer(i64::from(SECOND_REQUEST_VALUE)),
                params: None,
            },
        ),
    ] {
        let read_started_tx = read_started_tx.clone();
        let mut read_release_rx = read_release_tx.subscribe();
        let (request_key, access) = RequestSerializationQueueKey::from_scope(
            ConnectionId(0),
            request
                .serialization_scope()
                .expect("startup config reads should be serialized"),
        );
        queues
            .enqueue(
                request_key,
                access,
                QueuedInitializedRequest::new(gate(), async move {
                    read_started_tx
                        .send(value)
                        .expect("receiver should be open");
                    let _ = read_release_rx.recv().await;
                }),
            )
            .await;
    }

    let config_write = ClientRequest::ConfigBatchWrite {
        request_id: RequestId::Integer(i64::from(THIRD_REQUEST_VALUE)),
        params: ConfigBatchWriteParams {
            edits: Vec::new(),
            file_path: None,
            expected_version: None,
            reload_user_config: false,
        },
    };
    let (write_key, write_access) = RequestSerializationQueueKey::from_scope(
        ConnectionId(0),
        config_write
            .serialization_scope()
            .expect("config writes should be serialized"),
    );
    queues
        .enqueue(
            write_key,
            write_access,
            QueuedInitializedRequest::new(gate(), async move {
                write_started_tx.send(()).expect("receiver should be open");
            }),
        )
        .await;
    drop(read_started_tx);
    blocker_release_tx
        .send(())
        .expect("blocker should still be waiting");

    for _ in 0..2 {
        timeout(queue_drain_timeout(), read_started_rx.recv())
            .await
            .expect("timed out waiting for shared read")
            .expect("sender should be open");
    }
    let mut write_started_rx = Box::pin(write_started_rx);
    timeout(shutdown_wait_timeout(), &mut write_started_rx)
        .await
        .expect_err("write should wait for running shared reads");

    read_release_tx
        .send(())
        .expect("shared reads should still be waiting");
    timeout(queue_drain_timeout(), &mut write_started_rx)
        .await
        .expect("write should start after shared reads finish")
        .expect("sender should be open");
}

#[tokio::test]
async fn later_shared_reads_do_not_jump_ahead_of_queued_write() {
    let queues = RequestSerializationQueues::default();
    let key = RequestSerializationQueueKey::Global("test");
    let (blocker_started_tx, blocker_started_rx) = oneshot::channel::<()>();
    let (blocker_release_tx, blocker_release_rx) = oneshot::channel::<()>();
    let (first_read_started_tx, first_read_started_rx) = oneshot::channel::<()>();
    let (first_read_release_tx, first_read_release_rx) = oneshot::channel::<()>();
    let (write_started_tx, write_started_rx) = oneshot::channel::<()>();
    let (write_release_tx, write_release_rx) = oneshot::channel::<()>();
    let (later_read_started_tx, later_read_started_rx) = oneshot::channel::<()>();

    queues
        .enqueue(
            key.clone(),
            RequestSerializationAccess::Exclusive,
            QueuedInitializedRequest::new(gate(), async move {
                blocker_started_tx
                    .send(())
                    .expect("receiver should be open");
                let _ = blocker_release_rx.await;
            }),
        )
        .await;
    timeout(queue_drain_timeout(), blocker_started_rx)
        .await
        .expect("blocker should start")
        .expect("sender should be open");

    queues
        .enqueue(
            key.clone(),
            RequestSerializationAccess::SharedRead,
            QueuedInitializedRequest::new(gate(), async move {
                first_read_started_tx
                    .send(())
                    .expect("receiver should be open");
                let _ = first_read_release_rx.await;
            }),
        )
        .await;
    queues
        .enqueue(
            key.clone(),
            RequestSerializationAccess::Exclusive,
            QueuedInitializedRequest::new(gate(), async move {
                write_started_tx.send(()).expect("receiver should be open");
                let _ = write_release_rx.await;
            }),
        )
        .await;
    queues
        .enqueue(
            key.clone(),
            RequestSerializationAccess::SharedRead,
            QueuedInitializedRequest::new(gate(), async move {
                later_read_started_tx
                    .send(())
                    .expect("receiver should be open");
            }),
        )
        .await;
    blocker_release_tx
        .send(())
        .expect("blocker should still be waiting");

    timeout(queue_drain_timeout(), first_read_started_rx)
        .await
        .expect("first read should start")
        .expect("sender should be open");
    let mut write_started_rx = Box::pin(write_started_rx);
    timeout(shutdown_wait_timeout(), &mut write_started_rx)
        .await
        .expect_err("write should wait for the first read");
    let mut later_read_started_rx = Box::pin(later_read_started_rx);
    timeout(shutdown_wait_timeout(), &mut later_read_started_rx)
        .await
        .expect_err("later read should wait behind the queued write");

    first_read_release_tx
        .send(())
        .expect("first read should still be waiting");
    timeout(queue_drain_timeout(), &mut write_started_rx)
        .await
        .expect("write should start after the first read")
        .expect("sender should be open");
    timeout(shutdown_wait_timeout(), &mut later_read_started_rx)
        .await
        .expect_err("later read should still wait while the write is running");

    write_release_tx
        .send(())
        .expect("write should still be waiting");
    timeout(queue_drain_timeout(), &mut later_read_started_rx)
        .await
        .expect("later read should start after the write")
        .expect("sender should be open");
}
