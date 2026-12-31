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
fn alert_is_consumed_once_and_advances_only_with_the_approval() {
    use crate::notifications::ApprovalAlert;
    let (mut overlay, _rx) = overlay();
    let Some(ApprovalAlert::Deletion(first, mut cancelled)) = overlay.take_approval_alert() else {
        panic!("missing deletion alert");
    };
    overlay.enqueue_request(deletion("next"));
    assert!(overlay.take_approval_alert().is_none());
    overlay.pre_draw_tick(first);
    assert!(matches!(
        cancelled.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    let Some(ApprovalAlert::Deletion(second, mut cancelled)) = overlay.take_approval_alert() else {
        panic!("missing next alert");
    };
    assert_eq!(second, first + RESPONSE_WINDOW);
    overlay.handle_key_event(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    assert!(matches!(
        cancelled.try_recv(),
        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
    ));
    assert!(overlay.take_approval_alert().is_none());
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

#[test]
fn highlight_deletion_matches_marks_tokens_and_avoids_partial_word_false_positives() {
    let expected_style = Style::default()
        .fg(Color::Red)
        .add_modifier(Modifier::BOLD | Modifier::REVERSED);
    let highlighted_texts = |cmd: &str, reason: &str| -> Vec<String> {
        let lines = highlight_deletion_matches(highlight_bash_to_lines(cmd), reason);
        lines
            .into_iter()
            .flat_map(|line| line.spans)
            .filter(|span| span.style == expected_style)
            .map(|span| span.content.into_owned())
            .collect()
    };

    // Single token: matches `rm` in compound command, ignores `format` / `confirm` / `my-rm`.
    assert_eq!(
        highlighted_texts(
            "echo format confirm my-rm && /bin/rm -rf build",
            "File deletion requires explicit approval (`rm`).",
        ),
        vec!["rm"]
    );

    // Multi-word patterns with separated flags/paths.
    assert_eq!(
        highlighted_texts(
            "find . -name '*.tmp' -delete",
            "File deletion requires explicit approval (`find -delete`).",
        ),
        vec!["-delete"]
    );
    assert_eq!(
        highlighted_texts(
            "git -C repo clean -fd",
            "File deletion requires explicit approval (`git clean -f`).",
        ),
        vec!["clean", "-fd"]
    );
    assert_eq!(
        highlighted_texts(
            "git rm old.txt",
            "File deletion requires explicit approval (`git rm`).",
        ),
        vec!["git rm"]
    );

    // Inline script substring & PowerShell case-insensitive method match.
    assert_eq!(
        highlighted_texts(
            "python3 -c \"import shutil; shutil.rmtree('tmp')\"",
            "File deletion requires explicit approval (inline script uses `shutil.rmtree`).",
        ),
        vec!["shutil.rmtree"]
    );
    assert_eq!(
        highlighted_texts(
            "[System.IO.File]::Delete('旧文件.txt')",
            "File deletion requires explicit approval (PowerShell `::delete(`).",
        ),
        vec!["::Delete("]
    );
}
