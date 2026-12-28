#![allow(clippy::unwrap_used)]

use codex_core::TurnInputRequest;
use core_test_support::test_codex::local_selections;
use std::collections::HashMap;

use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::ModeKind;
use codex_protocol::config_types::Settings;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputOutcome;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_protocol::user_input::UserInput;
use core_test_support::TempDirExt;
use core_test_support::responses;
use core_test_support::responses::ResponsesRequest;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_completed_with_tokens;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::test_codex::turn_permission_fields;
use core_test_support::wait_for_event;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tokio::time::Duration;
use tokio::time::timeout;

fn call_output_content_and_success(
    req: &ResponsesRequest,
    call_id: &str,
) -> (String, Option<bool>) {
    let raw = req.function_call_output(call_id);
    assert_eq!(
        raw.get("call_id").and_then(Value::as_str),
        Some(call_id),
        "mismatched call_id in function_call_output"
    );
    let (content_opt, success) = req
        .function_call_output_content_and_success(call_id)
        .expect("function_call_output present");
    let content = content_opt.expect("function_call_output content present");
    (content, success)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_user_question_round_trip_in_plan_mode() -> anyhow::Result<()> {
    ask_user_question_round_trip_for_mode(ModeKind::Plan).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_user_question_round_trip_in_default_mode() -> anyhow::Result<()> {
    ask_user_question_round_trip_for_mode(ModeKind::Default).await
}

async fn ask_user_question_round_trip_for_mode(mode: ModeKind) -> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let TestCodex {
        codex,
        cwd,
        session_configured,
        ..
    } = test_codex().build(&server).await?;

    let call_id = "ask-user-question-call";
    let request_args = json!({
        "questions": [
            {
                "header": "Database",
                "question": "Which database should we use?",
                "multiSelect": false,
                "options": [
                    {
                        "label": "PostgreSQL (Recommended)",
                        "description": "Strong relational guarantees.",
                        "preview": "```sql\nCREATE TABLE users(id INT);\n```"
                    },
                    {
                        "label": "SQLite",
                        "description": "Single-file local DB."
                    }
                ]
            },
            {
                "header": "Features",
                "question": "Which features do you want?",
                "multiSelect": true,
                "options": [
                    { "label": "Auth", "description": "Session authentication." },
                    { "label": "Audit", "description": "Audit logs." }
                ]
            }
        ]
    })
    .to_string();

    let first_response = sse(vec![
        ev_response_created("resp-1"),
        ev_function_call(call_id, "ask_user_question", &request_args),
        ev_rate_limits(),
        ev_completed("resp-1"),
    ]);
    responses::mount_sse_once(&server, first_response).await;

    let second_response = sse(vec![
        ev_assistant_message("msg-1", "thanks"),
        ev_completed("resp-2"),
    ]);
    let second_mock = responses::mount_sse_once(&server, second_response).await;

    let (sandbox_policy, permission_profile) =
        turn_permission_fields(PermissionProfile::Disabled, cwd.path());

    codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "please ask".into(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                environments: Some(local_selections(cwd.abs())),
                approval_policy: Some(AskForApproval::Never),
                sandbox_policy: Some(sandbox_policy),
                permission_profile,
                collaboration_mode: Some(CollaborationMode {
                    mode,
                    settings: Settings {
                        model: session_configured.model.clone(),
                        reasoning_effort: None,
                        developer_instructions: None,
                    },
                }),
                ..Default::default()
            }),
        )
        .await?;

    let request = wait_for_event_match(&codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    assert_eq!(request.call_id, call_id);
    assert_eq!(request.questions.len(), 2);
    assert!(request.is_blocking);
    assert_eq!(request.is_plan_mode, mode == ModeKind::Plan);
    assert_eq!(request.auto_resolution_ms, None);
    assert!(!request.questions[0].is_other);
    assert!(request.questions[1].multi_select);
    assert!(request.questions[1].is_other);

    assert!(
        timeout(Duration::from_millis(200), async {
            loop {
                let event = codex
                    .next_event()
                    .await
                    .expect("event stream should stay open");
                if matches!(event.msg, EventMsg::TokenCount(_)) {
                    return;
                }
            }
        })
        .await
        .is_err(),
        "TokenCount should wait until ask_user_question resolves"
    );

    let mut answers = HashMap::new();
    answers.insert(
        "Which database should we use?".to_string(),
        RequestUserInputAnswer {
            answers: vec!["PostgreSQL (Recommended)".to_string()],
            notes: Some("Use pooling".to_string()),
        },
    );
    answers.insert(
        "Which features do you want?".to_string(),
        RequestUserInputAnswer {
            answers: vec!["Auth".to_string(), "Audit".to_string()],
            notes: None,
        },
    );
    codex
        .submit(Op::UserInputAnswer {
            id: request.call_id.clone(),
            response: RequestUserInputResponse {
                answers,
                outcome: RequestUserInputOutcome::Submitted,
            },
        })
        .await?;

    wait_for_event(&codex, |event| matches!(event, EventMsg::TokenCount(_))).await;
    wait_for_event(&codex, |event| matches!(event, EventMsg::TurnComplete(_))).await;

    let req = second_mock.single_request();
    let (output_text, _success) = call_output_content_and_success(&req, call_id);
    assert_eq!(
        output_text,
        "User has answered your questions: \"Which database should we use?\"=\"PostgreSQL (Recommended)\" selected preview:\n```sql\nCREATE TABLE users(id INT);\n``` user notes: Use pooling, \"Which features do you want?\"=\"Auth, Audit\". You can now continue with the user's answers in mind."
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_user_question_chat_about_this_and_skip_interview_keep_turn_running()
-> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));

    for (outcome, expected_phrase) in [
        (
            RequestUserInputOutcome::ChatAboutThis,
            "The user wants to clarify these questions.",
        ),
        (
            RequestUserInputOutcome::SkipInterview,
            "The user has indicated they have provided enough answers for the plan interview.",
        ),
    ] {
        let server = start_mock_server().await;
        let TestCodex {
            codex,
            cwd,
            session_configured,
            ..
        } = test_codex().build(&server).await?;

        let call_id = "ask-feedback-call";
        let request_args = json!({
            "questions": [{
                "header": "Scope",
                "question": "Include migration?",
                "multiSelect": false,
                "options": [
                    { "label": "Yes", "description": "Migrate existing rows." },
                    { "label": "No", "description": "Leave existing rows." }
                ]
            }]
        })
        .to_string();

        responses::mount_sse_once(
            &server,
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call(call_id, "ask_user_question", &request_args),
                ev_completed("resp-1"),
            ]),
        )
        .await;
        let second_mock = responses::mount_sse_once(
            &server,
            sse(vec![
                ev_assistant_message("msg-1", "Got it."),
                ev_completed("resp-2"),
            ]),
        )
        .await;

        let (sandbox_policy, permission_profile) =
            turn_permission_fields(PermissionProfile::Disabled, cwd.path());
        codex
            .start_or_steer_turn(
                TurnInputRequest::user_input(vec![UserInput::Text {
                    text: "plan this".into(),
                    text_elements: Vec::new(),
                }])
                .with_thread_settings(ThreadSettingsOverrides {
                    environments: Some(local_selections(cwd.abs())),
                    approval_policy: Some(AskForApproval::Never),
                    sandbox_policy: Some(sandbox_policy),
                    permission_profile,
                    collaboration_mode: Some(CollaborationMode {
                        mode: ModeKind::Plan,
                        settings: Settings {
                            model: session_configured.model.clone(),
                            reasoning_effort: None,
                            developer_instructions: None,
                        },
                    }),
                    ..Default::default()
                }),
            )
            .await?;

        let request = wait_for_event_match(&codex, |event| match event {
            EventMsg::RequestUserInput(request) => Some(request.clone()),
            _ => None,
        })
        .await;
        codex
            .submit(Op::UserInputAnswer {
                id: request.call_id,
                response: RequestUserInputResponse {
                    answers: HashMap::new(),
                    outcome,
                },
            })
            .await?;

        wait_for_event(&codex, |event| matches!(event, EventMsg::TurnComplete(_))).await;
        let req = second_mock.single_request();
        let (output_text, _success) = call_output_content_and_success(&req, call_id);
        assert!(output_text.contains(expected_phrase));
        assert!(output_text.contains("Include migration?"));
    }

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_user_question_parallel_calls_resolve_independently() -> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let TestCodex { codex, .. } = test_codex().build(&server).await?;

    let args_1 = json!({
        "questions": [{
            "header": "One",
            "question": "Question one?",
            "multiSelect": false,
            "options": [
                { "label": "A", "description": "Choice A" },
                { "label": "B", "description": "Choice B" }
            ]
        }]
    })
    .to_string();
    let args_2 = json!({
        "questions": [{
            "header": "Two",
            "question": "Question two?",
            "multiSelect": false,
            "options": [
                { "label": "X", "description": "Choice X" },
                { "label": "Y", "description": "Choice Y" }
            ]
        }]
    })
    .to_string();

    responses::mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-1"),
            ev_function_call("call-1", "ask_user_question", &args_1),
            ev_function_call("call-2", "ask_user_question", &args_2),
            ev_completed("resp-1"),
        ]),
    )
    .await;
    let second_mock = responses::mount_sse_once(
        &server,
        sse(vec![
            ev_assistant_message("msg-1", "done"),
            ev_completed("resp-2"),
        ]),
    )
    .await;

    codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "ask two".into(),
            text_elements: Vec::new(),
        }]))
        .await?;

    let first = wait_for_event_match(&codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    let second = wait_for_event_match(&codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.clone()),
        _ => None,
    })
    .await;

    for req in [first, second] {
        let choice = if req.call_id == "call-1" { "A" } else { "Y" };
        let mut answers = HashMap::new();
        answers.insert(
            req.questions[0].id.clone(),
            RequestUserInputAnswer {
                answers: vec![choice.to_string()],
                notes: None,
            },
        );
        codex
            .submit(Op::UserInputAnswer {
                id: req.call_id,
                response: RequestUserInputResponse {
                    answers,
                    outcome: RequestUserInputOutcome::Submitted,
                },
            })
            .await?;
    }

    wait_for_event(&codex, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    let req = second_mock.single_request();
    assert!(
        call_output_content_and_success(&req, "call-1")
            .0
            .contains("\"Question one?\"=\"A\"")
    );
    assert!(
        call_output_content_and_success(&req, "call-2")
            .0
            .contains("\"Question two?\"=\"Y\"")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ask_user_question_partial_answers_report_skipped_questions() -> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let TestCodex { codex, .. } = test_codex().build(&server).await?;

    let call_id = "ask-partial-call";
    let request_args = json!({
        "questions": [
            {
                "question": "Which database?",
                "options": [
                    { "label": "PostgreSQL" },
                    { "label": "SQLite" }
                ]
            },
            {
                "question": "Any deployment notes?"
            }
        ]
    })
    .to_string();

    responses::mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-1"),
            ev_function_call(call_id, "ask_user_question", &request_args),
            ev_completed("resp-1"),
        ]),
    )
    .await;
    let second_mock = responses::mount_sse_once(
        &server,
        sse(vec![
            ev_assistant_message("msg-1", "done"),
            ev_completed("resp-2"),
        ]),
    )
    .await;

    codex
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "ask optional".into(),
            text_elements: Vec::new(),
        }]))
        .await?;

    let request = wait_for_event_match(&codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    let mut answers = HashMap::new();
    answers.insert(
        "Which database?".to_string(),
        RequestUserInputAnswer {
            answers: vec!["PostgreSQL".to_string()],
            notes: None,
        },
    );
    codex
        .submit(Op::UserInputAnswer {
            id: request.call_id,
            response: RequestUserInputResponse {
                answers,
                outcome: RequestUserInputOutcome::Submitted,
            },
        })
        .await?;

    wait_for_event(&codex, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    let req = second_mock.single_request();
    let (output_text, _) = call_output_content_and_success(&req, call_id);
    assert_eq!(
        output_text,
        "User has answered your questions: \"Which database?\"=\"PostgreSQL\". Skipped/unanswered questions (use your best judgment without re-asking unless strictly blocked): \"Any deployment notes?\". You can now continue with the user's answers in mind."
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn request_user_input_interrupt_emits_deferred_token_count() -> anyhow::Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let TestCodex {
        codex,
        cwd,
        session_configured,
        ..
    } = test_codex().build(&server).await?;

    let call_id = "user-input-interrupt";
    let request_args = json!({
        "questions": [{
            "header": "Confirm",
            "question": "Proceed with the plan?",
            "multiSelect": false,
            "options": [{
                "label": "Yes (Recommended)",
                "description": "Continue the current plan."
            }, {
                "label": "No",
                "description": "Stop and revisit the approach."
            }]
        }]
    })
    .to_string();

    let response = sse(vec![
        ev_response_created("resp-interrupt"),
        ev_function_call(call_id, "ask_user_question", &request_args),
        ev_completed_with_tokens("resp-interrupt", /*total_tokens*/ 77),
    ]);
    responses::mount_sse_once(&server, response).await;

    let (sandbox_policy, permission_profile) =
        turn_permission_fields(PermissionProfile::Disabled, cwd.path());
    codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "please confirm".into(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                environments: Some(local_selections(cwd.abs())),
                approval_policy: Some(AskForApproval::Never),
                sandbox_policy: Some(sandbox_policy),
                permission_profile,
                collaboration_mode: Some(CollaborationMode {
                    mode: ModeKind::Plan,
                    settings: Settings {
                        model: session_configured.model,
                        reasoning_effort: None,
                        developer_instructions: None,
                    },
                }),
                ..Default::default()
            }),
        )
        .await?;

    let request = wait_for_event_match(&codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.clone()),
        _ => None,
    })
    .await;

    codex.submit(Op::Interrupt).await?;

    let token_count = wait_for_event_match(&codex, |event| match event {
        EventMsg::TokenCount(token_count) => Some(token_count.clone()),
        _ => None,
    })
    .await;
    assert_eq!(
        token_count
            .info
            .map(|info| info.total_token_usage.total_tokens),
        Some(77)
    );
    wait_for_event(&codex, |event| matches!(event, EventMsg::TurnAborted(_))).await;

    assert_eq!(request.call_id, call_id);
    Ok(())
}

fn ev_rate_limits() -> Value {
    json!({
        "type": "codex.rate_limits",
        "plan_type": "plus",
        "rate_limits": {
            "allowed": true,
            "limit_reached": false,
            "primary": {
                "used_percent": 42,
                "window_minutes": 60,
                "reset_at": 1700000000
            },
            "secondary": null
        },
        "code_review_rate_limits": null,
        "credits": null,
        "promo": null
    })
}
