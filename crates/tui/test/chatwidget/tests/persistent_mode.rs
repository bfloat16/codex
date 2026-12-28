use super::*;
use codex_protocol::openai_models::ReasoningEffort as ReasoningEffortConfig;
use codex_protocol::openai_models::ReasoningEffortPreset;
use pretty_assertions::assert_eq;

fn model_preset_with_efforts(
    slug: &str,
    default_effort: ReasoningEffortConfig,
    efforts: &[ReasoningEffortConfig],
) -> ModelPreset {
    ModelPreset {
        id: slug.to_string(),
        model: slug.to_string(),
        display_name: slug.to_string(),
        description: format!("Description for {slug}"),
        model_specialty: None,
        default_reasoning_effort: default_effort,
        supported_reasoning_efforts: efforts
            .iter()
            .cloned()
            .map(|effort| ReasoningEffortPreset {
                description: effort.to_string(),
                effort,
            })
            .collect(),
        supports_personality: false,
        is_default: false,
        upgrade: None,
        show_in_picker: true,
        availability_nux: None,
        supported_in_api: true,
        open_source: false,
        input_modalities: Vec::new(),
        additional_speed_tiers: Vec::new(),
        service_tiers: Vec::new(),
        default_service_tier: None,
    }
}

#[tokio::test]
async fn persistent_slash_command_toggles_and_restores_previous_effort() {
    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(Some("gpt-6.3-astra")).await;
    chat.thread_id = Some(ThreadId::new());
    chat.model_catalog = Arc::new(ModelCatalog::new(vec![model_preset_with_efforts(
        "gpt-6.3-astra",
        ReasoningEffortConfig::Low,
        &[
            ReasoningEffortConfig::Low,
            ReasoningEffortConfig::Medium,
            ReasoningEffortConfig::High,
            ReasoningEffortConfig::XHigh,
            ReasoningEffortConfig::Max,
            ReasoningEffortConfig::Ultra,
            ReasoningEffortConfig::Persistent,
        ],
    )]));
    chat.set_reasoning_effort(Some(ReasoningEffortConfig::High));
    assert_eq!(
        chat.persistent_command_description(),
        Some("enable persistent mode")
    );

    chat.dispatch_command(SlashCommand::Persistent);
    let enabled_effort = loop {
        match rx.try_recv() {
            Ok(AppEvent::UpdateReasoningEffort(effort)) => break effort,
            Ok(_) => continue,
            Err(err) => panic!("expected persistent enable event: {err}"),
        }
    };
    assert_eq!(enabled_effort, Some(ReasoningEffortConfig::Persistent));

    chat.set_reasoning_effort(Some(ReasoningEffortConfig::Persistent));
    assert_eq!(
        chat.persistent_command_description(),
        Some("disable persistent mode")
    );

    chat.dispatch_command(SlashCommand::Persistent);
    let restored_effort = loop {
        match rx.try_recv() {
            Ok(AppEvent::UpdateReasoningEffort(effort)) => break effort,
            Ok(_) => continue,
            Err(err) => panic!("expected persistent disable event: {err}"),
        }
    };
    assert_eq!(restored_effort, Some(ReasoningEffortConfig::High));
}

#[tokio::test]
async fn persistent_slash_command_opens_picker_when_current_model_lacks_support() {
    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(Some("gpt-5.4")).await;
    chat.thread_id = Some(ThreadId::new());
    chat.model_catalog = Arc::new(ModelCatalog::new(vec![
        model_preset_with_efforts(
            "gpt-5.4",
            ReasoningEffortConfig::Medium,
            &[
                ReasoningEffortConfig::Low,
                ReasoningEffortConfig::Medium,
                ReasoningEffortConfig::High,
            ],
        ),
        model_preset_with_efforts(
            "gpt-6.3-astra",
            ReasoningEffortConfig::Low,
            &[
                ReasoningEffortConfig::Low,
                ReasoningEffortConfig::High,
                ReasoningEffortConfig::Persistent,
            ],
        ),
    ]));
    chat.set_reasoning_effort(Some(ReasoningEffortConfig::Medium));

    chat.dispatch_command(SlashCommand::Persistent);
    let popup = render_bottom_popup(&chat, /*width*/ 90);
    assert!(popup.contains("Select a Model for Persistent Mode"));
    assert!(popup.contains("gpt-6.3-astra"));
    assert!(!popup.contains("gpt-5.4"));
    assert_chatwidget_snapshot!("persistent_model_picker", popup);

    chat.handle_key_event(KeyEvent::from(KeyCode::Enter));
    let mut selected_model = None;
    let mut selected_effort = None;
    while let Ok(event) = rx.try_recv() {
        match event {
            AppEvent::UpdateModel(model) => selected_model = Some(model),
            AppEvent::UpdateReasoningEffort(effort) => selected_effort = effort,
            _ => {}
        }
    }
    assert_eq!(selected_model.as_deref(), Some("gpt-6.3-astra"));
    assert_eq!(selected_effort, Some(ReasoningEffortConfig::Persistent));
}

#[tokio::test]
async fn reasoning_shortcut_does_not_silently_enter_or_leave_persistent_mode() {
    let (mut chat, mut rx, _op_rx) = make_chatwidget_manual(Some("gpt-6.3-astra")).await;
    chat.thread_id = Some(ThreadId::new());
    chat.model_catalog = Arc::new(ModelCatalog::new(vec![model_preset_with_efforts(
        "gpt-6.3-astra",
        ReasoningEffortConfig::Low,
        &[
            ReasoningEffortConfig::Low,
            ReasoningEffortConfig::Medium,
            ReasoningEffortConfig::High,
            ReasoningEffortConfig::XHigh,
            ReasoningEffortConfig::Max,
            ReasoningEffortConfig::Ultra,
            ReasoningEffortConfig::Persistent,
        ],
    )]));
    chat.set_reasoning_effort(Some(ReasoningEffortConfig::XHigh));
    while rx.try_recv().is_ok() {}

    // Alt+. from Extra high must point to Max/Ultra instead of entering Persistent.
    let raise_key = KeyEvent::new(KeyCode::Char('.'), KeyModifiers::ALT);
    assert!(chat.handle_reasoning_shortcut(raise_key));
    while let Ok(event) = rx.try_recv() {
        assert!(
            !matches!(event, AppEvent::UpdateReasoningEffort(_)),
            "Alt+. must not silently change effort into Persistent: {event:?}"
        );
    }

    // While in Persistent, Alt+, must not silently drop out without /persistent or /model.
    chat.set_reasoning_effort(Some(ReasoningEffortConfig::Persistent));
    while rx.try_recv().is_ok() {}
    let lower_key = KeyEvent::new(KeyCode::Char(','), KeyModifiers::ALT);
    assert!(chat.handle_reasoning_shortcut(lower_key));
    while let Ok(event) = rx.try_recv() {
        assert!(
            !matches!(event, AppEvent::UpdateReasoningEffort(_)),
            "Alt+, must not silently change effort out of Persistent: {event:?}"
        );
    }
}
