use anyhow::Result;
use codex_core::StartThreadOptions;
use codex_core::TurnInputRequest;
use codex_protocol::items::AgentMessageContent;
use codex_protocol::items::AgentMessageDelivery;
use codex_protocol::items::AgentMessageItem;
use codex_protocol::items::TurnItem;
use codex_protocol::models::MessagePhase;
use codex_protocol::openai_models::ToolMode;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::SubAgentSource;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputOutcome;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_protocol::user_input::UserInput;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::json;
use test_case::test_case;

#[test_case(SessionSource::Exec, None, false; "root_without_opt_in")]
#[test_case(SessionSource::Exec, Some("send_message_to_user_async"), true; "root_with_freeform_tool")]
#[test_case(SessionSource::SubAgent(SubAgentSource::Other("test".to_string())), Some("send_message_to_user_async"), false; "subagent_with_freeform_tool")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn freeform_async_message_requires_root_and_exact_catalog_opt_in(
    session_source: SessionSource,
    catalog_tool: Option<&'static str>,
    expected: bool,
) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let responses = mount_sse_once(
        &server,
        sse(vec![ev_response_created("resp-1"), ev_completed("resp-1")]),
    )
    .await;
    let test = test_codex()
        .with_model_info_override("gpt-6-sol", move |model| {
            model.use_responses_lite = false;
            model.tool_mode = Some(ToolMode::CodeModeOnly);
            model.experimental_supported_tools =
                catalog_tool.map(str::to_string).into_iter().collect();
        })
        .build_with_auto_env(&server)
        .await?;
    let thread = test
        .thread_manager
        .start_thread(StartThreadOptions {
            session_source: Some(session_source),
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?
        .thread;
    thread
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "Report progress.".to_string(),
            text_elements: Vec::new(),
        }]))
        .await?;
    wait_for_event(&thread, |event| matches!(event, EventMsg::TurnComplete(_))).await;

    let body = responses.single_request().body_json();
    let tools = body["tools"].as_array().expect("request tools");
    assert_eq!(
        tools
            .iter()
            .any(|tool| tool["name"] == "send_message_to_user_async"),
        expected,
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn freeform_async_message_emits_an_item_without_ending_the_turn() -> Result<()> {
    skip_if_no_network!(Ok(()));

    const CALL_ID: &str = "freeform-message";
    const MESSAGE: &str = "I found a blocker that changes the plan.";
    let server = start_mock_server().await;
    let responses = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call_with_namespace(
                    CALL_ID,
                    "functions",
                    "send_message_to_user_async",
                    &json!({ "message": format!("  {MESSAGE}  ") }).to_string(),
                ),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_function_call_with_namespace(
                    "blank-message",
                    "functions",
                    "send_message_to_user_async",
                    &json!({ "message": "  " }).to_string(),
                ),
                ev_completed("resp-2"),
            ]),
            sse(vec![
                ev_response_created("resp-3"),
                ev_assistant_message("final-message", "Finished."),
                ev_completed("resp-3"),
            ]),
        ],
    )
    .await;
    let test = test_codex()
        .with_model_info_override("gpt-6-sol", |model| {
            model.use_responses_lite = false;
            model.tool_mode = Some(ToolMode::CodeModeOnly);
            model
                .experimental_supported_tools
                .push("send_message_to_user_async".to_string());
        })
        .build_with_auto_env(&server)
        .await?;
    test.codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "Keep me updated.".to_string(),
            text_elements: Vec::new(),
        }]))
        .await?;

    let started = wait_for_event_match(test.codex.as_ref(), |event| match event {
        EventMsg::ItemStarted(event) if event.item.id() == CALL_ID => Some(event.item.clone()),
        _ => None,
    })
    .await;
    let completed = wait_for_event_match(test.codex.as_ref(), |event| match event {
        EventMsg::ItemCompleted(event) if event.item.id() == CALL_ID => Some(event.item.clone()),
        _ => None,
    })
    .await;
    let expected = serde_json::to_value(TurnItem::AgentMessage(AgentMessageItem {
        id: CALL_ID.to_string(),
        content: vec![AgentMessageContent::Text {
            text: MESSAGE.to_string(),
        }],
        phase: Some(MessagePhase::FinalAnswer),
        delivery: Some(AgentMessageDelivery::Async),
    }))?;
    assert_eq!(serde_json::to_value(started)?, expected);
    assert_eq!(serde_json::to_value(completed)?, expected);
    wait_for_event(test.codex.as_ref(), |event| {
        let item = match event {
            EventMsg::ItemStarted(event) => Some(&event.item),
            EventMsg::ItemCompleted(event) => Some(&event.item),
            _ => None,
        };
        assert!(!matches!(item, Some(TurnItem::AgentMessage(message)) if message.delivery == Some(AgentMessageDelivery::Async)));
        matches!(event, EventMsg::TurnComplete(_))
    }).await;

    let requests = responses.requests();
    assert_eq!(requests.len(), 3);
    let body = requests[0].body_json();
    let tools = body["tools"].as_array().expect("request tools");
    let freeform_tool = tools
        .iter()
        .find(|tool| tool["name"] == "send_message_to_user_async")
        .expect("freeform tool is directly available");
    assert_eq!(freeform_tool["parameters"]["required"], json!(["message"]));
    assert_eq!(
        requests[1].function_call_output_text(CALL_ID),
        Some(r#"{"accepted":true}"#.to_string())
    );
    assert_eq!(
        requests[2].function_call_output_text("blank-message"),
        Some("message must not be empty".to_string())
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_scope_decision_uses_the_dialog_even_with_async_messaging_in_the_catalog() -> Result<()>
{
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;
    let question = "The affected packages passed. Run the entire workspace test suite too?";
    let args = json!({"questions":[{
        "header":"Tests", "question":question,
        "options":[{"label":"Run all"},{"label":"Keep focused"}]
    }]});
    let first = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("r1"),
            ev_function_call_with_namespace(
                "ask-scope",
                "functions",
                "ask_user_question",
                &args.to_string(),
            ),
            ev_completed("r1"),
        ]),
    )
    .await;
    let follow_up = mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("r2"),
            ev_assistant_message("done", "Kept tests focused."),
            ev_completed("r2"),
        ]),
    )
    .await;
    let test = test_codex()
        .with_model_info_override("gpt-6.3-astra", |model| {
            model.use_responses_lite = false;
            model.experimental_supported_tools = vec!["send_message_to_user_async".into()];
        })
        .build_with_auto_env(&server)
        .await?;
    let thread = test
        .thread_manager
        .start_thread(StartThreadOptions {
            session_source: Some(SessionSource::Cli),
            ..StartThreadOptions::new(test.config.clone())
        })
        .await?
        .thread;
    thread
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "Test the change and confirm any broader testing with me.".into(),
            text_elements: Vec::new(),
        }]))
        .await?;
    let request = wait_for_event_match(&thread, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    let body = first.single_request().body_json();
    let routes: Vec<_> = body["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .filter(|name| matches!(*name, "ask_user_question" | "send_message_to_user_async"))
        .collect();
    assert_eq!(routes, ["ask_user_question"]);
    assert_eq!(request.questions[0].question, question);
    assert!(request.is_blocking);
    assert_eq!(request.auto_resolution_ms, None);
    assert!(follow_up.requests().is_empty());
    thread
        .submit(Op::UserInputAnswer {
            id: request.call_id,
            response: RequestUserInputResponse {
                answers: [(
                    question.to_string(),
                    RequestUserInputAnswer {
                        answers: vec!["Keep focused".into()],
                        notes: None,
                    },
                )]
                .into(),
                outcome: RequestUserInputOutcome::Submitted,
            },
        })
        .await?;
    wait_for_event(&thread, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    let answer = follow_up
        .single_request()
        .function_call_output_text("ask-scope")
        .expect("answer to the original question");
    assert!(answer.contains("Keep focused"), "{answer}");
    Ok(())
}
