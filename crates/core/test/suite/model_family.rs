use anyhow::Result;
use codex_core::CodexThreadSettingsOverrides;
use codex_core::ThreadRewindMode;
use codex_core::ThreadRewindRequest;
use codex_core::TurnInputRequest;
use codex_models_manager::test_support::repo_models_response;
use codex_protocol::protocol::EventMsg;
use codex_protocol::user_input::UserInput;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::sse_completed;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use test_case::test_case;

fn write_mixed_open_closed_catalog(home: &std::path::Path) {
    let mut catalog = repo_models_response().expect("reference models.json should parse");
    let template = catalog
        .models
        .first()
        .expect("reference catalog should contain at least one model")
        .clone();

    let mut closed_a = template.clone();
    closed_a.slug = "closed-a".to_string();
    closed_a.display_name = "Closed A".to_string();
    closed_a.open_source = false;

    let mut closed_b = template.clone();
    closed_b.slug = "closed-b".to_string();
    closed_b.display_name = "Closed B".to_string();
    closed_b.open_source = false;

    let mut open_a = template.clone();
    open_a.slug = "open-a".to_string();
    open_a.display_name = "Open A".to_string();
    open_a.open_source = true;

    let mut open_b = template;
    open_b.slug = "open-b".to_string();
    open_b.display_name = "Open B".to_string();
    open_b.open_source = true;

    catalog.models = vec![closed_a, closed_b, open_a, open_b];
    std::fs::write(
        home.join("models.json"),
        serde_json::to_string_pretty(&catalog).expect("serialize catalog"),
    )
    .expect("write CODEX_HOME/models.json");
}

#[test_case("closed-a", &["closed-b"], &["open-a", "open-b"], "closed-source")]
#[test_case("open-a", &["open-b"], &["closed-a", "closed-b"], "open-source")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn thread_locks_open_vs_closed_source_on_first_prompt_and_unlocks_on_full_rewind(
    first_model: &str,
    same_class: &[&str],
    other_class: &[&str],
    expected_label: &str,
) -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    let base_url = format!("{}/v1", server.uri());
    let test = test_codex()
        .with_pre_build_hook(move |home| {
            write_mixed_open_closed_catalog(home);
            std::fs::write(
                home.join("config.toml"),
                format!(
                    r#"
model_provider = "custom"
[model_providers.custom]
name = "Custom"
base_url = "{base_url}"
[model_providers.secondary]
name = "Secondary"
base_url = "{base_url}"
"#
                ),
            )
            .expect("provider config");
        })
        .with_config(|config| {
            config.model_provider = config.model_providers["custom"].clone();
        })
        .build_with_auto_env(&server)
        .await?;

    // Clean session: free to switch across open-source and closed-source models.
    for model in ["open-a", "closed-a", first_model] {
        test.codex
            .restore_thread_settings(CodexThreadSettingsOverrides {
                model: Some(model.to_string()),
                ..Default::default()
            })
            .await?;
        let config = test.codex.config_snapshot().await;
        assert_eq!(config.model.as_str(), model);
    }

    // Send Turn 1 -> activates model lock!
    let mock1 = mount_sse_once(&server, sse_completed("turn-1")).await;
    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "first prompt".to_string(),
            text_elements: Vec::new(),
        }]))
        .await?;
    let turn1_id = match wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await
    {
        EventMsg::TurnComplete(ev) => ev.turn_id,
        _ => unreachable!(),
    };
    assert_eq!(mock1.single_request().body_json()["model"], first_model);

    // Send Turn 2 so we can test partial vs full rewind.
    let _mock2 = mount_sse_once(&server, sse_completed("turn-2")).await;
    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "second prompt".to_string(),
            text_elements: Vec::new(),
        }]))
        .await?;
    let turn2_id = match wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await
    {
        EventMsg::TurnComplete(ev) => ev.turn_id,
        _ => unreachable!(),
    };

    // Same class is allowed; opposite class is rejected.
    for model in same_class {
        test.codex
            .restore_thread_settings(CodexThreadSettingsOverrides {
                model: Some((*model).to_string()),
                ..Default::default()
            })
            .await?;
    }
    for model in other_class {
        let error = test
            .codex
            .preview_thread_settings_overrides(CodexThreadSettingsOverrides {
                model: Some((*model).to_string()),
                ..Default::default()
            })
            .await
            .expect_err("opposite license class model must be rejected");
        assert!(
            error.to_string().contains(expected_label),
            "unexpected error: {error}"
        );
    }

    // Partial rewind (before Turn 2 -> Turn 1 still remains): lock MUST stay active.
    test.codex
        .rewind(ThreadRewindRequest {
            before_turn_id: turn2_id,
            mode: ThreadRewindMode::Conversation,
            feedback: None,
        })
        .await?;
    for model in other_class {
        test.codex
            .preview_thread_settings_overrides(CodexThreadSettingsOverrides {
                model: Some((*model).to_string()),
                ..Default::default()
            })
            .await
            .expect_err("partial rewind must keep the session model lock active");
    }

    // Full rewind (before Turn 1 -> clean session): lock MUST be cleared!
    test.codex
        .rewind(ThreadRewindRequest {
            before_turn_id: turn1_id,
            mode: ThreadRewindMode::Conversation,
            feedback: None,
        })
        .await?;
    for model in other_class {
        test.codex
            .restore_thread_settings(CodexThreadSettingsOverrides {
                model: Some((*model).to_string()),
                ..Default::default()
            })
            .await?;
        assert_eq!(test.codex.config_snapshot().await.model.as_str(), *model);
    }
    Ok(())
}
