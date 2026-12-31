use super::*;
use codex_models_manager::model_info::model_info_from_slug;
use codex_protocol::openai_models::ReasoningEffortPreset;
use pretty_assertions::assert_eq;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use tokio::sync::mpsc::unbounded_channel;

#[test]
fn quick_and_named_models_accept_immediately_even_with_advanced_efforts() {
    let (tx, mut rx) = unbounded_channel();
    let mut pane = BottomPane::new(BottomPaneParams {
        app_event_tx: AppEventSender::new(tx),
        frame_requester: FrameRequester::test_dummy(),
        has_input_focus: true,
        enhanced_keys_supported: false,
        placeholder_text: "Ask".into(),
        disable_paste_burst: true,
        animations_enabled: false,
        skills: None,
    });
    for slug in ["codex-auto-fast", "named-model"] {
        let mut preset = ModelPreset::from(model_info_from_slug(slug));
        preset.description = "Test model".into();
        preset.supported_reasoning_efforts =
            [ReasoningEffortConfig::Medium, ReasoningEffortConfig::Ultra]
                .into_iter()
                .map(|effort| ReasoningEffortPreset {
                    effort,
                    description: String::new(),
                })
                .collect();
        let mut items = vec![model_selection_item(
            preset, "other", /*disabled_reason*/ None,
        )];
        if ChatWidget::is_auto_model(slug) {
            items.push(all_models_item("other", &items));
        }
        pane.show_selection_view(SelectionViewParams {
            items,
            initial_selected_idx: Some(0),
            ..Default::default()
        });
        if ChatWidget::is_auto_model(slug) {
            let width = 112;
            let area = Rect::new(
                /*x*/ 0,
                /*y*/ 0,
                width,
                pane.desired_height(width),
            );
            let mut buffer = Buffer::empty(area);
            pane.render(area, &mut buffer);
            let rows = buffer
                .content()
                .chunks(usize::from(width))
                .map(|row| {
                    row.iter()
                        .map(ratatui::buffer::Cell::symbol)
                        .collect::<String>()
                })
                .filter(|line| line.contains(slug) || line.contains("All models"))
                .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
                .join("\n");
            insta::assert_snapshot!(rows, @r"
            › 1. codex-auto-fast Test model
            2. All models (current) Choose a specific model (current: other)
            ");
        }
        pane.handle_key_event(KeyCode::Enter.into());
        assert!(pane.no_modal_or_popup_active());
        let AppEvent::SelectModel(model) = rx.try_recv().expect("selection event") else {
            panic!("expected a model selection");
        };
        assert_eq!(model, slug);
        assert!(rx.is_empty());
    }
}

#[test]
fn switching_models_resolves_effort_against_the_target_levels() {
    use crate::model_catalog::effort_for_model;
    use ReasoningEffortConfig as Effort;

    let mut target = ModelPreset::from(model_info_from_slug("target"));
    target.default_reasoning_effort = Effort::Medium;
    target.supported_reasoning_efforts = [Effort::Low, Effort::Medium]
        .into_iter()
        .map(|effort| ReasoningEffortPreset {
            effort,
            description: String::new(),
        })
        .collect();
    assert_eq!(
        effort_for_model(&target, Some(Effort::Low)),
        Some(Effort::Low)
    );
    assert_eq!(
        effort_for_model(&target, Some(Effort::Persistent)),
        Some(Effort::Medium)
    );
    assert_eq!(
        effort_for_model(&target, /*current*/ None),
        Some(Effort::Medium)
    );
    target.supported_reasoning_efforts.truncate(1);
    assert_eq!(
        effort_for_model(&target, Some(Effort::Medium)),
        Some(Effort::Low)
    );
    target.supported_reasoning_efforts.clear();
    assert_eq!(effort_for_model(&target, Some(Effort::Low)), None);
}
