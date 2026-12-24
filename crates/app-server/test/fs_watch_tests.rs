use super::*;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;
use std::collections::HashSet;
use std::path::PathBuf;
use tempfile::TempDir;

fn absolute_path(path: PathBuf) -> AbsolutePathBuf {
    assert!(
        path.is_absolute(),
        "path must be absolute: {}",
        path.display()
    );
    AbsolutePathBuf::try_from(path).expect("path should be absolute")
}

fn manager_with_noop_watcher() -> FsWatchManager {
    const OUTGOING_BUFFER: usize = 1;
    let (tx, _rx) = mpsc::channel(OUTGOING_BUFFER);
    FsWatchManager::new_with_file_watcher(
        Arc::new(OutgoingMessageSender::new(
            tx,
            codex_analytics::AnalyticsEventsClient::disabled(),
        )),
        Arc::new(FileWatcher::noop()),
    )
}

#[tokio::test]
async fn watch_uses_client_id_and_tracks_the_owner_scoped_entry() {
    let temp_dir = TempDir::new().expect("temp dir");
    let head_path = temp_dir.path().join("HEAD");
    std::fs::write(&head_path, "ref: refs/heads/main\n").expect("write HEAD");

    let manager = manager_with_noop_watcher();
    let path = absolute_path(head_path);
    let watch_id = "watch-head".to_string();
    let response = manager
        .watch(
            ConnectionId(1),
            FsWatchParams {
                watch_id: watch_id.clone(),
                path: path.clone(),
            },
        )
        .await
        .expect("watch should succeed");

    assert_eq!(response.path, path);

    let state = manager.state.lock().await;
    assert_eq!(
        state.entries.keys().cloned().collect::<HashSet<_>>(),
        HashSet::from([WatchKey {
            connection_id: ConnectionId(1),
            watch_id,
        }])
    );
}

#[tokio::test]
async fn unwatch_is_scoped_to_the_connection_that_created_the_watch() {
    let temp_dir = TempDir::new().expect("temp dir");
    let head_path = temp_dir.path().join("HEAD");
    std::fs::write(&head_path, "ref: refs/heads/main\n").expect("write HEAD");

    let manager = manager_with_noop_watcher();
    manager
        .watch(
            ConnectionId(1),
            FsWatchParams {
                watch_id: "watch-head".to_string(),
                path: absolute_path(head_path),
            },
        )
        .await
        .expect("watch should succeed");
    let watch_key = WatchKey {
        connection_id: ConnectionId(1),
        watch_id: "watch-head".to_string(),
    };

    manager
        .unwatch(
            ConnectionId(2),
            FsUnwatchParams {
                watch_id: "watch-head".to_string(),
            },
        )
        .await
        .expect("foreign unwatch should be a no-op");
    assert!(manager.state.lock().await.entries.contains_key(&watch_key));

    manager
        .unwatch(
            ConnectionId(1),
            FsUnwatchParams {
                watch_id: "watch-head".to_string(),
            },
        )
        .await
        .expect("owner unwatch should succeed");
    assert!(!manager.state.lock().await.entries.contains_key(&watch_key));
}

#[tokio::test]
async fn watch_rejects_duplicate_id_for_the_same_connection() {
    let temp_dir = TempDir::new().expect("temp dir");
    let head_path = temp_dir.path().join("HEAD");
    let fetch_head_path = temp_dir.path().join("FETCH_HEAD");
    std::fs::write(&head_path, "ref: refs/heads/main\n").expect("write HEAD");
    std::fs::write(&fetch_head_path, "old-fetch\n").expect("write FETCH_HEAD");

    let manager = manager_with_noop_watcher();
    manager
        .watch(
            ConnectionId(1),
            FsWatchParams {
                watch_id: "watch-head".to_string(),
                path: absolute_path(head_path),
            },
        )
        .await
        .expect("first watch should succeed");

    let error = manager
        .watch(
            ConnectionId(1),
            FsWatchParams {
                watch_id: "watch-head".to_string(),
                path: absolute_path(fetch_head_path),
            },
        )
        .await
        .expect_err("duplicate watch should fail");

    assert_eq!(error.message, "watchId already exists: watch-head");
    assert_eq!(manager.state.lock().await.entries.len(), 1);
}

#[tokio::test]
async fn connection_closed_removes_only_that_connections_watches() {
    let temp_dir = TempDir::new().expect("temp dir");
    let head_path = temp_dir.path().join("HEAD");
    let fetch_head_path = temp_dir.path().join("FETCH_HEAD");
    let packed_refs_path = temp_dir.path().join("packed-refs");
    std::fs::write(&head_path, "ref: refs/heads/main\n").expect("write HEAD");
    std::fs::write(&fetch_head_path, "old-fetch\n").expect("write FETCH_HEAD");
    std::fs::write(&packed_refs_path, "refs\n").expect("write packed-refs");

    let manager = manager_with_noop_watcher();
    let response = manager
        .watch(
            ConnectionId(1),
            FsWatchParams {
                watch_id: "watch-head".to_string(),
                path: absolute_path(head_path.clone()),
            },
        )
        .await
        .expect("first watch should succeed");
    manager
        .watch(
            ConnectionId(1),
            FsWatchParams {
                watch_id: "watch-fetch-head".to_string(),
                path: absolute_path(fetch_head_path),
            },
        )
        .await
        .expect("second watch should succeed");
    manager
        .watch(
            ConnectionId(2),
            FsWatchParams {
                watch_id: "watch-packed-refs".to_string(),
                path: absolute_path(packed_refs_path),
            },
        )
        .await
        .expect("third watch should succeed");

    manager.connection_closed(ConnectionId(1)).await;

    assert_eq!(
        manager
            .state
            .lock()
            .await
            .entries
            .keys()
            .cloned()
            .collect::<HashSet<_>>(),
        HashSet::from([WatchKey {
            connection_id: ConnectionId(2),
            watch_id: "watch-packed-refs".to_string(),
        }])
    );
    assert_eq!(response.path, absolute_path(head_path));
}
