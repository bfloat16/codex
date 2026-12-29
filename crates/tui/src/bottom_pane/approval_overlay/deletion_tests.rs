use super::*;
use crate::app_command::AppCommand;
use crate::keymap::RuntimeKeymap;
use pretty_assertions::assert_eq;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::mpsc::unbounded_channel;

fn deletion(id: &str) -> ApprovalRequest {
    ApprovalRequest::Exec(ExecApprovalRequest {
        kind: CommandExecutionApprovalKind::Command,
        thread_id: ThreadId::default(),
        thread_label: None,
        id: id.into(),
        environment_id: None,
        command: vec!["rm".into(), "-f".into(), "obsolete.md".into()],
        reason: Some("File deletion requires explicit approval (`rm`).".into()),
        available_decisions: vec![
            CommandExecutionApprovalDecision::Accept,
            CommandExecutionApprovalDecision::Decline,
            CommandExecutionApprovalDecision::Cancel,
        ],
        additional_permissions: None,
        network_approval_context: None,
    })
}

fn overlay() -> (ApprovalOverlay, UnboundedReceiver<AppEvent>) {
    let (tx, rx) = unbounded_channel();
    let keys = RuntimeKeymap::defaults();
    let overlay = ApprovalOverlay::new(
        deletion("first"),
        AppEventSender::new(tx),
        Features::with_defaults(),
        Rc::default(),
        keys.approval,
        keys.list,
    );
    (overlay, rx)
}

fn decisions(rx: &mut UnboundedReceiver<AppEvent>) -> Vec<AppCommand> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|event| match event {
            AppEvent::SubmitThreadOp { op, .. } => Some(op),
            _ => None,
        })
        .collect()
}

#[test]
fn unattended_deletion_declines_only_the_expired_request_and_advances_the_queue() {
    let (mut overlay, mut rx) = overlay();
    let first = overlay.deletion_deadline.expect("first deadline");
    overlay.enqueue_request(ApprovalRequest::ApplyPatch(ApplyPatchApprovalRequest {
        thread_id: ThreadId::default(),
        thread_label: None,
        id: "patch".into(),
        reason: None,
        cwd: AbsolutePathBuf::current_dir().expect("cwd"),
        changes: HashMap::from([(
            "obsolete.md".into(),
            FileChange::Delete {
                content: String::new(),
            },
        )]),
    }));
    overlay.pre_draw_tick(first - Duration::from_secs(65));
    insta::assert_snapshot!(
        overlay
            .list
            .footer_note
            .as_ref()
            .expect("countdown")
            .to_string()
    );
    assert!(decisions(&mut rx).is_empty());
    overlay.pre_draw_tick(first);
    assert_eq!(
        decisions(&mut rx),
        [AppCommand::exec_approval(
            "first".into(),
            /*turn_id*/ None,
            CommandExecutionApprovalDecision::Decline
        )]
    );
    let second = first + RESPONSE_WINDOW;
    assert_eq!(overlay.deletion_deadline, Some(second));
    overlay.pre_draw_tick(second);
    overlay.pre_draw_tick(second + Duration::from_secs(1));
    assert!(overlay.is_complete());
    assert_eq!(
        decisions(&mut rx),
        [AppCommand::patch_approval(
            "patch".into(),
            FileChangeApprovalDecision::Decline
        )]
    );
}

#[test]
fn navigation_stops_the_countdown_and_preserves_manual_approval() {
    let (mut overlay, mut rx) = overlay();
    let deadline = overlay.deletion_deadline.expect("deadline");
    overlay.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    overlay.pre_draw_tick(deadline);
    assert!(overlay.next_frame_delay().is_none());
    assert!(decisions(&mut rx).is_empty());
    overlay.deletion_accept_after = Some(Instant::now());
    overlay.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert_eq!(
        decisions(&mut rx),
        [AppCommand::exec_approval(
            "first".into(),
            /*turn_id*/ None,
            CommandExecutionApprovalDecision::Accept
        )]
    );
}

#[test]
fn three_timeouts_block_another_deletion_but_leave_other_requests_manual() {
    let (mut overlay, mut rx) = overlay();
    let mut ordinary = deletion("ordinary");
    if let ApprovalRequest::Exec(exec) = &mut ordinary {
        exec.reason = None;
        exec.command = vec!["pwd".into()];
    }
    overlay.enqueue_request(ordinary);
    for id in ["fourth", "third", "second"] {
        overlay.enqueue_request(deletion(id));
    }
    for _ in 0..3 {
        overlay.pre_draw_tick(overlay.deletion_deadline.expect("deadline"));
    }
    assert_eq!(
        decisions(&mut rx),
        ["first", "second", "third", "fourth"].map(|id| AppCommand::exec_approval(
            id.into(),
            /*turn_id*/ None,
            CommandExecutionApprovalDecision::Decline
        ))
    );
    assert!(overlay.next_frame_delay().is_none());
    assert!(!overlay.is_complete());
}

#[test]
fn confirmation_near_a_transition_cannot_approve_an_unseen_deletion() {
    let (mut overlay, mut rx) = overlay();
    overlay.enqueue_request(deletion("second"));
    overlay.deletion_deadline = Some(Instant::now());
    overlay.handle_key_event(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        decisions(&mut rx),
        [AppCommand::exec_approval(
            "first".into(),
            /*turn_id*/ None,
            CommandExecutionApprovalDecision::Decline
        )]
    );
    overlay.deletion_accept_after = Some(Instant::now() + INPUT_GRACE);
    overlay.handle_key_event(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
    assert!(decisions(&mut rx).is_empty());
    assert!(!overlay.is_complete());
    overlay.handle_key_event(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    assert_eq!(
        decisions(&mut rx),
        [AppCommand::exec_approval(
            "second".into(),
            /*turn_id*/ None,
            CommandExecutionApprovalDecision::Decline
        )]
    );
}
