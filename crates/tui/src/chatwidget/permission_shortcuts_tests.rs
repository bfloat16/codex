use super::*;
use crate::chatwidget::test_support::configured_widget;
use crate::chatwidget::test_support::draw_bottom_pane;
use codex_protocol::models::BUILT_IN_PERMISSION_PROFILE_WORKSPACE;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn first_shift_tab_advances_from_startup_read_only() -> std::io::Result<()> {
    let home = tempfile::tempdir()?;
    let (mut widget, mut rx) = configured_widget(home.path()).await?;
    for profile in [None, Some(ActivePermissionProfile::read_only())] {
        widget
            .set_permission_profile_with_active_profile(PermissionProfile::read_only(), profile)?;
        widget.set_approval_policy(AskForApproval::OnRequest);
        widget.set_approvals_reviewer(ApprovalsReviewer::User);
        assert!(widget.current_permission_shortcut_selection().is_none());
        widget.handle_key_event(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
        let mut changes = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let AppEvent::CodexOp(AppCommand::OverrideTurnContext {
                active_permission_profile: Some(profile),
                ..
            }) = event
            {
                changes.push(profile);
            }
        }
        assert_eq!(
            changes,
            vec![ActivePermissionProfile::new(
                BUILT_IN_PERMISSION_PROFILE_WORKSPACE
            )]
        );
    }
    widget.bottom_pane.set_status_line_enabled(/*enabled*/ true);
    widget.bottom_pane.set_status_line(Some("test".into()));
    let pane = draw_bottom_pane(&widget.bottom_pane, /*width*/ 90);
    let footer = pane.lines().last().unwrap().trim();
    // Windows omits Manual Mode when sandbox setup or a warning is required.
    match widget.config.approvals_reviewer {
        ApprovalsReviewer::User => insta::assert_snapshot!(footer, @"⏵ Manual Mode · ← for agents"),
        ApprovalsReviewer::AutoReview => {
            insta::assert_snapshot!(footer, @"⏵ Approval For Me · ← for agents")
        }
    }
    Ok(())
}
