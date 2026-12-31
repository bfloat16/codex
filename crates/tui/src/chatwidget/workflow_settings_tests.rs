use super::*;
use crate::chatwidget::saved_workflows::discover;
use codex_protocol::openai_models::ReasoningEffortPreset;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tokio::sync::mpsc::unbounded_channel;

#[test]
fn workflow_names_respect_trust_builtin_commands_and_policy() -> std::io::Result<()> {
    let home = tempfile::tempdir()?;
    let cwd = tempfile::tempdir()?;
    let global = home.path().join("workflows");
    let local = cwd.path().join(".codex/workflows");
    std::fs::create_dir(&global)?;
    std::fs::create_dir_all(&local)?;
    for path in [
        global.join("audit.js"),
        global.join("model.js"),
        local.join("audit.js"),
        local.join("check.js"),
        local.join("bad name.js"),
        local.join("plan.js"),
        local.join("lint.js"),
    ] {
        std::fs::write(path, "")?;
    }
    assert_eq!(
        discover(home.path(), /*trusted_cwd*/ None, &[], &[]),
        vec!["audit"]
    );
    assert_eq!(
        discover(home.path(), Some(cwd.path()), &[], &[]),
        vec!["audit", "check", "lint"]
    );
    assert_eq!(
        discover(
            home.path(),
            Some(cwd.path()),
            &["audit".into(), "check".into()],
            &["audit".into()]
        ),
        vec!["check"]
    );
    Ok(())
}

fn draw(pane: &BottomPane, width: u16) -> String {
    let area = Rect::new(
        /*x*/ 0,
        /*y*/ 0,
        width,
        pane.desired_height(width),
    );
    let mut buffer = Buffer::empty(area);
    pane.render(area, &mut buffer);
    buffer
        .content()
        .chunks(usize::from(width))
        .map(|row| {
            let line: String = row.iter().map(ratatui::buffer::Cell::symbol).collect();
            line.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn test_pane(app_event_tx: AppEventSender) -> BottomPane {
    BottomPane::new(BottomPaneParams {
        app_event_tx,
        frame_requester: FrameRequester::test_dummy(),
        has_input_focus: true,
        enhanced_keys_supported: false,
        placeholder_text: "Ask".into(),
        disable_paste_burst: true,
        animations_enabled: false,
        skills: None,
    })
}

fn slider_params(app_event_tx: AppEventSender) -> EffortSliderParams {
    EffortSliderParams {
        model: "test-model".into(),
        levels: [
            ReasoningEffortConfig::Low,
            ReasoningEffortConfig::Medium,
            ReasoningEffortConfig::High,
            ReasoningEffortConfig::Custom("deep".into()),
            ReasoningEffortConfig::Ultra,
        ]
        .into_iter()
        .map(|effort| ReasoningEffortPreset {
            effort,
            description: String::new(),
        })
        .collect(),
        current: Some(ReasoningEffortConfig::Medium),
        mode: ModeKind::Default,
        ultra_warning: None,
        ultracode: Some(true),
        app_event_tx,
    }
}

#[test]
fn ultracode_footer_picker_and_saved_workflow_completion() {
    let (tx, mut rx) = unbounded_channel();
    let tx = AppEventSender::new(tx);
    let mut pane = test_pane(tx.clone());
    pane.set_status_line_enabled(/*enabled*/ true);
    pane.set_status_line(Some("model".into()));
    pane.set_ultracode(/*enabled*/ true);
    let enabled = draw(&pane, /*width*/ 76);
    pane.show_view(Box::new(EffortSlider::new(slider_params(tx))));
    let picker = draw(&pane, /*width*/ 76);
    pane.handle_key_event(KeyCode::Tab.into());
    let compact = draw(&pane, /*width*/ 32);
    pane.handle_key_event(KeyCode::Enter.into());
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::UpdateReasoningEffort(Some(
            ReasoningEffortConfig::Medium
        )))
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::PersistReasoningEffort(Some(
            ReasoningEffortConfig::Medium
        )))
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::SetUltracode {
            enabled: Some(false)
        })
    ));
    assert!(rx.is_empty());
    pane.set_ultracode(/*enabled*/ false);
    let disabled = draw(&pane, /*width*/ 76);
    pane.set_saved_workflows(vec!["audit-deps".into(), "audit-tests".into()]);
    for ch in "/audit".chars() {
        pane.handle_key_event(KeyCode::Char(ch).into());
    }
    let commands = draw(&pane, /*width*/ 76);
    assert_eq!(
        pane.handle_key_event(KeyCode::Enter.into()),
        InputResult::Queued {
            text: "/audit-deps".into(),
            text_elements: Vec::new(),
            action: QueuedInputAction::ParseSlash,
            pending_pastes: Vec::new(),
        }
    );
    insta::assert_snapshot!(format!(
        "{enabled}\n{picker}\n{compact}\n{disabled}\n{commands}"
    ));
}

#[test]
fn effort_slider_reapplies_session_effort_and_handles_missing_levels() {
    let (tx, mut rx) = unbounded_channel();
    let tx = AppEventSender::new(tx);
    let mut pane = test_pane(tx.clone());
    let mut params = slider_params(tx.clone());
    params.levels.truncate(1);
    params.current = Some(ReasoningEffortConfig::Low);
    pane.show_view(Box::new(EffortSlider::new(params)));
    pane.handle_key_event(KeyCode::Char('s').into());
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::UpdateReasoningEffort(Some(
            ReasoningEffortConfig::Low
        )))
    ));
    assert!(rx.is_empty());

    let mut params = slider_params(tx);
    params.levels.clear();
    pane.show_view(Box::new(EffortSlider::new(params)));
    pane.handle_key_event(KeyCode::Tab.into());
    pane.handle_key_event(KeyCode::Enter.into());
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::SetUltracode {
            enabled: Some(false)
        })
    ));
    assert!(rx.is_empty());
}

#[test]
fn effort_slider_stages_both_changes_until_enter() {
    let (tx, mut rx) = unbounded_channel();
    let tx = AppEventSender::new(tx);
    let mut pane = test_pane(tx.clone());
    for finish in [KeyCode::Esc, KeyCode::Enter] {
        pane.show_view(Box::new(EffortSlider::new(slider_params(tx.clone()))));
        for key in [KeyCode::Left, KeyCode::Left, KeyCode::Tab] {
            pane.handle_key_event(key.into());
        }
        assert!(rx.is_empty());
        pane.handle_key_event(finish.into());
        assert!(pane.no_modal_or_popup_active());
    }
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::UpdateReasoningEffort(Some(
            ReasoningEffortConfig::Low
        )))
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::PersistReasoningEffort(Some(
            ReasoningEffortConfig::Low
        )))
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::SetUltracode {
            enabled: Some(false)
        })
    ));
    assert!(rx.is_empty());
}

#[test]
fn effort_slider_without_workflows_keeps_plan_scope() {
    let (tx, mut rx) = unbounded_channel();
    let tx = AppEventSender::new(tx);
    let mut pane = test_pane(tx.clone());
    let mut params = slider_params(tx);
    params.mode = ModeKind::Plan;
    params.ultracode = None;
    pane.show_view(Box::new(EffortSlider::new(params)));
    pane.handle_key_event(KeyCode::Right.into());
    pane.handle_key_event(KeyCode::Tab.into());
    let preview = draw(&pane, /*width*/ 76);
    pane.handle_key_event(KeyCode::Enter.into());
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::OpenPlanReasoningScopePrompt {
            model,
            effort: Some(ReasoningEffortConfig::High),
        }) if model == "test-model"
    ));
    assert!(rx.is_empty());
    insta::assert_snapshot!(preview);
}

#[test]
fn effort_session_selection_and_auto_reset_have_different_persistence() {
    let (tx, mut rx) = unbounded_channel();
    let tx = AppEventSender::new(tx);
    let mut pane = test_pane(tx.clone());
    pane.show_view(Box::new(EffortSlider::new(slider_params(tx.clone()))));
    pane.handle_key_event(KeyCode::Right.into());
    pane.handle_key_event(KeyCode::Char('s').into());
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::UpdateReasoningEffort(Some(
            ReasoningEffortConfig::High
        )))
    ));
    assert!(rx.is_empty());
    slider_params(tx).apply_level("auto").unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::UpdateReasoningEffort(None))
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::PersistReasoningEffort(None))
    ));
    assert!(rx.is_empty());
}

#[test]
fn inline_effort_checks_model_levels_and_keeps_ultra_session_only() {
    let (tx, mut rx) = unbounded_channel();
    let params = slider_params(AppEventSender::new(tx));
    assert!(params.apply_level("max").is_err());
    assert!(rx.is_empty());
    params.apply_level("DEEP").unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::UpdateReasoningEffort(Some(ReasoningEffortConfig::Custom(value))))
            if value == "deep"
    ));
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::PersistReasoningEffort(Some(ReasoningEffortConfig::Custom(value)))) if value == "deep"
    ));
    params.apply_level("ultra").unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(AppEvent::ApplyAdvancedReasoning {
            model,
            effort: ReasoningEffortConfig::Ultra,
        }) if model == "test-model"
    ));
    assert!(rx.is_empty());
}
