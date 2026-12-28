use super::*;
use pretty_assertions::assert_eq;

#[test]
fn next_reasoning_effort_raises_from_default_anchor() {
    let choices = vec![
        ReasoningEffortConfig::Low,
        ReasoningEffortConfig::Medium,
        ReasoningEffortConfig::High,
        ReasoningEffortConfig::XHigh,
    ];

    assert_eq!(
        next_reasoning_effort(
            &choices,
            Some(ReasoningEffortConfig::Medium),
            ReasoningShortcutDirection::Raise,
        ),
        Some(ReasoningEffortConfig::High)
    );
}

#[test]
fn next_reasoning_effort_lowers_from_default_anchor() {
    let choices = vec![
        ReasoningEffortConfig::Low,
        ReasoningEffortConfig::Medium,
        ReasoningEffortConfig::High,
    ];

    assert_eq!(
        next_reasoning_effort(
            &choices,
            Some(ReasoningEffortConfig::Medium),
            ReasoningShortcutDirection::Lower,
        ),
        Some(ReasoningEffortConfig::Low)
    );
}

#[test]
fn next_reasoning_effort_does_not_infer_position_for_unsupported_current() {
    let choices = vec![ReasoningEffortConfig::Low, ReasoningEffortConfig::High];

    assert_eq!(
        (
            next_reasoning_effort(
                &choices,
                Some(ReasoningEffortConfig::Medium),
                ReasoningShortcutDirection::Raise,
            ),
            next_reasoning_effort(
                &choices,
                Some(ReasoningEffortConfig::Medium),
                ReasoningShortcutDirection::Lower,
            ),
        ),
        (None, None)
    );
}

#[test]
fn next_reasoning_effort_uses_advertised_order_for_custom_levels() {
    let custom_effort = ReasoningEffortConfig::Custom("future".to_string());
    let choices = vec![
        ReasoningEffortConfig::High,
        ReasoningEffortConfig::Low,
        custom_effort.clone(),
    ];

    assert_eq!(
        (
            next_reasoning_effort(
                &choices,
                Some(ReasoningEffortConfig::High),
                ReasoningShortcutDirection::Raise,
            ),
            next_reasoning_effort(
                &choices,
                Some(custom_effort),
                ReasoningShortcutDirection::Lower,
            ),
        ),
        (
            Some(ReasoningEffortConfig::Low),
            Some(ReasoningEffortConfig::Low),
        )
    );
}

#[test]
fn next_reasoning_effort_clamps_at_bounds() {
    let choices = vec![
        ReasoningEffortConfig::Low,
        ReasoningEffortConfig::Medium,
        ReasoningEffortConfig::High,
    ];

    assert_eq!(
        next_reasoning_effort(
            &choices,
            Some(ReasoningEffortConfig::Low),
            ReasoningShortcutDirection::Lower,
        ),
        None
    );
    assert_eq!(
        next_reasoning_effort(
            &choices,
            Some(ReasoningEffortConfig::High),
            ReasoningShortcutDirection::Raise,
        ),
        None
    );
}

#[test]
fn next_reasoning_effort_single_option_is_noop() {
    let choices = vec![ReasoningEffortConfig::High];

    assert_eq!(
        next_reasoning_effort(
            &choices,
            Some(ReasoningEffortConfig::High),
            ReasoningShortcutDirection::Raise,
        ),
        None
    );
    assert_eq!(
        next_reasoning_effort(
            &choices,
            Some(ReasoningEffortConfig::High),
            ReasoningShortcutDirection::Lower,
        ),
        None
    );
}

#[test]
fn reasoning_choices_excludes_persistent_from_shortcut_scale() {
    use codex_protocol::openai_models::ReasoningEffortPreset;

    let preset = ModelPreset {
        id: "gpt-6.3-astra".to_string(),
        model: "gpt-6.3-astra".to_string(),
        display_name: "GPT-6.3-Astra".to_string(),
        description: String::new(),
        model_specialty: None,
        default_reasoning_effort: ReasoningEffortConfig::Low,
        supported_reasoning_efforts: vec![
            ReasoningEffortPreset {
                effort: ReasoningEffortConfig::Low,
                description: String::new(),
            },
            ReasoningEffortPreset {
                effort: ReasoningEffortConfig::Medium,
                description: String::new(),
            },
            ReasoningEffortPreset {
                effort: ReasoningEffortConfig::High,
                description: String::new(),
            },
            ReasoningEffortPreset {
                effort: ReasoningEffortConfig::XHigh,
                description: String::new(),
            },
            ReasoningEffortPreset {
                effort: ReasoningEffortConfig::Max,
                description: String::new(),
            },
            ReasoningEffortPreset {
                effort: ReasoningEffortConfig::Ultra,
                description: String::new(),
            },
            ReasoningEffortPreset {
                effort: ReasoningEffortConfig::Persistent,
                description: String::new(),
            },
        ],
        supports_personality: false,
        is_default: true,
        upgrade: None,
        show_in_picker: true,
        availability_nux: None,
        supported_in_api: true,
        open_source: false,
        input_modalities: Vec::new(),
        additional_speed_tiers: Vec::new(),
        service_tiers: Vec::new(),
        default_service_tier: None,
    };

    let choices = reasoning_choices(&preset);
    assert_eq!(
        choices,
        vec![
            ReasoningEffortConfig::Low,
            ReasoningEffortConfig::Medium,
            ReasoningEffortConfig::High,
            ReasoningEffortConfig::XHigh,
            ReasoningEffortConfig::Max,
            ReasoningEffortConfig::Ultra,
        ]
    );
    assert_eq!(
        next_reasoning_effort(
            &choices,
            Some(ReasoningEffortConfig::XHigh),
            ReasoningShortcutDirection::Raise,
        ),
        Some(ReasoningEffortConfig::Max)
    );
}
