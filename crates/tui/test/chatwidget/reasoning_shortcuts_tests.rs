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
