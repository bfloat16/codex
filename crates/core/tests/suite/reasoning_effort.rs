use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ThreadSettingsOverrides;
use core_test_support::responses;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::sse;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;
use serde_json::json;

#[tokio::test]
async fn explicit_effort_and_model_switch_each_refresh_once() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let test = test_codex()
        .with_model("gpt-6.1-sol")
        .with_config(|config| config.model_reasoning_effort = Some(ReasoningEffort::High))
        .build_with_auto_env(&server)
        .await?;
    let mut expected = Vec::new();
    let mut model = "gpt-6.1-sol".to_string();
    let mut effort = ReasoningEffort::High;
    for (label, settings) in [
        ("baseline", None),
        (
            "reselect",
            Some(ThreadSettingsOverrides {
                effort: Some(Some(ReasoningEffort::High)),
                ..Default::default()
            }),
        ),
        ("unchanged", None),
        (
            "switch",
            Some(ThreadSettingsOverrides {
                model: Some("gpt-6.2-sol".into()),
                ..Default::default()
            }),
        ),
        (
            "change",
            Some(ThreadSettingsOverrides {
                effort: Some(Some(ReasoningEffort::Low)),
                ..Default::default()
            }),
        ),
        ("again", None),
    ] {
        if let Some(thread_settings) = settings {
            if let Some(next) = &thread_settings.model {
                model.clone_from(next);
            }
            if let Some(Some(next)) = &thread_settings.effort {
                effort.clone_from(next);
            }
            test.codex
                .submit(Op::ThreadSettings { thread_settings })
                .await?;
            expected.push(json!({"type":"configuration_update", "reasoning":{"effort":effort}}));
        }
        let response = responses::mount_sse_once(
            &server,
            sse(vec![
                ev_response_created(label),
                ev_assistant_message(&format!("msg-{label}"), "OK"),
                ev_completed(label),
            ]),
        )
        .await;
        test.submit_text_turn(label).await?;
        let request = response.single_request();
        assert_eq!(request.body_json()["model"], model, "{label}");
        assert_eq!(
            request.inputs_of_type("configuration_update"),
            expected,
            "{label}"
        );
    }
    Ok(())
}
