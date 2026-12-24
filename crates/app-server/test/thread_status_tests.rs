use super::*;
use pretty_assertions::assert_eq;
use tokio::time::Duration;
use tokio::time::timeout;

const INTERACTIVE_THREAD_ID: &str = "00000000-0000-0000-0000-000000000001";
const NON_INTERACTIVE_THREAD_ID: &str = "00000000-0000-0000-0000-000000000002";

#[tokio::test]
async fn loaded_status_defaults_to_not_loaded_for_untracked_threads() {
    let manager = ThreadWatchManager::new();

    assert_eq!(
        manager
            .loaded_status_for_thread("00000000-0000-0000-0000-000000000003")
            .await,
        ThreadStatus::NotLoaded,
    );
}

#[tokio::test]
async fn tracks_non_interactive_thread_status() {
    let manager = ThreadWatchManager::new();
    manager.upsert_thread(NON_INTERACTIVE_THREAD_ID).await;

    manager.note_turn_started(NON_INTERACTIVE_THREAD_ID).await;

    assert_eq!(
        manager
            .loaded_status_for_thread(NON_INTERACTIVE_THREAD_ID)
            .await,
        ThreadStatus::Active {
            active_flags: vec![],
        },
    );
}

#[tokio::test]
async fn status_updates_track_single_thread() {
    let manager = ThreadWatchManager::new();
    manager.upsert_thread(INTERACTIVE_THREAD_ID).await;

    manager.note_turn_started(INTERACTIVE_THREAD_ID).await;
    assert_eq!(
        manager
            .loaded_status_for_thread(INTERACTIVE_THREAD_ID)
            .await,
        ThreadStatus::Active {
            active_flags: vec![],
        },
    );

    let permission_guard = manager
        .note_permission_requested(INTERACTIVE_THREAD_ID)
        .await;
    assert_eq!(
        manager
            .loaded_status_for_thread(INTERACTIVE_THREAD_ID)
            .await,
        ThreadStatus::Active {
            active_flags: vec![ThreadActiveFlag::WaitingOnApproval],
        },
    );

    let user_input_guard = manager
        .note_user_input_requested(INTERACTIVE_THREAD_ID)
        .await;
    assert_eq!(
        manager
            .loaded_status_for_thread(INTERACTIVE_THREAD_ID)
            .await,
        ThreadStatus::Active {
            active_flags: vec![
                ThreadActiveFlag::WaitingOnApproval,
                ThreadActiveFlag::WaitingOnUserInput,
            ],
        },
    );

    drop(permission_guard);
    wait_for_status(
        &manager,
        INTERACTIVE_THREAD_ID,
        ThreadStatus::Active {
            active_flags: vec![ThreadActiveFlag::WaitingOnUserInput],
        },
    )
    .await;

    drop(user_input_guard);
    wait_for_status(
        &manager,
        INTERACTIVE_THREAD_ID,
        ThreadStatus::Active {
            active_flags: vec![],
        },
    )
    .await;

    manager
        .note_turn_completed(INTERACTIVE_THREAD_ID, false)
        .await;
    assert_eq!(
        manager
            .loaded_status_for_thread(INTERACTIVE_THREAD_ID)
            .await,
        ThreadStatus::Idle,
    );
}

#[test]
fn resolves_in_progress_turn_to_active_status() {
    let status = resolve_thread_status(ThreadStatus::Idle, /*has_in_progress_turn*/ true);
    assert_eq!(
        status,
        ThreadStatus::Active {
            active_flags: Vec::new(),
        }
    );

    let status = resolve_thread_status(ThreadStatus::NotLoaded, /*has_in_progress_turn*/ true);
    assert_eq!(
        status,
        ThreadStatus::Active {
            active_flags: Vec::new(),
        }
    );
}

#[test]
fn keeps_status_when_no_in_progress_turn() {
    assert_eq!(
        resolve_thread_status(ThreadStatus::Idle, /*has_in_progress_turn*/ false),
        ThreadStatus::Idle
    );
    assert_eq!(
        resolve_thread_status(
            ThreadStatus::SystemError,
            /*has_in_progress_turn*/ false
        ),
        ThreadStatus::SystemError
    );
}

#[tokio::test]
async fn system_error_sets_idle_flag_until_next_turn() {
    let manager = ThreadWatchManager::new();
    manager.upsert_thread(INTERACTIVE_THREAD_ID).await;

    manager.note_turn_started(INTERACTIVE_THREAD_ID).await;
    manager.note_system_error(INTERACTIVE_THREAD_ID).await;

    assert_eq!(
        manager
            .loaded_status_for_thread(INTERACTIVE_THREAD_ID)
            .await,
        ThreadStatus::SystemError,
    );

    manager.note_turn_started(INTERACTIVE_THREAD_ID).await;
    assert_eq!(
        manager
            .loaded_status_for_thread(INTERACTIVE_THREAD_ID)
            .await,
        ThreadStatus::Active {
            active_flags: vec![],
        },
    );
}

#[tokio::test]
async fn shutdown_marks_thread_not_loaded() {
    let manager = ThreadWatchManager::new();
    manager.upsert_thread(INTERACTIVE_THREAD_ID).await;

    manager.note_turn_started(INTERACTIVE_THREAD_ID).await;
    manager.note_thread_shutdown(INTERACTIVE_THREAD_ID).await;

    assert_eq!(
        manager
            .loaded_status_for_thread(INTERACTIVE_THREAD_ID)
            .await,
        ThreadStatus::NotLoaded,
    );
}

#[tokio::test]
async fn loaded_statuses_distinguish_shutdown_from_untracked_threads() {
    const UNTRACKED_THREAD_ID: &str = "00000000-0000-0000-0000-000000000003";

    let manager = ThreadWatchManager::new();
    manager.upsert_thread(INTERACTIVE_THREAD_ID).await;
    manager.note_turn_started(INTERACTIVE_THREAD_ID).await;
    manager.upsert_thread(NON_INTERACTIVE_THREAD_ID).await;
    manager
        .note_thread_shutdown(NON_INTERACTIVE_THREAD_ID)
        .await;

    let statuses = manager
        .loaded_statuses_for_threads(vec![
            INTERACTIVE_THREAD_ID.to_string(),
            NON_INTERACTIVE_THREAD_ID.to_string(),
            UNTRACKED_THREAD_ID.to_string(),
        ])
        .await;

    assert_eq!(
        statuses.get(INTERACTIVE_THREAD_ID),
        Some(&ThreadStatus::Active {
            active_flags: vec![],
        }),
    );
    assert_eq!(
        statuses.get(NON_INTERACTIVE_THREAD_ID),
        Some(&ThreadStatus::NotLoaded),
    );
    assert_eq!(statuses.get(UNTRACKED_THREAD_ID), None);
}

#[tokio::test]
async fn has_running_turns_tracks_runtime_running_flag_only() {
    let manager = ThreadWatchManager::new();
    manager.upsert_thread(INTERACTIVE_THREAD_ID).await;

    assert_eq!(manager.running_turn_count().await, 0);

    let _permission_guard = manager
        .note_permission_requested(INTERACTIVE_THREAD_ID)
        .await;
    assert_eq!(manager.running_turn_count().await, 0);

    manager.note_turn_started(INTERACTIVE_THREAD_ID).await;
    assert_eq!(manager.running_turn_count().await, 1);

    manager
        .note_turn_completed(INTERACTIVE_THREAD_ID, false)
        .await;
    assert_eq!(manager.running_turn_count().await, 0);
}

#[tokio::test]
async fn running_turn_watch_notifies_only_when_count_changes() {
    let manager = ThreadWatchManager::new();
    let mut count = manager.subscribe_running_turn_count();

    manager.upsert_thread(INTERACTIVE_THREAD_ID).await;
    manager.note_turn_started(INTERACTIVE_THREAD_ID).await;
    assert!(count.has_changed().expect("watch remains open"));
    assert_eq!(*count.borrow_and_update(), 1);

    let _permission_guard = manager
        .note_permission_requested(INTERACTIVE_THREAD_ID)
        .await;
    assert!(!count.has_changed().expect("watch remains open"));

    manager.note_thread_shutdown(INTERACTIVE_THREAD_ID).await;
    assert!(count.has_changed().expect("watch remains open"));
    assert_eq!(*count.borrow_and_update(), 0);
}

#[tokio::test]
async fn status_change_emits_notification() {
    let (outgoing_tx, mut outgoing_rx) = mpsc::channel(8);
    let manager = ThreadWatchManager::new_with_outgoing(Arc::new(OutgoingMessageSender::new(
        outgoing_tx,
        codex_analytics::AnalyticsEventsClient::disabled(),
    )));

    manager.upsert_thread(INTERACTIVE_THREAD_ID).await;
    assert_eq!(
        recv_status_changed_notification(&mut outgoing_rx).await,
        ThreadStatusChangedNotification {
            thread_id: INTERACTIVE_THREAD_ID.to_string(),
            status: ThreadStatus::Idle,
        },
    );

    manager.note_turn_started(INTERACTIVE_THREAD_ID).await;
    assert_eq!(
        recv_status_changed_notification(&mut outgoing_rx).await,
        ThreadStatusChangedNotification {
            thread_id: INTERACTIVE_THREAD_ID.to_string(),
            status: ThreadStatus::Active {
                active_flags: vec![],
            },
        },
    );

    manager.remove_thread(INTERACTIVE_THREAD_ID).await;
    assert_eq!(
        recv_status_changed_notification(&mut outgoing_rx).await,
        ThreadStatusChangedNotification {
            thread_id: INTERACTIVE_THREAD_ID.to_string(),
            status: ThreadStatus::NotLoaded,
        },
    );
}

#[tokio::test]
async fn silent_upsert_skips_initial_notification() {
    let (outgoing_tx, mut outgoing_rx) = mpsc::channel(8);
    let manager = ThreadWatchManager::new_with_outgoing(Arc::new(OutgoingMessageSender::new(
        outgoing_tx,
        codex_analytics::AnalyticsEventsClient::disabled(),
    )));

    manager.upsert_thread_silently(INTERACTIVE_THREAD_ID).await;

    assert_eq!(
        manager
            .loaded_status_for_thread(INTERACTIVE_THREAD_ID)
            .await,
        ThreadStatus::Idle,
    );
    assert!(
        timeout(Duration::from_millis(100), outgoing_rx.recv())
            .await
            .is_err(),
        "silent upsert should not emit thread/status/changed"
    );

    manager.note_turn_started(INTERACTIVE_THREAD_ID).await;
    assert_eq!(
        recv_status_changed_notification(&mut outgoing_rx).await,
        ThreadStatusChangedNotification {
            thread_id: INTERACTIVE_THREAD_ID.to_string(),
            status: ThreadStatus::Active {
                active_flags: vec![],
            },
        },
    );
}

#[tokio::test]
async fn status_watchers_receive_only_their_thread_updates() {
    let manager = ThreadWatchManager::new();
    manager.upsert_thread(INTERACTIVE_THREAD_ID).await;
    manager.upsert_thread(NON_INTERACTIVE_THREAD_ID).await;
    let interactive_thread_id =
        ThreadId::from_string(INTERACTIVE_THREAD_ID).expect("interactive thread id should parse");
    let non_interactive_thread_id = ThreadId::from_string(NON_INTERACTIVE_THREAD_ID)
        .expect("non-interactive thread id should parse");
    let mut interactive_rx = manager
        .subscribe(interactive_thread_id)
        .await
        .expect("interactive status watcher should subscribe");
    let mut non_interactive_rx = manager
        .subscribe(non_interactive_thread_id)
        .await
        .expect("non-interactive status watcher should subscribe");

    manager.note_turn_started(INTERACTIVE_THREAD_ID).await;

    timeout(Duration::from_secs(1), interactive_rx.changed())
        .await
        .expect("timed out waiting for interactive status update")
        .expect("interactive status watcher should remain open");
    assert_eq!(
        *interactive_rx.borrow(),
        ThreadStatus::Active {
            active_flags: vec![],
        },
    );
    assert!(
        timeout(Duration::from_millis(100), non_interactive_rx.changed())
            .await
            .is_err(),
        "unrelated thread watcher should not receive an update"
    );
    assert_eq!(*non_interactive_rx.borrow(), ThreadStatus::Idle);
}

async fn wait_for_status(
    manager: &ThreadWatchManager,
    thread_id: &str,
    expected_status: ThreadStatus,
) {
    timeout(Duration::from_secs(1), async {
        loop {
            let status = manager.loaded_status_for_thread(thread_id).await;
            if status == expected_status {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("timed out waiting for status");
}

async fn recv_status_changed_notification(
    outgoing_rx: &mut mpsc::Receiver<OutgoingEnvelope>,
) -> ThreadStatusChangedNotification {
    let envelope = timeout(Duration::from_secs(1), outgoing_rx.recv())
        .await
        .expect("timed out waiting for outgoing notification")
        .expect("outgoing channel closed unexpectedly");
    let OutgoingEnvelope::Broadcast { message } = envelope else {
        panic!("expected broadcast notification");
    };
    let OutgoingMessage::AppServerNotification(envelope) = message else {
        panic!("expected thread/status/changed notification");
    };
    let ServerNotification::ThreadStatusChanged(notification) = envelope.notification else {
        panic!("expected thread/status/changed notification");
    };
    notification
}
