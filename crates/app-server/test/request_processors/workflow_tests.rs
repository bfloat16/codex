use super::*;
use codex_protocol::workflow::WorkflowStatus;
use pretty_assertions::assert_eq;

fn workflow(id: &str) -> WorkflowSnapshot {
    WorkflowSnapshot {
        id: id.to_string(),
        name: id.to_string(),
        description: String::new(),
        status: WorkflowStatus::Running,
        started_at: 123,
        ended_at: None,
        finished: 0,
        total: 1,
        message: String::new(),
    }
}

#[test]
fn workflow_cursor_resumes_after_a_new_workflow_is_prepended() {
    let first = paginate_workflows(
        vec![workflow("b"), workflow("a")],
        /*cursor*/ None,
        Some(1),
    )
    .expect("first page");
    assert_eq!(
        first,
        ThreadWorkflowListResponse {
            data: vec![workflow("b")],
            next_cursor: Some("b".to_string()),
        }
    );

    let second = paginate_workflows(
        vec![workflow("c"), workflow("b"), workflow("a")],
        first.next_cursor,
        Some(1),
    )
    .expect("second page");
    assert_eq!(
        second,
        ThreadWorkflowListResponse {
            data: vec![workflow("a")],
            next_cursor: None,
        }
    );
}
