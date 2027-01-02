use std::time::Duration;

use codex_features::Feature;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ModelRequestProgressPhase;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::turn_input::TurnInputRequest;
use codex_protocol::user_input::UserInput;
use core_test_support::TestTargetOs;
use core_test_support::responses;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_exec_command_call_with_args;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::sse;
use core_test_support::test_codex::TestCodexHarness;
use core_test_support::test_codex::test_codex;
use core_test_support::test_target_os;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::json;
use wiremock::Mock;
use wiremock::matchers::header;

fn response(id: &str, item: serde_json::Value) -> String {
    sse(vec![ev_response_created(id), item, ev_completed(id)])
}

// The response recorder sees the parent request before the header matcher runs.
fn child_request(mock: &responses::ResponseMock) -> responses::ResponsesRequest {
    let mut requests = mock
        .requests()
        .into_iter()
        .filter(|request| request.header("x-openai-subagent").as_deref() == Some("collab_spawn"));
    let Some(request) = requests.next() else {
        panic!("missing child request")
    };
    assert!(requests.next().is_none());
    request
}

async fn agent_harness(role: &str) -> anyhow::Result<TestCodexHarness> {
    let harness = TestCodexHarness::with_auto_env_builder(test_codex().with_config(|config| {
        config.agents_enabled = true;
        assert!(config.features.enable(Feature::Collab).is_ok());
    }))
    .await?;
    let args = json!({"description":"Inspect files", "subagent_type":role, "prompt":"Read the test data", "run_in_background":true});
    responses::mount_sse_once(
        harness.server(),
        response(
            "launch",
            ev_function_call("child", "agent", &args.to_string()),
        ),
    )
    .await;
    Ok(harness)
}

#[tokio::test]
async fn child_receives_its_own_late_shell_report_before_parent_wakes() -> anyhow::Result<()> {
    let harness = agent_harness("general-purpose").await?;
    let server = harness.server();
    let cmd = match test_target_os() {
        TestTargetOs::Windows => {
            r#"powershell.exe -NoProfile -Command "while (-not (Test-Path release)) { Start-Sleep -Milliseconds 100 }""#
        }
        TestTargetOs::Linux | TestTargetOs::MacOs => "while [ ! -f release ]; do sleep 0.1; done",
    };
    let is_child = || header("x-openai-subagent", "collab_spawn");
    responses::mount_sse_once_match(
        server,
        is_child(),
        response(
            "shell",
            ev_exec_command_call_with_args(
                "child-command",
                &json!({"cmd":cmd,"run_in_background":true}),
            ),
        ),
    )
    .await;
    // Make the child try to finish while the command is still pending.
    let interim = Mock::given(is_child())
        .respond_with(responses::sse_response(response(
            "interim",
            ev_assistant_message("first", "Still waiting"),
        )))
        .expect(1)
        .up_to_n_times(1)
        .mount_as_scoped(server)
        .await;
    let child = responses::mount_sse_once_match(
        server,
        is_child(),
        response(
            "child-done",
            ev_assistant_message("second", "Verified result"),
        ),
    )
    .await;
    let waiting = responses::mount_sse_once(
        server,
        response("wait", ev_function_call("waiting", "yield", "{}")),
    )
    .await;
    let parent = responses::mount_sse_once(
        server,
        response("done", ev_assistant_message("last", "Done")),
    )
    .await;
    let codex = &harness.test().codex;
    codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: "Ask the agent and wait for its report".into(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                permission_profile: Some(PermissionProfile::Disabled),
                ..Default::default()
            }),
        )
        .await?;
    wait_for_event(codex, |event| matches!(event, EventMsg::ModelRequestProgress(progress) if matches!(progress.phase, ModelRequestProgressPhase::YieldStarted))).await;
    tokio::time::timeout(
        Duration::from_secs(/*secs*/ 10),
        interim.wait_until_satisfied(),
    )
    .await?;
    harness.write_file("release", "done").await?;
    let mut resumed = false;
    wait_for_event(codex, |event| {
        if let EventMsg::ModelRequestProgress(progress) = event {
            match progress.phase {
                ModelRequestProgressPhase::YieldEnded => resumed = true,
                ModelRequestProgressPhase::Sending => assert!(resumed),
                ModelRequestProgressPhase::YieldStarted => panic!("duplicate wait"),
                ModelRequestProgressPhase::Receiving => {}
            }
        }
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;
    assert!(resumed);
    let main = waiting.single_request();
    let child_turn = child_request(&child);
    for (request, call, guidance) in [
        (&main, "child", "end this turn now"),
        (&child_turn, "child-command", "call `yield` alone"),
    ] {
        let reminder = request
            .message_input_texts("user")
            .into_iter()
            .find(|text| text.contains(r#"source="background_wait""#))
            .unwrap();
        let notice = request.function_call_output_text(call).unwrap();
        let body = request.body_json();
        let description = body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "yield")
            .unwrap()["description"]
            .as_str()
            .unwrap();
        for prompt in [reminder.as_str(), notice.as_str(), description] {
            assert!(prompt.contains(guidance), "{prompt}");
        }
    }
    let reports = |request: responses::ResponsesRequest| {
        request
            .message_input_texts("user")
            .into_iter()
            .filter(|text| text.contains("<task-notification>"))
            .collect::<Vec<_>>()
    };
    let child_reports = reports(child_turn);
    let parent_reports = reports(parent.single_request());
    assert_eq!(child_reports.len(), 1);
    assert!(child_reports[0].contains("<tool-use-id>child-command</tool-use-id>"));
    assert_eq!(parent_reports.len(), 1);
    assert!(parent_reports[0].contains("<tool-use-id>child</tool-use-id>"));
    assert!(parent_reports[0].contains("<result>Verified result</result>"));
    Ok(())
}

#[cfg(windows)]
#[tokio::test]
async fn explore_reads_with_git_bash_without_a_windows_sandbox() -> anyhow::Result<()> {
    if !matches!(test_target_os(), TestTargetOs::Windows)
        || codex_core::shell::get_shell(codex_core::shell::ShellType::Bash).is_none()
    {
        return Ok(());
    }
    let harness = agent_harness("Explore").await?;
    harness.write_file("marker.txt", "readable marker").await?;
    let server = harness.server();
    let is_child = || header("x-openai-subagent", "collab_spawn");
    responses::mount_sse_once_match(
        server,
        is_child(),
        response(
            "read",
            ev_exec_command_call_with_args(
                "read",
                &json!({"cmd":"pwd && cat marker.txt | head -1"}),
            ),
        ),
    )
    .await;
    let read = responses::mount_sse_once_match(
        server,
        is_child(),
        response(
            "write",
            ev_exec_command_call_with_args("write", &json!({"cmd":"echo changed > marker.txt"})),
        ),
    )
    .await;
    let write = responses::mount_sse_once_match(
        server,
        is_child(),
        response("child-finish", ev_assistant_message("report", "Inspected")),
    )
    .await;
    responses::mount_sse_once(
        server,
        response("wait", ev_function_call("waiting", "yield", "{}")),
    )
    .await;
    responses::mount_sse_once(
        server,
        response("finish", ev_assistant_message("done", "Done")),
    )
    .await;
    harness.submit("Inspect marker").await?;
    let output = child_request(&read)
        .function_call_output_text("read")
        .unwrap();
    assert!(output.contains("readable marker"), "{output}");
    let rejection = child_request(&write)
        .function_call_output_text("write")
        .unwrap();
    assert!(rejection.contains("read-only"), "{rejection}");
    Ok(())
}
