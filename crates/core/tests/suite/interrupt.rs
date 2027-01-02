use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::turn_input::TurnInputRequest;
use codex_protocol::user_input::UserInput;
use core_test_support::TestTargetOs;
use core_test_support::responses;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_exec_command_call_with_args;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::sse;
use core_test_support::test_codex::TestCodexHarness;
use core_test_support::test_codex::test_codex;
use core_test_support::test_target_os;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::json;

#[tokio::test]
async fn interrupt_stops_foreground_shell_and_background_exit_starts_one_turn() -> anyhow::Result<()>
{
    let harness = TestCodexHarness::with_auto_env_builder(test_codex()).await?;
    let server = harness.server();
    let thread = &harness.test().codex;
    // The test controls when the background process exits, independently of
    // the time spent starting the foreground turn or emitting TurnAborted.
    let cmd = match test_target_os() {
        TestTargetOs::Windows => {
            r#"powershell.exe -NoProfile -Command "while (-not (Test-Path release)) { Write-Output waiting; Start-Sleep -Milliseconds 100 }""#
        }
        TestTargetOs::Linux | TestTargetOs::MacOs => {
            "while [ ! -f release ]; do echo waiting; sleep 0.1; done"
        }
    };
    responses::mount_sse_once(
        server,
        sse(vec![
            ev_response_created("launch"),
            ev_exec_command_call_with_args(
                "detached",
                &json!({"cmd": cmd, "run_in_background": true}),
            ),
            ev_completed("launch"),
        ]),
    )
    .await;
    // The main agent can leave the turn without a placeholder reply or a yield call.
    let pause = responses::mount_sse_once(
        server,
        sse(vec![ev_response_created("pause"), ev_completed("pause")]),
    )
    .await;
    harness
        .test()
        .submit_turn("Start a background command")
        .await?;
    let before = thread.list_background_terminals().await;
    let notice = pause
        .single_request()
        .function_call_output_text("detached")
        .unwrap();
    assert!(notice.contains("end this turn now"), "{notice}");
    assert_eq!(before.len(), 1);
    assert!(before[0].is_backgrounded);

    let foreground = responses::mount_sse_once(
        server,
        sse(vec![
            ev_response_created("foreground"),
            ev_exec_command_call_with_args(
                "blocking",
                &json!({"cmd": cmd, "yield_time_ms": 30000}),
            ),
            ev_completed("foreground"),
        ]),
    )
    .await;
    thread
        .start_or_steer_turn(TurnInputRequest::user_input(vec![UserInput::Text {
            text: "Start a foreground command".into(),
            text_elements: Vec::new(),
        }]))
        .await?;
    wait_for_event(thread, |event| matches!(event, EventMsg::ExecCommandOutputDelta(delta) if delta.call_id == "blocking")).await;
    assert_eq!(foreground.requests().len(), 1);
    thread.submit(Op::Interrupt).await?;
    wait_for_event(thread, |event| matches!(event, EventMsg::TurnAborted(_))).await;
    assert_eq!(thread.list_background_terminals().await, before);

    let finish = responses::mount_sse_once(
        server,
        sse(vec![
            ev_response_created("finish"),
            ev_assistant_message("msg-finish", "Received"),
            ev_completed("finish"),
        ]),
    )
    .await;
    harness.write_file("release", "done").await?;
    wait_for_event(thread, |event| matches!(event, EventMsg::TurnComplete(_))).await;
    let messages = finish.single_request().message_input_texts("user");
    assert_eq!(
        messages
            .iter()
            .filter(|text| text.contains("<tool-use-id>detached</tool-use-id>")
                && text.contains("<exit-code>0</exit-code>"))
            .count(),
        1
    );
    Ok(())
}
