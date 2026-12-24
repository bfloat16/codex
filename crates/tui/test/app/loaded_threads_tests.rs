use super::LoadedSubagentThread;
use super::find_loaded_subagent_threads_for_primary;
use codex_app_server_protocol::SessionSource;
use codex_app_server_protocol::Thread;
use codex_app_server_protocol::ThreadStatus;
use codex_protocol::ThreadId;
use codex_utils_absolute_path::test_support::PathBufExt;
use codex_utils_absolute_path::test_support::test_path_buf;
use pretty_assertions::assert_eq;

fn test_thread(thread_id: ThreadId, source: SessionSource) -> Thread {
    Thread {
        originator: None,
        environments: None,
        id: thread_id.to_string(),
        extra: None,
        session_id: thread_id.to_string(),
        forked_from_id: None,
        parent_thread_id: None,
        preview: String::new(),
        ephemeral: false,
        section: None,
        section_entered_at: None,
        project_id: None,
        daybreak_enabled: None,
        history_mode: Default::default(),
        model_provider: "openai".to_string(),
        model: None,
        reasoning_effort: None,
        created_at: 0,
        updated_at: 0,
        recency_at: Some(0),
        status: ThreadStatus::Idle,
        path: None,
        cwd: test_path_buf("/tmp").abs(),
        cli_version: "0.0.0".to_string(),
        source,
        can_accept_direct_input: None,
        thread_source: None,
        agent_nickname: None,
        agent_role: None,
        git_info: None,
        name: None,
        turns: Vec::new(),
    }
}

fn thread_spawn_source(
    parent_thread_id: ThreadId,
    depth: i32,
    agent_nickname: &str,
    agent_role: &str,
) -> SessionSource {
    serde_json::from_value(serde_json::json!({
        "subAgent": {
            "thread_spawn": {
                "parent_thread_id": parent_thread_id.to_string(),
                "depth": depth,
                "agent_nickname": agent_nickname,
                "agent_role": agent_role,
            }
        }
    }))
    .expect("valid subagent source")
}

#[test]
fn finds_loaded_subagent_tree_for_primary_thread() {
    let primary_thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000001").expect("valid thread");
    let child_thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000002").expect("valid thread");
    let grandchild_thread_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000003").expect("valid thread");
    let unrelated_parent_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000004").expect("valid thread");
    let unrelated_child_id =
        ThreadId::from_string("00000000-0000-0000-0000-000000000005").expect("valid thread");

    let mut child = test_thread(
        child_thread_id,
        thread_spawn_source(primary_thread_id, /*depth*/ 1, "Scout", "explorer"),
    );
    child.agent_nickname = Some("Scout".to_string());
    child.agent_role = Some("explorer".to_string());
    child.can_accept_direct_input = Some(true);
    child.status = ThreadStatus::Active {
        active_flags: Vec::new(),
    };

    let mut grandchild = test_thread(
        grandchild_thread_id,
        thread_spawn_source(child_thread_id, /*depth*/ 2, "Atlas", "worker"),
    );
    grandchild.agent_nickname = Some("Atlas".to_string());
    grandchild.agent_role = Some("worker".to_string());
    grandchild.can_accept_direct_input = Some(false);
    grandchild.status = ThreadStatus::NotLoaded;
    let unrelated_child = test_thread(
        unrelated_child_id,
        thread_spawn_source(unrelated_parent_id, /*depth*/ 1, "Other", "researcher"),
    );

    let loaded = find_loaded_subagent_threads_for_primary(
        vec![
            test_thread(primary_thread_id, SessionSource::Cli),
            child,
            grandchild,
            unrelated_child,
        ],
        primary_thread_id,
    );

    assert_eq!(
        loaded,
        vec![
            LoadedSubagentThread {
                blocks_direct_input: false,
                thread_id: child_thread_id,
                agent_nickname: Some("Scout".to_string()),
                agent_role: Some("explorer".to_string()),
                agent_path: None,
                is_running: true,
                is_closed: false,
            },
            LoadedSubagentThread {
                blocks_direct_input: true,
                thread_id: grandchild_thread_id,
                agent_nickname: Some("Atlas".to_string()),
                agent_role: Some("worker".to_string()),
                agent_path: None,
                is_running: false,
                is_closed: true,
            },
        ]
    );
}
