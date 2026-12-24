use super::*;
use codex_state::DirectionalThreadSpawnEdgeStatus;
use codex_utils_absolute_path::test_support::PathExt;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

struct TestRuntime {
    state_db: Arc<StateRuntime>,
    _codex_home: TempDir,
}

fn thread_id(suffix: u128) -> ThreadId {
    ThreadId::from_string(&format!("00000000-0000-0000-0000-{suffix:012}"))
        .expect("valid thread id")
}

async fn state_runtime() -> TestRuntime {
    let codex_home = TempDir::new().expect("tempdir should be created");
    let state_db = StateRuntime::init(
        codex_state::SqliteConfig::new_for_testing(codex_home.path().abs()),
        "test-provider".to_string(),
    )
    .await
    .expect("state db should initialize");
    TestRuntime {
        state_db,
        _codex_home: codex_home,
    }
}

#[tokio::test]
async fn local_store_upserts_and_lists_direct_children_with_status_filters() {
    let fixture = state_runtime().await;
    let state_db = fixture.state_db;
    let store = LocalAgentGraphStore::new(state_db.clone());
    let parent_thread_id = thread_id(/*suffix*/ 1);
    let first_child_thread_id = thread_id(/*suffix*/ 2);
    let second_child_thread_id = thread_id(/*suffix*/ 3);

    store
        .upsert_thread_spawn_edge(
            parent_thread_id,
            second_child_thread_id,
            ThreadSpawnEdgeStatus::Closed,
        )
        .await
        .expect("closed child edge should insert");
    store
        .upsert_thread_spawn_edge(
            parent_thread_id,
            first_child_thread_id,
            ThreadSpawnEdgeStatus::Open,
        )
        .await
        .expect("open child edge should insert");

    let all_children = store
        .list_thread_spawn_children(parent_thread_id, /*status_filter*/ None)
        .await
        .expect("all children should load");
    assert_eq!(
        all_children,
        vec![first_child_thread_id, second_child_thread_id]
    );

    let open_children = store
        .list_thread_spawn_children(parent_thread_id, Some(ThreadSpawnEdgeStatus::Open))
        .await
        .expect("open children should load");
    let state_open_children = state_db
        .list_thread_spawn_children_with_status(
            parent_thread_id,
            DirectionalThreadSpawnEdgeStatus::Open,
        )
        .await
        .expect("state open children should load");
    assert_eq!(open_children, state_open_children);
    assert_eq!(open_children, vec![first_child_thread_id]);

    let closed_children = store
        .list_thread_spawn_children(parent_thread_id, Some(ThreadSpawnEdgeStatus::Closed))
        .await
        .expect("closed children should load");
    assert_eq!(closed_children, vec![second_child_thread_id]);
}

#[tokio::test]
async fn local_store_updates_edge_status() {
    let fixture = state_runtime().await;
    let state_db = fixture.state_db;
    let store = LocalAgentGraphStore::new(state_db);
    let parent_thread_id = thread_id(/*suffix*/ 10);
    let child_thread_id = thread_id(/*suffix*/ 11);

    store
        .upsert_thread_spawn_edge(
            parent_thread_id,
            child_thread_id,
            ThreadSpawnEdgeStatus::Open,
        )
        .await
        .expect("child edge should insert");
    store
        .set_thread_spawn_edge_status(child_thread_id, ThreadSpawnEdgeStatus::Closed)
        .await
        .expect("child edge should close");

    let open_children = store
        .list_thread_spawn_children(parent_thread_id, Some(ThreadSpawnEdgeStatus::Open))
        .await
        .expect("open children should load");
    assert_eq!(open_children, Vec::<ThreadId>::new());

    let closed_children = store
        .list_thread_spawn_children(parent_thread_id, Some(ThreadSpawnEdgeStatus::Closed))
        .await
        .expect("closed children should load");
    assert_eq!(closed_children, vec![child_thread_id]);
}

#[tokio::test]
async fn local_store_lists_descendants_breadth_first_with_status_filters() {
    let fixture = state_runtime().await;
    let state_db = fixture.state_db;
    let store = LocalAgentGraphStore::new(state_db.clone());
    let root_thread_id = thread_id(/*suffix*/ 20);
    let later_child_thread_id = thread_id(/*suffix*/ 22);
    let earlier_child_thread_id = thread_id(/*suffix*/ 21);
    let closed_grandchild_thread_id = thread_id(/*suffix*/ 23);
    let open_grandchild_thread_id = thread_id(/*suffix*/ 24);
    let closed_child_thread_id = thread_id(/*suffix*/ 25);
    let closed_great_grandchild_thread_id = thread_id(/*suffix*/ 26);

    for (parent_thread_id, child_thread_id, status) in [
        (
            root_thread_id,
            later_child_thread_id,
            ThreadSpawnEdgeStatus::Open,
        ),
        (
            root_thread_id,
            earlier_child_thread_id,
            ThreadSpawnEdgeStatus::Open,
        ),
        (
            earlier_child_thread_id,
            open_grandchild_thread_id,
            ThreadSpawnEdgeStatus::Open,
        ),
        (
            later_child_thread_id,
            closed_grandchild_thread_id,
            ThreadSpawnEdgeStatus::Closed,
        ),
        (
            root_thread_id,
            closed_child_thread_id,
            ThreadSpawnEdgeStatus::Closed,
        ),
        (
            closed_child_thread_id,
            closed_great_grandchild_thread_id,
            ThreadSpawnEdgeStatus::Closed,
        ),
    ] {
        store
            .upsert_thread_spawn_edge(parent_thread_id, child_thread_id, status)
            .await
            .expect("edge should insert");
    }

    let all_descendants = store
        .list_thread_spawn_descendants(root_thread_id, /*status_filter*/ None)
        .await
        .expect("all descendants should load");
    assert_eq!(
        all_descendants,
        vec![
            earlier_child_thread_id,
            later_child_thread_id,
            closed_child_thread_id,
            closed_grandchild_thread_id,
            open_grandchild_thread_id,
            closed_great_grandchild_thread_id,
        ]
    );

    let open_descendants = store
        .list_thread_spawn_descendants(root_thread_id, Some(ThreadSpawnEdgeStatus::Open))
        .await
        .expect("open descendants should load");
    let state_open_descendants = state_db
        .list_thread_spawn_descendants_with_status(
            root_thread_id,
            DirectionalThreadSpawnEdgeStatus::Open,
        )
        .await
        .expect("state open descendants should load");
    assert_eq!(open_descendants, state_open_descendants);
    assert_eq!(
        open_descendants,
        vec![
            earlier_child_thread_id,
            later_child_thread_id,
            open_grandchild_thread_id,
        ]
    );

    let closed_descendants = store
        .list_thread_spawn_descendants(root_thread_id, Some(ThreadSpawnEdgeStatus::Closed))
        .await
        .expect("closed descendants should load");
    assert_eq!(
        closed_descendants,
        vec![closed_child_thread_id, closed_great_grandchild_thread_id]
    );
}
