use super::*;
use core_test_support::responses::ResponseMock;
use core_test_support::responses::mount_sse_once;
use pretty_assertions::assert_eq;

// A watch can finish during startup, during the following model request or
// after the turn ends. Observe the actual request that includes its terminal event.
async fn run_monitor(command: &str, timeout_ms: u64) -> Result<(Vec<String>, String)> {
    let server = start_mock_server().await;
    let mut builder = test_codex();
    let test = builder.build_with_auto_env(&server).await?;
    let args = json!({"command":command,"description":"Watch build", "timeout_ms":timeout_ms});
    let mut responses = vec![sse(vec![
        ev_response_created("start"),
        ev_function_call("watch-1", "monitor", &args.to_string()),
        ev_completed("start"),
    ])];
    for n in 1..=5 {
        let id = format!("resp-{n}");
        responses.push(sse(vec![
            ev_response_created(&id),
            ev_assistant_message(&format!("msg-{n}"), "Received."),
            ev_completed(&id),
        ]));
    }
    let mut mocks = Vec::new();
    for body in responses {
        mocks.push(mount_sse_once(&server, body).await);
    }
    submit_turn(&test, "Watch for events").await?;
    loop {
        wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;
        let requests = mocks
            .iter()
            .flat_map(ResponseMock::requests)
            .collect::<Vec<_>>();
        let output = requests[1]
            .function_call_output_text("watch-1")
            .unwrap_or_default();
        assert!(output.contains("Monitor started"), "{output}");
        let notifications = find_task_notification_texts(
            &requests
                .last()
                .expect("model request following monitor startup")
                .body_json(),
        );
        if let Some(last) = notifications.last()
            && extract_tag(last, "status").is_some()
        {
            let id = extract_tag(last, "task-id").expect("monitor ID").parse()?;
            let tail = test
                .codex
                .read_background_terminal_output(id, /*max_bytes*/ 4096)
                .await
                .expect("archived monitor output");
            assert_eq!(
                tail.terminal.monitor_description.as_deref(),
                Some("Watch build")
            );
            assert!(tail.terminal.ended_at_ms.is_some());
            assert!(test.codex.list_background_terminals().await.is_empty());
            return Ok((notifications, tail.output));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn monitor_delivers_stdout_then_completion_and_keeps_diagnostics_on_disk() -> Result<()> {
    skip_if_no_network!(Ok(()));
    skip_if_sandbox!(Ok(()));
    let command = match default_user_shell().name() {
        "powershell" => {
            "[Console]::Out.WriteLine('one'); [Console]::Error.WriteLine('diagnostic'); [Console]::Out.Write('two')"
        }
        "cmd" => "echo one & echo diagnostic >&2 & echo two",
        _ => "printf 'one\n'; printf 'diagnostic\n' >&2; printf two",
    };
    let (notifications, log) = run_monitor(command, /*timeout_ms*/ 5000).await?;
    assert!(log.contains("diagnostic"), "{log}");
    let events: Vec<_> = notifications
        .iter()
        .map(|n| (extract_tag(n, "monitor-event"), extract_tag(n, "status")))
        .collect();
    assert_eq!(
        events,
        vec![
            (Some("one".into()), None),
            (Some("two".into()), None),
            (None, Some("completed".into()))
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn monitor_timeout_wakes_idle_session_and_archives_watcher() -> Result<()> {
    skip_if_no_network!(Ok(()));
    skip_if_sandbox!(Ok(()));
    let (notifications, _) = run_monitor(
        &shell_sleep_and_echo(/*millis*/ 8000, "late"),
        /*timeout_ms*/ 1000,
    )
    .await?;
    assert_eq!(notifications.len(), 1);
    assert_eq!(
        extract_tag(&notifications[0], "summary").as_deref(),
        Some("Monitor Watch build timed out")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_monitor_survives_turn_and_task_stop_archives_it() -> Result<()> {
    skip_if_no_network!(Ok(()));
    skip_if_sandbox!(Ok(()));
    let server = start_mock_server().await;
    let mut builder = test_codex();
    let test = builder.build_with_auto_env(&server).await?;
    let args = json!({
        "description":"Watch build",
        "command":shell_sleep_and_echo(/*millis*/ 30_000,"late"),
        "persistent":true,
    });
    let launch = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("r1"),
                ev_function_call("watch", "monitor", &args.to_string()),
                ev_completed("r1"),
            ]),
            sse(vec![
                ev_response_created("r2"),
                ev_assistant_message("m1", "Watching."),
                ev_completed("r2"),
            ]),
        ],
    )
    .await;
    submit_turn(&test, "Watch the build for this session").await?;
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;
    let active = test.codex.list_background_terminals().await;
    let [watch] = active.as_slice() else {
        anyhow::bail!("Expected one live monitor, got {active:?}")
    };
    let id = &watch.process_id;
    let result = launch.requests()[1]
        .function_call_output_text("watch")
        .unwrap_or_default();
    assert!(result.contains(&format!("task_id {id}")), "{result}");
    let stop = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("r3"),
                ev_function_call("stop", "task_stop", &json!({"task_id":id}).to_string()),
                ev_completed("r3"),
            ]),
            sse(vec![
                ev_response_created("r4"),
                ev_assistant_message("m2", "Stopped."),
                ev_completed("r4"),
            ]),
        ],
    )
    .await;
    submit_turn(&test, "Stop watching").await?;
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;
    let result = stop.requests()[1]
        .function_call_output_text("stop")
        .unwrap_or_default();
    assert_eq!(
        serde_json::from_str::<Value>(&result)?["task_id"],
        json!(id)
    );
    assert!(test.codex.list_background_terminals().await.is_empty());
    let history = test.codex.list_background_terminals_with_history().await;
    assert!(
        matches!(history.as_slice(), [entry] if &entry.process_id == id && entry.ended_at_ms.is_some())
    );
    Ok(())
}
