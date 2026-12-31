use super::*;
use crate::chatwidget::test_support::configured_widget;
use crate::chatwidget::test_support::draw_bottom_pane;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn esc_before_output_restores_draft_and_preserves_earlier_background_work()
-> std::io::Result<()> {
    let home = tempfile::tempdir()?;
    let (mut widget, mut rx) = configured_widget(home.path()).await?;
    widget.track_unified_exec_process_begin("earlier", Some("42"), "build");
    let before = widget.cached_background_terminals();
    assert_eq!(before.len(), 1);
    for (turn_id, expected) in [
        ("busy", vec!["interrupt"]),
        ("idle", vec!["interrupt", "rewind"]),
    ] {
        widget.turn_lifecycle.last_turn_id = Some(turn_id.into());
        widget.on_task_started();
        widget.last_submitted_prompt =
            create_initial_user_message(Some("second request".into()), vec![], vec![], vec![]);
        widget.handle_key_event(KeyCode::Esc.into());
        widget.on_interrupted_turn(TurnAbortReason::Interrupted);
        let mut actions = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                AppEvent::CodexOp(AppCommand::Interrupt) => actions.push("interrupt"),
                AppEvent::CodexOp(AppCommand::CleanBackgroundTerminals) => actions.push("clean"),
                AppEvent::RollbackOutputFreeTurnForPromptRestore {
                    turn_id: target, ..
                } => {
                    assert_eq!(target, turn_id);
                    actions.push("rewind");
                }
                _ => {}
            }
        }
        assert_eq!(actions, expected);
        assert_eq!(widget.bottom_pane.composer_text(), "second request");
        if turn_id == "busy" {
            assert_eq!(widget.cached_background_terminals(), before);
            let pane = &mut widget.bottom_pane;
            pane.set_permission_mode_badge(Some(crate::bottom_pane::PermissionModeBadge::ReadOnly));
            pane.set_status_line_enabled(/*enabled*/ false);
            let rows = draw_bottom_pane(pane, /*width*/ 90);
            insta::assert_snapshot!(rows);
            pane.clear_composer_for_ctrl_c();
            widget.track_unified_exec_process_end("earlier", Some("42"));
        }
    }
    Ok(())
}
