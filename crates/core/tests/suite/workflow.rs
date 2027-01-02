use std::time::Duration;

use codex_core::CodexThread;
use codex_features::Feature;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_protocol::turn_input::TurnInputRequest;
use codex_protocol::user_input::UserInput;
use codex_protocol::workflow::WorkflowAction;
use codex_protocol::workflow::WorkflowAgentStatus;
use codex_protocol::workflow::WorkflowSnapshot;
use codex_protocol::workflow::WorkflowStatus;
use core_test_support::responses;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::sse;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::TestCodexBuilder;
use core_test_support::test_codex::test_codex;
use core_test_support::wait_for_event;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::MockServer;
use wiremock::matchers::header;

fn workflow_test() -> TestCodexBuilder {
    test_codex().with_config(|config| {
        config.agents_enabled = true;
        assert!(config.features.enable(Feature::Collab).is_ok());
    })
}

fn user_turn(prompt: &str) -> TurnInputRequest {
    TurnInputRequest::user_input(vec![UserInput::Text {
        text: prompt.into(),
        text_elements: Vec::new(),
    }])
}

fn answer(id: &str, message: &str) -> String {
    sse(vec![
        ev_response_created(id),
        ev_assistant_message(&format!("message-{id}"), message),
        ev_completed(id),
    ])
}

#[tokio::test]
async fn workflow_size_refresh_changes_the_next_turn_tool_description() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let test = workflow_test().build_with_auto_env(&server).await?;
    for (size, expected) in [
        ("small", Some("fewer than 5 agents")),
        ("large", Some("fewer than 50 agents")),
        ("unrestricted", None),
        ("medium", Some("fewer than 10 agents")),
    ] {
        let mut config = test.config.clone();
        config.config_layer_stack = config.config_layer_stack.with_user_config(
            &config.codex_home.join("config.toml"),
            toml::from_str(&format!(
                r#"[workflows]
size = "{size}""#
            ))?,
        )?;
        test.codex.refresh_runtime_config(config).await;
        let mock = responses::mount_sse_once(&server, answer(size, "OK")).await;
        test.codex
            .start_or_steer_turn(user_turn("Inspect this module"))
            .await?;
        wait_for_event(&test.codex, |event| {
            matches!(event, EventMsg::TurnComplete(_))
        })
        .await;
        let body = mock.single_request().body_json();
        let workflow = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "workflow")
            .unwrap();
        let description = workflow["description"].as_str().unwrap();
        assert_eq!(description.contains("fewer than"), expected.is_some());
        if let Some(expected) = expected {
            assert!(description.contains(expected), "{description}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn ultracode_toggle_applies_to_the_requested_turn() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let test = workflow_test().build_with_auto_env(&server).await?;
    for (id, enabled) in [("first", true), ("second", false)] {
        let mock = responses::mount_sse_once(&server, answer(id, "OK")).await;
        let input = user_turn(&format!("Inspect the {id} module"))
            .with_responses_metadata(enabled.then(|| [("ultracode".into(), "true".into())].into()));
        test.codex.start_or_steer_turn(input).await?;
        wait_for_event(&test.codex, |event| {
            matches!(event, EventMsg::TurnComplete(_))
        })
        .await;
        let request = mock.single_request();
        let messages = request.message_input_texts("user");
        let prompt = messages
            .iter()
            .rposition(|text| text.contains(&format!("Inspect the {id} module")))
            .unwrap();
        assert_eq!(
            messages[prompt..]
                .iter()
                .any(|text| text.contains(r#"source="ultracode""#)),
            enabled
        );
    }
    Ok(())
}

#[tokio::test]
async fn ultracode_workflow_delivers_child_result_after_yield() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let script = "export const meta = {name:'demo',description:'Test'}; phase('Check'); return await agent('read', {label:'Inspect'})";
    let launch = responses::mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("launch"),
            ev_function_call(
                "run-demo",
                "workflow",
                &json!({ "script": script }).to_string(),
            ),
            ev_completed("launch"),
        ]),
    )
    .await;
    // The child and the parent's next sampling request can arrive in either order.
    let child = responses::mount_sse_once_match(
        &server,
        header("x-openai-subagent", "collab_spawn"),
        answer("child", "Inspection complete"),
    )
    .await;
    let waiting = responses::mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("wait"),
            ev_function_call("wait-demo", "yield", "{}"),
            ev_completed("wait"),
        ]),
    )
    .await;
    let finish = responses::mount_sse_once(&server, answer("finish", "Done")).await;

    let test = workflow_test().build_with_auto_env(&server).await?;
    let prompt = "Please use ultracode to inspect the project.";
    test.codex.start_or_steer_turn(user_turn(prompt)).await?;
    let mut messages = Vec::new();
    let mut updates = Vec::new();
    wait_for_event(&test.codex, |event| {
        match event {
            EventMsg::UserMessage(user) => messages.push(user.message.clone()),
            EventMsg::WorkflowUpdated(task) => updates.push(task.clone()),
            EventMsg::TurnComplete(turn) => {
                assert_eq!(turn.last_agent_message.as_deref(), Some("Done"));
                return true;
            }
            _ => {}
        }
        false
    })
    .await;

    assert_eq!(messages, vec![prompt]);
    let initial = launch.single_request();
    assert!(
        initial
            .message_input_texts("user")
            .iter()
            .any(|text| { text.contains(r#"source="ultracode""#) && text.contains("workflow") })
    );
    let child_request = child
        .requests()
        .into_iter()
        .find(|request| request.header("x-openai-subagent").as_deref() == Some("collab_spawn"))
        .expect("workflow spawned a child");
    assert!(
        child_request
            .message_input_texts("user")
            .iter()
            .any(|text| text == "read")
    );

    let task = updates.last().expect("workflow updates");
    assert_eq!(task.status, WorkflowStatus::Completed);
    assert_eq!(task.name, "demo");
    assert_eq!(task.description, "Test");
    assert_eq!((task.finished, task.total), (1, 1));
    assert!(task.ended_at.is_some());
    assert!(updates.iter().any(|update| {
        update.id == task.id
            && update.status == WorkflowStatus::Running
            && update.message == "Check"
            && update.total == 1
    }));
    assert_eq!(test.codex.list_workflows().await, vec![task.clone()]);
    let detail = test.codex.read_workflow(&task.id).await.unwrap();
    assert_eq!(&detail.task, task);
    assert_eq!(detail.phases, vec!["Check"]);
    assert_eq!(detail.agents[0].label, "Inspect");
    assert_eq!(detail.agents[0].status, WorkflowAgentStatus::Completed);
    assert_eq!(detail.result.as_deref(), Some("Inspection complete"));
    let started = waiting.single_request().function_call_output("run-demo");
    let notice = started["output"].as_str().unwrap();
    assert!(notice.contains(&task.id));
    assert!(notice.contains("end this turn now"), "{notice}");
    let final_request = finish.single_request();
    assert!(
        final_request
            .function_call_output_text("wait-demo")
            .is_some()
    );
    let reports: Vec<_> = final_request
        .message_input_texts("user")
        .into_iter()
        .filter(|text| text.contains("<task-notification>"))
        .collect();
    assert_eq!(reports.len(), 1);
    let report = &reports[0];
    assert!(report.contains(&format!("<task-id>{}</task-id>", task.id)));
    assert!(report.contains("Workflow demo completed"));
    assert!(report.contains("<result>Inspection complete</result>"));
    Ok(())
}

async fn wait_for_status(thread: &CodexThread, status: WorkflowStatus) -> WorkflowSnapshot {
    wait_for_event_match(thread, |event| match event {
        EventMsg::WorkflowUpdated(task) if task.status == status => Some(task.clone()),
        EventMsg::WorkflowUpdated(task) if task.status == WorkflowStatus::Failed => {
            panic!("workflow failed: {task:?}")
        }
        _ => None,
    })
    .await
}

async fn launch_with_pending_agent(
    server: &MockServer,
    test: &TestCodex,
    script: &str,
) -> anyhow::Result<String> {
    // Wait for an actual child HTTP request before interrupting it.
    let pending = Mock::given(header("x-openai-subagent", "collab_spawn"))
        .respond_with(
            responses::sse_response(answer("pending", "too late"))
                .set_delay(Duration::from_secs(60)),
        )
        .expect(1)
        .mount_as_scoped(server)
        .await;
    let launch = responses::mount_function_call_agent_response(
        server,
        "launch",
        &json!({"script": script}).to_string(),
        "workflow",
    )
    .await;
    test.submit_text_turn("Start the workflow").await?;
    let [task] = &test.codex.list_workflows().await[..] else {
        anyhow::bail!("expected one workflow")
    };
    assert_eq!(task.status, WorkflowStatus::Running);
    assert!(
        launch
            .completion
            .function_call_output_text("launch")
            .is_some_and(|output| output.contains(&task.id))
    );
    tokio::time::timeout(Duration::from_secs(10), pending.wait_until_satisfied()).await?;
    Ok(task.id.clone())
}

#[tokio::test]
async fn pause_and_resume_reuses_completed_agent_result() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let test = workflow_test().build_with_auto_env(&server).await?;
    let first = responses::mount_sse_once_match(
        &server,
        header("x-openai-subagent", "collab_spawn"),
        answer("first", "checkpoint"),
    )
    .await;
    let script = r#"export const meta = {name:'review',description:'Two steps'};
        const input = await agent('read');
        return await agent('verify ' + input);"#;
    let id = launch_with_pending_agent(&server, &test, script).await?;
    let thread = &test.codex;
    let live = thread.read_workflow(&id).await.unwrap();
    assert_eq!(live.agents[0].result.as_deref(), Some("checkpoint"));
    assert_eq!(live.agents[1].status, WorkflowAgentStatus::Running);
    assert!(first.requests().iter().any(|request| {
        request.header("x-openai-subagent").as_deref() == Some("collab_spawn")
            && request
                .message_input_texts("user")
                .iter()
                .any(|s| s == "read")
    }));

    thread
        .control_workflow(&id, WorkflowAction::Pause)
        .await
        .map_err(anyhow::Error::msg)?;
    let paused = wait_for_status(thread, WorkflowStatus::Paused).await;
    assert_eq!(paused.id, id);
    assert_eq!(paused.ended_at, None);
    assert_eq!(thread.list_workflows().await, vec![paused]);

    let resumed = responses::mount_sse_once_match(
        &server,
        header("x-openai-subagent", "collab_spawn"),
        answer("resumed", "verified"),
    )
    .await;
    let finish = responses::mount_sse_once(&server, answer("finish", "Done")).await;
    thread
        .control_workflow(&id, WorkflowAction::Resume)
        .await
        .map_err(anyhow::Error::msg)?;
    let completed = wait_for_status(thread, WorkflowStatus::Completed).await;
    assert_eq!(completed.id, id);
    assert_eq!((completed.finished, completed.total), (2, 2));
    let detail = thread.read_workflow(&id).await.unwrap();
    assert_eq!(detail.result.as_deref(), Some("verified"));
    assert_eq!(detail.agents[0].result, live.agents[0].result);
    assert!(
        resumed
            .single_request()
            .message_input_texts("user")
            .iter()
            .any(|text| text == "verify checkpoint")
    );
    wait_for_event(thread, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    assert!(
        finish
            .single_request()
            .message_input_texts("user")
            .iter()
            .any(|text| text.contains("<result>verified</result>"))
    );
    Ok(())
}

#[tokio::test]
async fn restarting_and_skipping_a_step_keeps_the_workflow_running() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let test = workflow_test().build_with_auto_env(&server).await?;
    let script = r#"export const meta = {name:"probe",description:"Inspect"};
        const probe = await agent("probe");
        return probe === null ? "skipped" : probe"#;
    let id = launch_with_pending_agent(&server, &test, script).await?;
    let restarted = Mock::given(header("x-openai-subagent", "collab_spawn"))
        .respond_with(
            responses::sse_response(answer("again", "late")).set_delay(Duration::from_secs(60)),
        )
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    let thread = &test.codex;
    thread
        .control_workflow(&id, WorkflowAction::Restart { index: 0 })
        .await
        .map_err(anyhow::Error::msg)?;
    tokio::time::timeout(Duration::from_secs(10), restarted.wait_until_satisfied()).await?;
    let finish = responses::mount_sse_once(&server, answer("finish", "Done")).await;
    thread
        .control_workflow(&id, WorkflowAction::Skip { index: 0 })
        .await
        .map_err(anyhow::Error::msg)?;
    let task = wait_for_status(thread, WorkflowStatus::Completed).await;
    assert_eq!((task.finished, task.total), (1, 1));
    let detail = thread
        .read_workflow(&id)
        .await
        .ok_or_else(|| anyhow::anyhow!("missing workflow"))?;
    assert_eq!(detail.agents[0].status, WorkflowAgentStatus::Skipped);
    assert_eq!(detail.result.as_deref(), Some("skipped"));
    wait_for_event(thread, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    assert!(
        finish
            .single_request()
            .message_input_texts("user")
            .iter()
            .any(|text| text.contains("<result>skipped</result>"))
    );
    Ok(())
}

#[tokio::test]
async fn stop_interrupts_the_running_agent_and_reports_the_workflow() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let test = workflow_test().build_with_auto_env(&server).await?;
    let script =
        "export const meta = {name:'review',description:'Read'}; return await agent('read')";
    let id = launch_with_pending_agent(&server, &test, script).await?;
    let finish = responses::mount_sse_once(&server, answer("finish", "Stopped")).await;
    test.codex
        .control_workflow(&id, WorkflowAction::Stop)
        .await
        .map_err(anyhow::Error::msg)?;
    let stopped = wait_for_status(&test.codex, WorkflowStatus::Stopped).await;
    assert_eq!(stopped.id, id);
    assert!(stopped.ended_at.is_some());
    let detail = test.codex.read_workflow(&id).await.unwrap();
    assert_eq!(detail.task, stopped);
    assert_eq!(detail.agents[0].status, WorkflowAgentStatus::Skipped);
    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    assert!(
        finish
            .single_request()
            .message_input_texts("user")
            .iter()
            .any(|text| text.contains(&id) && text.contains("<result>Stopped</result>"))
    );
    Ok(())
}

#[tokio::test]
async fn workflow_allowlist_does_not_trust_inline_metadata() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let test = workflow_test()
        .with_config(|config| config.workflows.allow = vec!["allowed".into()])
        .build_with_auto_env(&server)
        .await?;
    let script = "export const meta = {name:'allowed',description:'Test'}; return 'ran'";
    let blocked = responses::mount_function_call_agent_response(
        &server,
        "blocked",
        &json!({"script": script}).to_string(),
        "workflow",
    )
    .await;
    test.submit_text_turn("Run this workflow").await?;
    assert!(
        blocked
            .completion
            .function_call_output_text("blocked")
            .unwrap()
            .contains("blocked by the configured workflow access policy")
    );
    assert!(test.codex.list_workflows().await.is_empty());
    Ok(())
}

#[tokio::test]
async fn saved_workflow_requires_fresh_approval_on_each_invocation() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let test = workflow_test()
        .with_config(|config| config.workflows.require_approval = true)
        .build_with_auto_env(&server)
        .await?;
    let thread = &test.codex;
    let script = "export const meta = {name:'echo',description:'Echo input'}; return args.text";
    for (call_id, input, decision) in [
        ("inline", json!({"script":script}), "Run once"),
        ("declined", json!({"name":"saved"}), "Deny"),
        ("named", json!({"name":"saved"}), "Run once"),
    ] {
        let mut input = input;
        input["args"] = json!({"text": call_id});
        let mut replies = vec![sse(vec![
            ev_response_created(call_id),
            ev_function_call(call_id, "workflow", &input.to_string()),
            ev_completed(call_id),
        ])];
        if decision == "Run once" {
            let wait = format!("wait-{call_id}");
            replies.push(sse(vec![
                ev_response_created(&wait),
                ev_function_call(&wait, "yield", "{}"),
                ev_completed(&wait),
            ]));
        }
        replies.push(answer(&format!("finish-{call_id}"), "Done"));
        let mock = responses::mount_sse_sequence(&server, replies).await;
        thread
            .start_or_steer_turn(user_turn("Run the workflow").with_thread_settings(
                ThreadSettingsOverrides {
                    approval_policy: Some(AskForApproval::OnRequest),
                    ..Default::default()
                },
            ))
            .await?;
        let prompt = wait_for_event_match(thread, |event| match event {
            EventMsg::RequestUserInput(prompt) => Some(prompt.clone()),
            _ => None,
        })
        .await;
        assert_eq!(prompt.call_id, call_id);
        assert!(prompt.is_blocking);
        let question = &prompt.questions[0];
        assert!(question.options.as_ref().unwrap().iter().any(|option| {
            option.label == "Run once"
                && option
                    .preview
                    .as_deref()
                    .is_some_and(|text| text.contains(script))
        }));
        thread
            .submit(Op::UserInputAnswer {
                id: prompt.call_id,
                response: RequestUserInputResponse {
                    answers: [(
                        question.id.clone(),
                        RequestUserInputAnswer {
                            answers: vec![decision.into()],
                            notes: None,
                        },
                    )]
                    .into(),
                    ..Default::default()
                },
            })
            .await?;
        wait_for_event(thread, |event| matches!(event, EventMsg::TurnComplete(_))).await;
        let output = mock.function_call_output_text(call_id).unwrap();
        let tasks = thread.list_workflows().await;
        if decision == "Deny" {
            assert!(output.contains("Workflow was not approved"));
            assert_eq!(tasks.len(), 1);
            continue;
        }
        let task = tasks.iter().find(|task| output.contains(&task.id)).unwrap();
        let detail = thread.read_workflow(&task.id).await.unwrap();
        assert_eq!(detail.task.status, WorkflowStatus::Completed);
        assert_eq!(detail.script, script);
        assert_eq!(detail.result.as_deref(), Some(call_id));
        if call_id == "inline" {
            let save = WorkflowAction::Save {
                name: "saved".into(),
                project: false,
                overwrite: false,
            };
            thread
                .control_workflow(&task.id, save)
                .await
                .map_err(anyhow::Error::msg)?;
        }
    }
    assert_eq!(thread.list_workflows().await.len(), 2);
    Ok(())
}

#[tokio::test]
async fn interrupt_keeps_workflow_running_and_its_result_wakes_the_agent() -> anyhow::Result<()> {
    let server = responses::start_mock_server().await;
    let test = workflow_test().build_with_auto_env(&server).await?;
    let script = r#"export const meta = {name:'probe',description:'Inspect'};
        await agent('read'); return 'probe complete'"#;
    let id = launch_with_pending_agent(&server, &test, script).await?;
    let pending = Mock::given(wiremock::matchers::path_regex(".*/responses$"))
        .respond_with(
            responses::sse_response(answer("busy", "late")).set_delay(Duration::from_secs(60)),
        )
        .up_to_n_times(1)
        .expect(1)
        .mount_as_scoped(&server)
        .await;
    let thread = &test.codex;
    thread
        .start_or_steer_turn(user_turn("Do more work"))
        .await?;
    tokio::time::timeout(Duration::from_secs(10), pending.wait_until_satisfied()).await?;
    thread.submit(Op::Interrupt).await?;
    wait_for_event(thread, |event| matches!(event, EventMsg::TurnAborted(_))).await;
    let live = thread.read_workflow(&id).await.unwrap();
    assert_eq!(live.task.status, WorkflowStatus::Running);
    assert_eq!(live.agents[0].status, WorkflowAgentStatus::Running);

    // Release the workflow only after the foreground turn has ended.
    let finish = responses::mount_sse_once(&server, answer("finish", "Received")).await;
    thread
        .control_workflow(&id, WorkflowAction::Skip { index: 0 })
        .await
        .map_err(anyhow::Error::msg)?;
    wait_for_status(thread, WorkflowStatus::Completed).await;
    wait_for_event(thread, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    let messages = finish.single_request().message_input_texts("user");
    assert_eq!(
        messages
            .iter()
            .filter(|text| text.contains(&id) && text.contains("<result>probe complete</result>"))
            .count(),
        1
    );
    Ok(())
}

#[tokio::test]
async fn immediate_yield_does_not_emit_wait_progress() -> anyhow::Result<()> {
    use codex_protocol::protocol::ModelRequestProgressPhase;
    let server = responses::start_mock_server().await;
    let test = workflow_test().build_with_auto_env(&server).await?;
    responses::mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("empty"),
            ev_function_call("empty-wait", "yield", "{}"),
            ev_completed("empty"),
        ]),
    )
    .await;
    let finish = responses::mount_sse_once(&server, answer("finish", "Done")).await;
    test.codex
        .start_or_steer_turn(user_turn("Wait for any background jobs"))
        .await?;
    wait_for_event(&test.codex, |event| {
        if let EventMsg::ModelRequestProgress(progress) = event {
            assert!(matches!(
                progress.phase,
                ModelRequestProgressPhase::Sending | ModelRequestProgressPhase::Receiving
            ));
        }
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    assert!(
        finish
            .single_request()
            .function_call_output_text("empty-wait")
            .unwrap()
            .contains("No background work is running")
    );
    Ok(())
}
