use anyhow::Result;
use codex_core::TurnInputRequest;
use codex_core::shell::default_user_shell;
use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::ModeKind;
use codex_protocol::config_types::Settings;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::user_input::UserInput;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::skip_if_sandbox;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::test_codex;
use core_test_support::test_codex::turn_permission_fields;
use core_test_support::wait_for_event;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use tokio::time::Duration;

fn shell_sleep_and_echo(millis: u64, token: &str) -> String {
    match default_user_shell().name() {
        "powershell" => format!("Start-Sleep -Milliseconds {millis}; Write-Output '{token}'"),
        "cmd" => {
            let secs = millis.div_ceil(1000).max(1) + 1;
            format!("ping -n {secs} 127.0.0.1 >nul & echo {token}")
        }
        _ => {
            let secs = (millis as f64) / 1000.0;
            format!("sleep {secs:.3}; printf '%s\\n' '{token}'")
        }
    }
}

fn shell_echo_sleep_echo(early: &str, millis: u64, late: &str) -> String {
    match default_user_shell().name() {
        "powershell" => format!(
            "Write-Output '{early}'; Start-Sleep -Milliseconds {millis}; Write-Output '{late}'"
        ),
        "cmd" => {
            let secs = millis.div_ceil(1000).max(1) + 1;
            format!("echo {early} & ping -n {secs} 127.0.0.1 >nul & echo {late}")
        }
        _ => {
            let secs = (millis as f64) / 1000.0;
            format!("printf '%s\\n' '{early}'; sleep {secs:.3}; printf '%s\\n' '{late}'")
        }
    }
}

async fn submit_turn(test: &TestCodex, prompt: &str) -> Result<()> {
    let session_model = test.session_configured.model.clone();
    let (sandbox_policy, permission_profile) =
        turn_permission_fields(PermissionProfile::Disabled, test.config.cwd.as_path());
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: prompt.to_string(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                approval_policy: Some(AskForApproval::Never),
                sandbox_policy: Some(sandbox_policy),
                permission_profile,
                collaboration_mode: Some(CollaborationMode {
                    mode: ModeKind::Default,
                    settings: Settings {
                        model: session_model,
                        reasoning_effort: None,
                        developer_instructions: None,
                    },
                }),
                ..Default::default()
            }),
        )
        .await?;
    Ok(())
}

fn find_task_notification_texts(body: &Value) -> Vec<String> {
    body.get("input")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("message"))
        .flat_map(|item| {
            item.get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .filter(|text| text.contains("<task-notification>"))
                .map(str::to_string)
        })
        .collect()
}

fn extract_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].to_string())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_in_background_wakes_idle_session_and_persists_to_rollout() -> Result<()> {
    skip_if_no_network!(Ok(()));
    skip_if_sandbox!(Ok(()));

    let server = start_mock_server().await;
    let mut builder = test_codex();
    let test = builder.build_with_auto_env(&server).await?;

    let call_id = "bg-idle-wake-call";
    let args = json!({
        "cmd": shell_echo_sleep_echo("EARLY_BYTE0_HEADER", 800, "BG_IDLE_WAKE_OUTPUT"),
        "run_in_background": true,
    });

    let mock = mount_sse_sequence(
        &server,
        vec![
            // Turn 1, request 1: launch command in background.
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call(call_id, "exec_command", &serde_json::to_string(&args)?),
                ev_completed("resp-1"),
            ]),
            // Turn 1, request 2: model chooses to end turn and wait for notification.
            sse(vec![
                ev_response_created("resp-2"),
                ev_assistant_message("msg-1", "Waiting for the background command."),
                ev_completed("resp-2"),
            ]),
            // Turn 2 (auto-started when background command exits): model reacts.
            sse(vec![
                ev_response_created("resp-3"),
                ev_assistant_message("msg-2", "Background command finished cleanly."),
                ev_completed("resp-3"),
            ]),
        ],
    )
    .await;

    submit_turn(&test, "run a slow build in background").await?;

    // Turn 1 finishes while the background command is still running.
    let first_complete =
        wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;
    let EventMsg::TurnComplete(turn1) = first_complete else {
        unreachable!();
    };
    assert_eq!(
        turn1.last_agent_message.as_deref(),
        Some("Waiting for the background command.")
    );

    // Turn 2 starts and completes automatically once the background command exits.
    let second_complete = tokio::time::timeout(
        Duration::from_secs(15),
        wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))),
    )
    .await
    .expect("idle session should auto-wake on background completion");
    let EventMsg::TurnComplete(turn2) = second_complete else {
        unreachable!();
    };
    assert_eq!(
        turn2.last_agent_message.as_deref(),
        Some("Background command finished cleanly.")
    );

    let requests = mock.requests();
    assert_eq!(requests.len(), 3);

    // Request 2 should carry the initial tool output with session ID and Output file.
    let tool_output = requests[1]
        .function_call_output_text(call_id)
        .unwrap_or_default();
    assert!(
        tool_output.contains("Process running with session ID "),
        "expected background session ID in tool output: {tool_output}"
    );
    assert!(
        tool_output.contains("Output file: "),
        "expected Output file path in tool output: {tool_output}"
    );

    // Request 3 (auto-started turn) must carry the <task-notification>.
    let notifications = find_task_notification_texts(&requests[2].body_json());
    assert_eq!(notifications.len(), 1);
    let notif = &notifications[0];
    assert!(notif.contains("[SYSTEM NOTIFICATION - NOT USER INPUT]"));
    assert_eq!(extract_tag(notif, "tool-use-id").as_deref(), Some(call_id));
    assert_eq!(extract_tag(notif, "status").as_deref(), Some("completed"));
    assert_eq!(extract_tag(notif, "exit-code").as_deref(), Some("0"));

    // The on-disk output file must retain BOTH byte-0 early output and late output.
    let output_file = extract_tag(notif, "output-file").expect("output-file tag");
    let disk_output = tokio::fs::read_to_string(&output_file).await?;
    assert!(
        disk_output.contains("EARLY_BYTE0_HEADER"),
        "expected output file to preserve early output from first 150ms, got: {disk_output:?}"
    );
    assert!(
        disk_output.contains("BG_IDLE_WAKE_OUTPUT"),
        "expected output file to contain command output, got: {disk_output:?}"
    );

    assert!(test.codex.list_background_terminals().await.is_empty());
    let history = test.codex.list_background_terminals_with_history().await;
    let [terminal] = history.as_slice() else {
        anyhow::bail!("expected one completed background terminal, got {history:?}");
    };
    assert_eq!(terminal.item_id, call_id);
    assert_eq!(terminal.exit_code, Some(0));
    assert!(terminal.is_backgrounded && terminal.ended_at_ms.is_some());
    let tail = test
        .codex
        .read_background_terminal_output(terminal.process_id.parse()?, /*max_bytes*/ 16_384)
        .await
        .expect("completed background terminal should still be readable");
    assert_eq!(&tail.terminal, terminal);
    assert_eq!(tail.output, disk_output);

    // The on-disk rollout session file must also persist the <task-notification>.
    let rollout_path = test
        .session_configured
        .rollout_path
        .as_ref()
        .expect("rollout path");
    let rollout_text = tokio::fs::read_to_string(rollout_path).await?;
    assert!(
        rollout_text.contains("<task-notification>"),
        "expected rollout file to persist <task-notification>"
    );
    assert!(rollout_text.contains(call_id));

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_command_notifies_model_mid_turn_while_working() -> Result<()> {
    skip_if_no_network!(Ok(()));
    skip_if_sandbox!(Ok(()));

    let server = start_mock_server().await;
    let mut builder = test_codex();
    let test = builder.build_with_auto_env(&server).await?;

    let bg_call_id = "bg-mid-turn-call";
    let fg_call_id = "fg-busy-call";
    let bg_args = json!({
        "cmd": shell_sleep_and_echo(300, "BG_MID_TURN_DONE"),
        "run_in_background": true,
    });
    let fg_args = json!({
        "cmd": shell_sleep_and_echo(1200, "FG_WORK_DONE"),
    });

    let mock = mount_sse_sequence(
        &server,
        vec![
            // Step 1: start a fast background command.
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call(
                    bg_call_id,
                    "exec_command",
                    &serde_json::to_string(&bg_args)?,
                ),
                ev_completed("resp-1"),
            ]),
            // Step 2: while background command runs, model keeps working on a foreground command.
            sse(vec![
                ev_response_created("resp-2"),
                ev_function_call(
                    fg_call_id,
                    "exec_command",
                    &serde_json::to_string(&fg_args)?,
                ),
                ev_completed("resp-2"),
            ]),
            // Step 3: same turn sees both fg tool output and the inline <task-notification>.
            sse(vec![
                ev_response_created("resp-3"),
                ev_assistant_message("msg-1", "Saw background completion mid-turn."),
                ev_completed("resp-3"),
            ]),
        ],
    )
    .await;

    submit_turn(&test, "start background job and keep working").await?;

    let complete = tokio::time::timeout(
        Duration::from_secs(15),
        wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))),
    )
    .await
    .expect("turn should complete");
    let EventMsg::TurnComplete(turn) = complete else {
        unreachable!();
    };
    assert_eq!(
        turn.last_agent_message.as_deref(),
        Some("Saw background completion mid-turn.")
    );

    let requests = mock.requests();
    assert_eq!(requests.len(), 3);
    let fg_output = requests[2]
        .function_call_output_text(fg_call_id)
        .unwrap_or_default();
    assert!(fg_output.contains("FG_WORK_DONE"));

    let notifications = find_task_notification_texts(&requests[2].body_json());
    assert_eq!(
        notifications.len(),
        1,
        "expected background completion notification injected inline in the active turn"
    );
    assert_eq!(
        extract_tag(&notifications[0], "tool-use-id").as_deref(),
        Some(bg_call_id)
    );
    assert_eq!(
        extract_tag(&notifications[0], "status").as_deref(),
        Some("completed")
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn write_stdin_observing_exit_suppresses_duplicate_background_notification() -> Result<()> {
    skip_if_no_network!(Ok(()));
    skip_if_sandbox!(Ok(()));

    let server = start_mock_server().await;
    let mut builder = test_codex();
    let test = builder.build_with_auto_env(&server).await?;

    let bg_call_id = "bg-polled-call";
    let poll_call_id = "poll-call";
    let bg_args = json!({
        "cmd": shell_sleep_and_echo(400, "POLLED_EXIT_TOKEN"),
        "run_in_background": true,
    });

    // Request 1: start background command; we use deterministic process ID 1000 in tests?
    // No, integration tests run in non-deterministic mode unless forced; capture actual ID
    // by using yield_time_ms on a follow-up? Instead, force deterministic IDs via wait on
    // ExecCommandBegin event! Actually, mount_sse_once lets us inspect Request 2 before mounting 3.
    let mock1 = core_test_support::responses::mount_sse_once(
        &server,
        sse(vec![
            ev_response_created("resp-1"),
            ev_function_call(
                bg_call_id,
                "exec_command",
                &serde_json::to_string(&bg_args)?,
            ),
            ev_completed("resp-1"),
        ]),
    )
    .await;

    submit_turn(&test, "start background command then poll it").await?;

    let begin = wait_for_event(
        &test.codex,
        |ev| matches!(ev, EventMsg::ExecCommandBegin(begin) if begin.call_id == bg_call_id),
    )
    .await;
    let EventMsg::ExecCommandBegin(begin) = begin else {
        unreachable!();
    };
    let process_id: i32 = begin
        .process_id
        .expect("process_id")
        .parse()
        .expect("numeric process_id");

    let poll_args = json!({
        "session_id": process_id,
        "chars": "",
        "yield_time_ms": 5000,
    });
    let mock_rest = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-2"),
                ev_function_call(
                    poll_call_id,
                    "write_stdin",
                    &serde_json::to_string(&poll_args)?,
                ),
                ev_completed("resp-2"),
            ]),
            sse(vec![
                ev_response_created("resp-3"),
                ev_assistant_message("msg-1", "Observed exit via write_stdin."),
                ev_completed("resp-3"),
            ]),
        ],
    )
    .await;

    let complete = tokio::time::timeout(
        Duration::from_secs(15),
        wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))),
    )
    .await
    .expect("turn should complete");
    let EventMsg::TurnComplete(turn) = complete else {
        unreachable!();
    };
    assert_eq!(
        turn.last_agent_message.as_deref(),
        Some("Observed exit via write_stdin.")
    );

    // Wait briefly and verify no spurious second turn or duplicate notification fires.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(mock1.requests().len(), 1);
    let rest_requests = mock_rest.requests();
    assert_eq!(rest_requests.len(), 2);
    let poll_output = rest_requests[1]
        .function_call_output_text(poll_call_id)
        .unwrap_or_default();
    assert!(poll_output.contains("Process exited with code 0"));
    assert!(
        find_task_notification_texts(&rest_requests[1].body_json()).is_empty(),
        "should not emit duplicate <task-notification> when write_stdin already observed exit"
    );

    Ok(())
}

#[path = "monitor_tests.rs"]
mod monitor;
