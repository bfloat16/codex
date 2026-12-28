use crate::approval_events::ExecApprovalRequestEvent;
use codex_app_server_protocol::CommandExecutionSource;
use codex_app_server_protocol::CommandExecutionStatus;
use codex_app_server_protocol::ThreadItem;
use codex_utils_absolute_path::AbsolutePathBuf;
use pretty_assertions::assert_eq;

use super::*;

fn user_input(call_id: &str, turn_id: &str) -> ToolRequestUserInputParams {
    ToolRequestUserInputParams {
        thread_id: "thread-1".to_string(),
        item_id: call_id.to_string(),
        turn_id: turn_id.to_string(),
        questions: Vec::new(),
        is_blocking: true,
        is_plan_mode: false,
        auto_resolution_ms: None,
    }
}

fn exec_approval(call_id: &str, approval_id: Option<&str>) -> ExecApprovalRequestEvent {
    ExecApprovalRequestEvent {
        kind: Default::default(),
        call_id: call_id.to_string(),
        approval_id: approval_id.map(str::to_string),
        turn_id: "turn".to_string(),
        environment_id: None,
        command: vec!["true".to_string()],
        cwd: AbsolutePathBuf::current_dir().expect("current dir"),
        reason: None,
        network_approval_context: None,
        proposed_execpolicy_amendment: None,
        proposed_network_policy_amendments: None,
        additional_permissions: None,
        available_decisions: None,
    }
}

fn command_execution(call_id: &str) -> ThreadItem {
    ThreadItem::CommandExecution {
        id: call_id.to_string(),
        command: "true".to_string(),
        cwd: AbsolutePathBuf::current_dir().expect("current dir").into(),
        process_id: None,
        plugin_id: None,
        script_path: None,
        source: CommandExecutionSource::Agent,
        status: CommandExecutionStatus::InProgress,
        command_actions: Vec::new(),
        aggregated_output: None,
        exit_code: None,
        duration_ms: None,
    }
}

#[test]
fn remove_resolved_prompt_removes_matching_user_input_only() {
    let mut manager = InterruptManager::new();
    manager.push_user_input(user_input("call-a", "turn"));
    manager.push_user_input(user_input("call-b", "turn"));
    assert!(manager.has_pending_prompt());

    assert!(
        manager.remove_resolved_prompt(&ResolvedAppServerRequest::UserInput {
            call_id: "call-b".to_string(),
        })
    );

    assert_eq!(manager.queue.len(), 1);
    assert!(manager.has_pending_prompt());
    let Some(QueuedInterrupt::RequestUserInput(remaining)) = manager.queue.front() else {
        panic!("expected remaining queued user input");
    };
    assert_eq!(remaining.item_id, "call-a");
    assert!(
        manager.remove_resolved_prompt(&ResolvedAppServerRequest::UserInput {
            call_id: "call-a".to_string(),
        })
    );
    assert!(!manager.has_pending_prompt());
}

#[test]
fn remove_resolved_prompt_matches_exec_approval_id() {
    let mut manager = InterruptManager::new();
    manager.push_exec_approval(exec_approval("call", Some("approval")));

    assert!(
        !manager.remove_resolved_prompt(&ResolvedAppServerRequest::ExecApproval {
            thread_id: "thread-1".to_string(),
            id: "call".to_string(),
        })
    );
    assert_eq!(manager.queue.len(), 1);

    assert!(
        manager.remove_resolved_prompt(&ResolvedAppServerRequest::ExecApproval {
            thread_id: "thread-1".to_string(),
            id: "approval".to_string(),
        })
    );
    assert!(manager.queue.is_empty());
}

#[test]
fn remove_resolved_prompt_keeps_lifecycle_events() {
    let mut manager = InterruptManager::new();
    manager.push_item_started(command_execution("call"));
    assert!(!manager.has_pending_prompt());

    assert!(
        !manager.remove_resolved_prompt(&ResolvedAppServerRequest::ExecApproval {
            thread_id: "thread-1".to_string(),
            id: "call".to_string(),
        })
    );

    assert_eq!(manager.queue.len(), 1);
    assert!(matches!(
        manager.queue.front(),
        Some(QueuedInterrupt::ItemStarted(_))
    ));
}
