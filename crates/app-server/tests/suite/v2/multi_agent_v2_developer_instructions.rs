use anyhow::Result;
use app_test_support::MockResponsesConfig;
use app_test_support::TestAppServer;
use app_test_support::write_model_catalog;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ThreadStartParams;
use codex_app_server_protocol::ThreadStartResponse;
use codex_app_server_protocol::TurnStartParams;
use codex_app_server_protocol::TurnStartResponse;
use codex_app_server_protocol::UserInput;
use core_test_support::responses;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::time::Duration;
use tempfile::TempDir;
use test_case::test_case;
use tokio::time::timeout;

#[cfg(windows)]
const READ_TIMEOUT: Duration = Duration::from_secs(25);
#[cfg(not(windows))]
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const NAMESPACE: &str = "collaboration";
const PARENT_INSTRUCTIONS: &str = "parent-only developer instructions";
const CHILD_INSTRUCTIONS: &str = "child-only developer instructions";
const ROLE_INSTRUCTIONS: &str = "configured role developer instructions";

/// V2 fork modes, roles, and unset/blank overrides expose their agreed instruction precedence.
#[test_case("no history"; "no history")]
#[test_case("full history"; "full history")]
#[test_case("bounded history"; "bounded history")]
#[test_case("configured role without instructions"; "configured role without instructions")]
#[test_case("unset override"; "unset override")]
#[test_case("blank override"; "blank override")]
#[test_case("parent has no instructions"; "parent has no instructions")]
#[test_case("explicit configured role"; "explicit configured role")]
#[test_case("implicit configured default"; "implicit configured default")]
#[test_case("bounded implicit configured default"; "bounded implicit configured default")]
#[tokio::test]
async fn spawned_subagents_apply_configured_developer_instruction_precedence(
    case: &str,
) -> Result<()> {
    let fork_turns = match case {
        "bounded history" | "bounded implicit configured default" => Some("1"),
        "no history" | "explicit configured role" | "implicit configured default" => Some("none"),
        _ => None,
    };
    let agent_type = match case {
        "configured role without instructions"
        | "explicit configured role"
        | "full history configured role" => Some("custom"),
        _ => None,
    };
    let configured_override = match case {
        "unset override"
        | "full history configured role"
        | "configured role without instructions"
        | "bounded implicit configured default" => None,
        "blank override" => Some("   "),
        "full history" => Some("  child-only developer instructions  "),
        _ => Some(CHILD_INSTRUCTIONS),
    };
    let parent = if case == "parent has no instructions" {
        None
    } else {
        Some(PARENT_INSTRUCTIONS)
    };
    let configured_roles = matches!(
        case,
        "configured role without instructions"
            | "explicit configured role"
            | "full history configured role"
            | "implicit configured default"
            | "bounded implicit configured default"
            | "full fork skips default role"
    );
    let role_has_instructions = matches!(
        case,
        "explicit configured role"
            | "full history configured role"
            | "implicit configured default"
            | "bounded implicit configured default"
            | "full fork skips default role"
    );
    let expected = match case {
        "unset override" | "configured role without instructions" => Some(PARENT_INSTRUCTIONS),
        "blank override" => None,
        "explicit configured role"
        | "full history configured role"
        | "implicit configured default"
        | "bounded implicit configured default" => Some(ROLE_INSTRUCTIONS),
        _ => Some(CHILD_INSTRUCTIONS),
    };
    const PARENT_PROMPT: &str = "spawn the instruction override worker";
    const CHILD_PROMPT: &str = "perform the instruction override task";
    const SPAWN_CALL_ID: &str = "spawn-instruction-override-worker";

    let server = responses::start_mock_server().await;
    let mut spawn_args = json!({"message": CHILD_PROMPT, "task_name": "worker"});
    if let Some(fork_turns) = fork_turns {
        spawn_args["fork_turns"] = json!(fork_turns);
    }
    if let Some(agent_type) = agent_type {
        spawn_args["agent_type"] = json!(agent_type);
    }
    let parent_request = responses::mount_sse_once_match(
        &server,
        |request: &wiremock::Request| {
            String::from_utf8_lossy(&request.body).contains(PARENT_PROMPT)
        },
        responses::sse(vec![
            responses::ev_response_created("parent-spawn"),
            responses::ev_function_call_with_namespace(
                SPAWN_CALL_ID,
                NAMESPACE,
                "spawn_agent",
                &serde_json::to_string(&spawn_args)?,
            ),
            responses::ev_completed("parent-spawn"),
        ]),
    )
    .await;
    let child_request = responses::mount_sse_once_match(
        &server,
        |request: &wiremock::Request| {
            let body = String::from_utf8_lossy(&request.body);
            body.contains(CHILD_PROMPT) && !body.contains(SPAWN_CALL_ID)
        },
        responses::sse(vec![
            responses::ev_response_created("child-work"),
            responses::ev_assistant_message("child-message", "child complete"),
            responses::ev_completed("child-work"),
        ]),
    )
    .await;
    responses::mount_sse_once_match(
        &server,
        |request: &wiremock::Request| {
            String::from_utf8_lossy(&request.body).contains(SPAWN_CALL_ID)
        },
        responses::sse(vec![
            responses::ev_response_created("parent-complete"),
            responses::ev_assistant_message("parent-message", "parent complete"),
            responses::ev_completed("parent-complete"),
        ]),
    )
    .await;

    let mut feature_config = "[features.multi_agent_v2]\nenabled = true".to_string();
    if let Some(configured_override) = configured_override {
        feature_config.push_str(&format!(
            "\nsubagent_developer_instructions = {configured_override:?}"
        ));
    }
    if configured_roles {
        feature_config.push_str(
                "\n\n[agents.custom]\ndescription = \"configured role\"\nconfig_file = \"./config.toml\"\n\n[agents.default]\ndescription = \"configured default role\"\nconfig_file = \"./config.toml\"",
            );
    }
    let codex_home = TempDir::new()?;
    let configured_model = if case == "full history configured role" {
        "gpt-5.5"
    } else {
        "gpt-6.3-astra"
    };
    let mut config = MockResponsesConfig::new(&server.uri()).with_model(configured_model);
    if role_has_instructions {
        config =
            config.with_root_config(&format!("developer_instructions = {ROLE_INSTRUCTIONS:?}"));
    }
    config
        .with_extra_config(&feature_config)
        .write(codex_home.path())?;
    write_model_catalog(codex_home.path())?;
    let mut app_server = TestAppServer::builder()
        .with_codex_home(codex_home.path())
        .build_initialized()
        .await?;
    let ThreadStartResponse { thread, .. } = app_server
        .start_thread(ThreadStartParams {
            model: Some("gpt-6.3-astra".to_string()),
            developer_instructions: parent.map(str::to_string),
            ..Default::default()
        })
        .await?;
    let _: TurnStartResponse = app_server
        .request(|request_id| ClientRequest::TurnStart {
            request_id,
            params: TurnStartParams {
                thread_id: thread.id.clone(),
                input: vec![UserInput::Text {
                    text: PARENT_PROMPT.to_string(),
                    text_elements: Vec::new(),
                }],
                ..Default::default()
            },
        })
        .await?;
    let child_request = timeout(READ_TIMEOUT, async {
        loop {
            if let Some(request) = child_request
                .requests()
                .into_iter()
                .find(|request| !request.inputs_of_type("agent_message").is_empty())
            {
                break request;
            }
            tokio::task::yield_now().await;
        }
    })
    .await?;

    let parent_texts = parent_request
        .single_request()
        .message_input_texts("developer");
    if let Some(parent) = parent {
        assert!(
            parent_texts.iter().any(|text| text == parent),
            "{case}: parent developer instructions unexpectedly changed: {parent_texts:?}"
        );
    }
    let child_texts = child_request.message_input_texts("developer");
    if case == "full history configured role" {
        assert_eq!(child_request.body_json()["model"], json!("gpt-5.5"));
        assert!(
            child_request.body_contains_text(PARENT_PROMPT),
            "the child should inherit the parent's conversation history"
        );
        assert!(
            child_texts
                .iter()
                .any(|text| text.contains("<model_switch>")),
            "the child should preserve the parent's model context"
        );
    }
    let instruction_texts = child_texts
        .iter()
        .map(String::as_str)
        .filter(|text| {
            matches!(
                *text,
                PARENT_INSTRUCTIONS | CHILD_INSTRUCTIONS | ROLE_INSTRUCTIONS
            )
        })
        .collect::<Vec<_>>();
    let expected_instruction_texts = match expected {
        Some(instructions) => vec![instructions],
        None => Vec::new(),
    };
    assert_eq!(
        instruction_texts, expected_instruction_texts,
        "{case}: child received unexpected developer instructions"
    );
    assert!(
        child_texts.iter().all(|text| !text.is_empty()),
        "{case}: an empty developer fragment reached the model: {child_texts:?}"
    );

    Ok(())
}
