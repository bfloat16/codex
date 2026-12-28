use crate::openai_models::ModelInfo;
use crate::openai_models::PersistentTurnBudget;
use crate::openai_models::ReasoningEffort;
use crate::openai_models::ReasoningEffortPreset;
use pretty_assertions::assert_eq;

fn model_with_efforts(
    default: Option<ReasoningEffort>,
    supported: Vec<ReasoningEffort>,
) -> ModelInfo {
    let mut info: ModelInfo = serde_json::from_value(serde_json::json!({
        "slug": "test-model",
        "display_name": "Test Model",
        "description": null,
        "supported_reasoning_levels": [],
        "shell_type": "shell_command",
        "visibility": "list",
        "supported_in_api": true,
        "priority": 1,
        "availability_nux": null,
        "upgrade": null,
        "support_verbosity": false,
        "default_verbosity": null,
        "apply_patch_tool_type": null,
        "truncation_policy": { "mode": "tokens", "limit": 10000 },
        "experimental_supported_tools": []
    }))
    .expect("valid test ModelInfo");
    info.default_reasoning_level = default;
    info.supported_reasoning_levels = supported
        .into_iter()
        .map(|effort| ReasoningEffortPreset {
            description: effort.to_string(),
            effort,
        })
        .collect();
    info
}

#[test]
fn resolve_reasoning_effort_maps_persistent_to_disabled() {
    let model = model_with_efforts(
        Some(ReasoningEffort::Low),
        vec![ReasoningEffort::Low, ReasoningEffort::Persistent],
    );
    assert_eq!(
        model.resolve_reasoning_effort(ReasoningEffort::Persistent),
        ReasoningEffort::Custom("disabled".to_string())
    );
}

#[test]
fn normalize_reasoning_effort_falls_back_when_persistent_not_supported() {
    let model = model_with_efforts(
        Some(ReasoningEffort::Medium),
        vec![
            ReasoningEffort::Low,
            ReasoningEffort::Medium,
            ReasoningEffort::High,
        ],
    );
    assert_eq!(
        model.normalize_reasoning_effort(ReasoningEffort::Persistent),
        ReasoningEffort::Medium
    );
    assert_eq!(
        model.normalize_reasoning_effort(ReasoningEffort::Ultra),
        ReasoningEffort::Medium
    );
    assert_eq!(
        model.normalize_reasoning_effort(ReasoningEffort::Max),
        ReasoningEffort::High
    );
    assert_eq!(
        model.normalize_reasoning_effort(ReasoningEffort::High),
        ReasoningEffort::High
    );
}

#[test]
fn normalize_reasoning_effort_keeps_persistent_when_supported() {
    let model = model_with_efforts(
        Some(ReasoningEffort::Low),
        vec![
            ReasoningEffort::Low,
            ReasoningEffort::High,
            ReasoningEffort::Persistent,
        ],
    );
    assert_eq!(
        model.normalize_reasoning_effort(ReasoningEffort::Persistent),
        ReasoningEffort::Persistent
    );
}

#[test]
fn normalize_reasoning_effort_falls_back_for_fallback_models_without_levels() {
    let model = model_with_efforts(Some(ReasoningEffort::Medium), Vec::new());
    assert_eq!(
        model.normalize_reasoning_effort(ReasoningEffort::Persistent),
        ReasoningEffort::Medium
    );
    assert_eq!(
        model.normalize_reasoning_effort(ReasoningEffort::Ultra),
        ReasoningEffort::Medium
    );
    assert_eq!(
        model.normalize_reasoning_effort(ReasoningEffort::High),
        ReasoningEffort::High
    );
}

#[test]
fn persistent_deadline_renewal_requires_positive_interval() {
    for (duration, interval, expected) in [
        (86_400, None, None),
        (86_400, Some(0), None),
        (86_400, Some(43_200), Some(43_200)),
    ] {
        let mut value = serde_json::json!({
            "instructions": "Be persistent.",
            "deadline_template": "The task deadline is {{ deadline }}.",
            "budget_seconds": duration,
        });
        if let Some(seconds) = interval {
            value["refresh_interval_seconds"] = seconds.into();
        }
        let budget: PersistentTurnBudget = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(budget.effective_refresh_interval_seconds(), expected);
        assert_eq!(serde_json::to_value(&budget).unwrap(), value);
        if interval.is_none() {
            value["refresh_interval_seconds"] = serde_json::Value::Null;
            assert_eq!(
                serde_json::from_value::<PersistentTurnBudget>(value).unwrap(),
                budget
            );
        }
    }
}
