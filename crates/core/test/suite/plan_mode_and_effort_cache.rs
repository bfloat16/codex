use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::ModeKind;
use codex_protocol::config_types::Settings;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::user_input::UserInput;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::submit_thread_settings;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::json;

fn collaboration_mode(
    mode: ModeKind,
    model: &str,
    instructions: Option<&str>,
) -> CollaborationMode {
    CollaborationMode {
        mode,
        settings: Settings {
            model: model.to_string(),
            reasoning_effort: None,
            developer_instructions: instructions.map(str::to_string),
        },
    }
}

fn collaboration_mode_developer_texts(
    request: &core_test_support::responses::ResponsesRequest,
) -> Vec<String> {
    request
        .input()
        .into_iter()
        .filter(|item| item.get("role").and_then(|v| v.as_str()) == Some("developer"))
        .flat_map(|item| {
            item.get("content")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|part| {
            part.get("text")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .filter(|text| text.contains("<collaboration_mode>"))
        .collect()
}

fn configuration_update_efforts(
    request: &core_test_support::responses::ResponsesRequest,
) -> Vec<String> {
    request
        .input()
        .into_iter()
        .filter(|item| item.get("type").and_then(|v| v.as_str()) == Some("configuration_update"))
        .filter_map(|item| {
            item.get("reasoning")
                .and_then(|r| r.get("effort"))
                .and_then(|e| e.as_str())
                .map(str::to_string)
        })
        .collect()
}

async fn submit_text_turn(test: &TestCodex, text: &str) -> Result<()> {
    test.submit_text_turn(text).await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_mode_clean_session_toggle_roundtrip_emits_no_exit_notice() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let test = test_codex()
        .with_config(|config| {
            config.include_collaboration_mode_instructions = true;
            config
                .permissions
                .approval_policy
                .set(codex_protocol::protocol::AskForApproval::Never)
                .expect("set approval policy");
        })
        .build_with_auto_env(&server)
        .await?;
    let model = test
        .config
        .model
        .clone()
        .unwrap_or_else(|| "gpt-5.2".to_string());

    // Toggle Default -> Plan -> Default before Turn 1 in a clean session.
    submit_thread_settings(
        &test.codex,
        ThreadSettingsOverrides {
            collaboration_mode: Some(collaboration_mode(
                ModeKind::Plan,
                &model,
                Some("PLAN_INSTRUCTIONS"),
            )),
            ..Default::default()
        },
    )
    .await?;

    submit_thread_settings(
        &test.codex,
        ThreadSettingsOverrides {
            collaboration_mode: Some(collaboration_mode(ModeKind::Default, &model, None)),
            ..Default::default()
        },
    )
    .await?;

    let mock = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-1"),
            ev_assistant_message("msg-1", "ok"),
            ev_completed("resp-1"),
        ]),
    )
    .await;

    submit_text_turn(&test, "hello").await?;
    let req = mock.single_request();
    let collab_texts = collaboration_mode_developer_texts(&req);
    assert!(
        collab_texts
            .iter()
            .all(|t| !t.contains("PLAN_INSTRUCTIONS") && !t.contains("exited plan mode")),
        "toggling Plan -> Default before Turn 1 must not inject Plan or exit notice: {collab_texts:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_mode_idle_with_history_emits_incremental_diffs_and_no_diff_on_roundtrip() -> Result<()>
{
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let test = test_codex()
        .with_config(|config| {
            config.include_collaboration_mode_instructions = true;
            config
                .permissions
                .approval_policy
                .set(codex_protocol::protocol::AskForApproval::Never)
                .expect("set approval policy");
        })
        .build_with_auto_env(&server)
        .await?;
    let model = test
        .config
        .model
        .clone()
        .unwrap_or_else(|| "gpt-5.2".to_string());

    // Turn 1 in Default mode.
    let m1 = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-1"),
            ev_assistant_message("msg-1", "turn 1"),
            ev_completed("resp-1"),
        ]),
    )
    .await;
    submit_text_turn(&test, "turn one").await?;
    let req1_collab_count = collaboration_mode_developer_texts(&m1.single_request()).len();

    // Idle toggle Default -> Plan -> Default before Turn 2: must emit ZERO new diff.
    submit_thread_settings(
        &test.codex,
        ThreadSettingsOverrides {
            collaboration_mode: Some(collaboration_mode(
                ModeKind::Plan,
                &model,
                Some("PLAN_IDLE_ROUNDTRIP"),
            )),
            ..Default::default()
        },
    )
    .await?;
    submit_thread_settings(
        &test.codex,
        ThreadSettingsOverrides {
            collaboration_mode: Some(collaboration_mode(ModeKind::Default, &model, None)),
            ..Default::default()
        },
    )
    .await?;

    let m2 = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-2"),
            ev_assistant_message("msg-2", "turn 2"),
            ev_completed("resp-2"),
        ]),
    )
    .await;
    submit_text_turn(&test, "turn two").await?;
    assert_eq!(
        collaboration_mode_developer_texts(&m2.single_request()).len(),
        req1_collab_count,
        "Default -> Plan -> Default while idle must not emit a redundant collaboration_mode diff"
    );

    // Idle switch Default -> Plan for Turn 3.
    submit_thread_settings(
        &test.codex,
        ThreadSettingsOverrides {
            collaboration_mode: Some(collaboration_mode(
                ModeKind::Plan,
                &model,
                Some("PLAN_ACTIVE_NOW"),
            )),
            ..Default::default()
        },
    )
    .await?;

    let m3 = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-3"),
            ev_assistant_message("msg-3", "planned"),
            ev_completed("resp-3"),
        ]),
    )
    .await;
    submit_text_turn(&test, "turn three").await?;
    let req3_texts = collaboration_mode_developer_texts(&m3.single_request());
    assert!(
        req3_texts
            .last()
            .is_some_and(|t| t.contains("PLAN_ACTIVE_NOW")),
        "entering Plan Mode while idle must incrementally append Plan instructions: {req3_texts:?}"
    );

    // Idle exit Plan -> Default for Turn 4 (with empty default instructions -> exit notice).
    submit_thread_settings(
        &test.codex,
        ThreadSettingsOverrides {
            collaboration_mode: Some(collaboration_mode(ModeKind::Default, &model, None)),
            ..Default::default()
        },
    )
    .await?;

    let m4 = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-4"),
            ev_assistant_message("msg-4", "executing"),
            ev_completed("resp-4"),
        ]),
    )
    .await;
    submit_text_turn(&test, "turn four").await?;
    let req4_texts = collaboration_mode_developer_texts(&m4.single_request());
    assert!(
        req4_texts.len() > req3_texts.len(),
        "exiting Plan Mode while idle must append an exit diff: {req4_texts:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plan_mode_mid_turn_switch_takes_effect_on_next_sampling_step() -> Result<()> {
    skip_if_no_network!(Ok(()));

    use codex_core::StartThreadOptions;
    use codex_protocol::dynamic_tools::DynamicToolCallOutputContentItem;
    use codex_protocol::dynamic_tools::DynamicToolFunctionSpec;
    use codex_protocol::dynamic_tools::DynamicToolResponse;
    use codex_protocol::dynamic_tools::DynamicToolSpec;
    use codex_protocol::protocol::Op;

    let server = start_mock_server().await;
    let base_test = test_codex()
        .with_config(|config| {
            config.include_collaboration_mode_instructions = true;
        })
        .build_with_auto_env(&server)
        .await?;
    let dynamic_tool = DynamicToolSpec::Function(DynamicToolFunctionSpec {
        name: "pause_tool".to_string(),
        description: "Deterministic pause point for mid-turn mode switch.".to_string(),
        input_schema: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false,
        }),
        defer_loading: false,
    });
    let new_thread = base_test
        .thread_manager
        .start_thread(StartThreadOptions {
            dynamic_tools: vec![dynamic_tool],
            ..StartThreadOptions::new(base_test.config.clone())
        })
        .await?;
    let mut test = base_test;
    test.codex = new_thread.thread;
    test.session_configured = new_thread.session_configured;
    let model = test.session_configured.model.clone();

    let _m1 = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-1"),
            ev_function_call("call-1", "pause_tool", "{}"),
            ev_completed("resp-1"),
        ]),
    )
    .await;
    let m2 = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-2"),
            ev_assistant_message("msg-2", "switched to plan mid-turn"),
            ev_completed("resp-2"),
        ]),
    )
    .await;

    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "run tool then continue".to_string(),
            text_elements: Vec::new(),
        }]))
        .await?;

    // Pause deterministically mid-turn while the tool call is waiting for its response,
    // switch to Plan Mode, wait for ThreadSettingsApplied, then finish the tool call.
    let EventMsg::DynamicToolCallRequest(request) = wait_for_event(&test.codex, |ev| {
        matches!(ev, EventMsg::DynamicToolCallRequest(_))
    })
    .await
    else {
        unreachable!("event guard guarantees DynamicToolCallRequest");
    };
    submit_thread_settings(
        &test.codex,
        ThreadSettingsOverrides {
            collaboration_mode: Some(collaboration_mode(
                ModeKind::Plan,
                &model,
                Some("MID_TURN_PLAN_MODE"),
            )),
            ..Default::default()
        },
    )
    .await?;
    test.codex
        .submit(Op::DynamicToolResponse {
            id: request.call_id,
            response: DynamicToolResponse {
                content_items: vec![DynamicToolCallOutputContentItem::InputText {
                    text: "paused ok".to_string(),
                }],
                success: true,
            },
        })
        .await?;

    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;

    let req2 = m2.single_request();
    let req2_texts = collaboration_mode_developer_texts(&req2);
    assert!(
        req2_texts
            .iter()
            .any(|text| text.contains("MID_TURN_PLAN_MODE")),
        "mid-turn Plan Mode switch must appear on the next sampling step of the same turn: {req2_texts:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reasoning_effort_switch_preserves_request_baseline_and_appends_configuration_update()
-> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    // Use gpt-6.2-sol (bundled in models.json with supports_reasoning_effort_updates: true).
    let test = test_codex()
        .with_model("gpt-6.2-sol")
        .with_config(|config| {
            config.model_reasoning_effort = Some(ReasoningEffort::Low);
        })
        .build_with_auto_env(&server)
        .await?;

    // Turn 1: establishes "low" baseline with NO redundant configuration_update.
    let m1 = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-1"),
            ev_assistant_message("msg-1", "low baseline"),
            ev_completed("resp-1"),
        ]),
    )
    .await;
    submit_text_turn(&test, "first turn").await?;
    let req1 = m1.single_request();
    assert_eq!(req1.body_json()["reasoning"]["effort"], json!("low"));
    assert_eq!(
        configuration_update_efforts(&req1),
        Vec::<String>::new(),
        "first request on a new thread must establish baseline without configuration_update"
    );

    // Switch reasoning effort to High before Turn 2.
    submit_thread_settings(
        &test.codex,
        ThreadSettingsOverrides {
            effort: Some(Some(ReasoningEffort::High)),
            ..Default::default()
        },
    )
    .await?;

    let m2 = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-2"),
            ev_assistant_message("msg-2", "high override"),
            ev_completed("resp-2"),
        ]),
    )
    .await;
    submit_text_turn(&test, "second turn").await?;
    let req2 = m2.single_request();
    assert_eq!(
        req2.body_json()["reasoning"]["effort"],
        json!("low"),
        "request-level reasoning.effort must remain pinned to the initial baseline for prompt cache"
    );
    assert_eq!(
        configuration_update_efforts(&req2),
        vec!["high".to_string()],
        "effort switch must be communicated via incremental configuration_update item"
    );

    // Turn 3 with unchanged High effort: still pinned to "low", no duplicate configuration_update.
    let m3 = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-3"),
            ev_assistant_message("msg-3", "still high"),
            ev_completed("resp-3"),
        ]),
    )
    .await;
    submit_text_turn(&test, "third turn").await?;
    let req3 = m3.single_request();
    assert_eq!(req3.body_json()["reasoning"]["effort"], json!("low"));
    assert_eq!(
        configuration_update_efforts(&req3),
        vec!["high".to_string()]
    );
    Ok(())
}
