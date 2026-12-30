use anyhow::Result;
use codex_app_server_protocol::CommandExecutionStatus;
use codex_app_server_protocol::ThreadItem;
use codex_core::TurnInputRequest;
use codex_features::Feature;
use codex_protocol::ThreadId;
use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::ModeKind;
use codex_protocol::config_types::Settings;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::SubagentTaskStatus;
use codex_protocol::protocol::ThreadHistoryMode;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::user_input::UserInput;
use codex_thread_store::ItemSortKey;
use codex_thread_store::ListItemsParams;
use codex_thread_store::SortDirection;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_completed_with_tokens;
use core_test_support::responses::ev_exec_command_call;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_once_match;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::sse_response;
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
use std::process::Command;
use std::time::Duration;

fn decoded_body(req: &wiremock::Request) -> Option<Vec<u8>> {
    let is_zstd = req
        .headers
        .get("content-encoding")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|entry| entry.trim().eq_ignore_ascii_case("zstd"))
        });
    if is_zstd {
        zstd::stream::decode_all(std::io::Cursor::new(&req.body)).ok()
    } else {
        Some(req.body.clone())
    }
}

const TASK_NOTIF_MARKER: &str = "[SYSTEM NOTIFICATION - NOT USER INPUT]";

fn body_contains(req: &wiremock::Request, needle: &str) -> bool {
    decoded_body(req)
        .and_then(|b| String::from_utf8(b).ok())
        .is_some_and(|s| s.contains(needle))
}

fn body_has_function_call_output(req: &wiremock::Request, call_id: &str) -> bool {
    decoded_body(req)
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("input").and_then(Value::as_array).cloned())
        .is_some_and(|items| {
            items.iter().any(|item| {
                item.get("type").and_then(Value::as_str) == Some("function_call_output")
                    && item.get("call_id").and_then(Value::as_str) == Some(call_id)
            })
        })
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

fn extract_agent_id(output: &str) -> String {
    output
        .lines()
        .find_map(|line| line.strip_prefix("agentId: "))
        .and_then(|rest| rest.split_whitespace().next())
        .map(ToString::to_string)
        .expect("expected agentId line in tool output")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreground_sync_agent_returns_result_usage_and_agent_id() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;

    let _parent_1 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_contains(req, "PARENT_SYNC_PROMPT") && !body_has_function_call_output(req, "ag-1")
        },
        sse(vec![
            ev_response_created("p-1"),
            ev_function_call(
                "ag-1",
                "agent",
                &json!({
                    "description": "Summarize repo",
                    "prompt": "CHILD_SYNC_PROMPT",
                    "run_in_background": false
                })
                .to_string(),
            ),
            ev_completed("p-1"),
        ]),
    )
    .await;

    let child_mock = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_contains(req, "CHILD_SYNC_PROMPT"),
        sse(vec![
            ev_response_created("c-1"),
            ev_assistant_message("c-msg-1", "CHILD_SYNC_ANSWER"),
            ev_completed_with_tokens("c-1", 420),
        ]),
    )
    .await;

    let parent_2 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_has_function_call_output(req, "ag-1"),
        sse(vec![
            ev_response_created("p-2"),
            ev_assistant_message("p-msg-2", "PARENT_DONE"),
            ev_completed("p-2"),
        ]),
    )
    .await;

    let test = test_codex()
        .with_config(|cfg| {
            let _ = cfg.features.enable(Feature::Collab);
        })
        .build_with_auto_env(&server)
        .await?;

    submit_turn(&test, "PARENT_SYNC_PROMPT").await?;
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;

    let child_req = child_mock.single_request();
    let child_body = child_req.body_json().to_string();
    assert!(!child_body.contains("PARENT_SYNC_PROMPT"));

    let output = parent_2
        .single_request()
        .function_call_output_text("ag-1")
        .expect("agent function output");
    assert!(output.contains("CHILD_SYNC_ANSWER"), "{output}");
    assert!(output.contains("agentId: "), "{output}");
    assert!(output.contains("<usage>"), "{output}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paginated_subagent_replays_shell_output_after_attach() -> Result<()> {
    skip_if_no_network!(Ok(()));
    for fork_context in [false, true] {
        let server = start_mock_server().await;
        let mock = mount_sse_sequence(
            &server,
            vec![
                sse(vec![
                    ev_response_created("parent"),
                    ev_function_call(
                        "spawn",
                        "agent",
                        &json!({
                            "description": "Check shell",
                            "prompt": "Run echo",
                            "fork_context": fork_context,
                            "run_in_background": false
                        })
                        .to_string(),
                    ),
                    ev_completed("parent"),
                ]),
                sse(vec![
                    ev_response_created("child"),
                    ev_exec_command_call("shell", "echo replay-marker"),
                    ev_completed("child"),
                ]),
                sse(vec![
                    ev_response_created("child-done"),
                    ev_assistant_message("child-answer", "Shell finished"),
                    ev_completed("child-done"),
                ]),
                sse(vec![
                    ev_response_created("parent-done"),
                    ev_assistant_message("parent-answer", "Done"),
                    ev_completed("parent-done"),
                ]),
            ],
        )
        .await;
        let test = test_codex()
            .with_history_mode(ThreadHistoryMode::Paginated)
            .with_config(|cfg| {
                let _ = cfg.features.enable(Feature::Collab);
            })
            .build_with_auto_env(&server)
            .await?;
        submit_turn(&test, "Delegate the shell check").await?;
        wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;
        let output = mock
            .requests()
            .last()
            .expect("parent follow-up")
            .function_call_output_text("spawn")
            .expect("agent output");
        let thread_id = ThreadId::from_string(&extract_agent_id(&output))?;
        let child = test.thread_manager.get_thread(thread_id).await?;
        child.flush_rollout().await?;
        // Read the same projected items as thread/items/list, after live events are gone.
        let page = test
            .thread_store
            .list_items(ListItemsParams {
                thread_id,
                turn_id: None,
                include_archived: true,
                cursor: None,
                page_size: 100,
                sort_direction: SortDirection::Desc,
                sort_key: ItemSortKey::CreatedAtOrdinal,
                after_updated_at_ordinal: None,
            })
            .await?;
        let items = page
            .items
            .iter()
            .map(|entry| serde_json::from_slice::<ThreadItem>(&entry.item_json))
            .collect::<Result<Vec<_>, _>>()?;
        assert!(
            items
                .iter()
                .any(|item| matches!(item, ThreadItem::CommandExecution {
            id, status: CommandExecutionStatus::Completed, aggregated_output: Some(text), ..
        } if id == "shell" && text.contains("replay-marker"))),
            "{items:?}"
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn parallel_agent_calls_run_concurrently_in_one_turn() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;

    let _parent_1 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_contains(req, "PARALLEL_PARENT")
                && !body_has_function_call_output(req, "ag-a")
                && !body_has_function_call_output(req, "ag-b")
        },
        sse(vec![
            ev_response_created("p-1"),
            ev_function_call(
                "ag-a",
                "agent",
                &json!({
                    "description": "Task A",
                    "prompt": "CHILD_A_TASK",
                    "subagent_type": "Explore",
                    "run_in_background": false
                })
                .to_string(),
            ),
            ev_function_call(
                "ag-b",
                "agent",
                &json!({
                    "description": "Task B",
                    "prompt": "CHILD_B_TASK",
                    "subagent_type": "Plan",
                    "run_in_background": false
                })
                .to_string(),
            ),
            ev_completed("p-1"),
        ]),
    )
    .await;

    let _child_a = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_contains(req, "CHILD_A_TASK"),
        sse(vec![
            ev_response_created("ca-1"),
            ev_assistant_message("ca-m", "RESULT_FROM_A"),
            ev_completed("ca-1"),
        ]),
    )
    .await;

    let _child_b = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_contains(req, "CHILD_B_TASK"),
        sse(vec![
            ev_response_created("cb-1"),
            ev_assistant_message("cb-m", "RESULT_FROM_B"),
            ev_completed("cb-1"),
        ]),
    )
    .await;

    let parent_2 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_has_function_call_output(req, "ag-a") && body_has_function_call_output(req, "ag-b")
        },
        sse(vec![
            ev_response_created("p-2"),
            ev_assistant_message("p-m", "BOTH_DONE"),
            ev_completed("p-2"),
        ]),
    )
    .await;

    let test = test_codex()
        .with_config(|cfg| {
            let _ = cfg.features.enable(Feature::Collab);
        })
        .build_with_auto_env(&server)
        .await?;

    submit_turn(&test, "PARALLEL_PARENT").await?;
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;

    let req = parent_2.single_request();
    assert!(
        req.function_call_output_text("ag-a")
            .unwrap_or_default()
            .contains("RESULT_FROM_A")
    );
    assert!(
        req.function_call_output_text("ag-b")
            .unwrap_or_default()
            .contains("RESULT_FROM_B")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_agent_launches_async_and_notifies_parent_on_completion() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;

    let _parent_1 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_contains(req, "BG_PARENT_PROMPT") && !body_has_function_call_output(req, "ag-bg")
        },
        sse(vec![
            ev_response_created("p-1"),
            ev_function_call(
                "ag-bg",
                "agent",
                &json!({
                    "description": "Background audit",
                    "prompt": "CHILD_BG_PROMPT",
                    "run_in_background": true
                })
                .to_string(),
            ),
            ev_completed("p-1"),
        ]),
    )
    .await;

    let parent_2 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_has_function_call_output(req, "ag-bg") && !body_contains(req, TASK_NOTIF_MARKER)
        },
        sse(vec![
            ev_response_created("p-2"),
            ev_assistant_message("p-m2", "LAUNCHED_BG"),
            ev_completed("p-2"),
        ]),
    )
    .await;

    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path_regex(".*/responses$"))
        .and(|req: &wiremock::Request| {
            body_contains(req, "CHILD_BG_PROMPT") && !body_contains(req, "BG_PARENT_PROMPT")
        })
        .respond_with(
            sse_response(sse(vec![
                ev_response_created("c-bg"),
                ev_assistant_message("c-bg-m", "BG_CHILD_FINISHED"),
                ev_completed("c-bg"),
            ]))
            .set_delay(Duration::from_millis(400)),
        )
        .expect(1)
        .mount(&server)
        .await;

    let parent_wakeup = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_contains(req, TASK_NOTIF_MARKER),
        sse(vec![
            ev_response_created("p-3"),
            ev_assistant_message("p-m3", "ACK_BG_NOTIFICATION"),
            ev_completed("p-3"),
        ]),
    )
    .await;

    let test = test_codex()
        .with_config(|cfg| {
            let _ = cfg.features.enable(Feature::Collab);
        })
        .build_with_auto_env(&server)
        .await?;

    submit_turn(&test, "BG_PARENT_PROMPT").await?;
    // First turn completes after async launch, second turn completes after <task-notification> wakeup.
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;

    let launch_out = parent_2
        .function_call_output_text("ag-bg")
        .expect("async launch output");
    assert!(
        launch_out.contains("Async agent launched successfully"),
        "{launch_out}"
    );

    let wakeup_body = parent_wakeup
        .requests()
        .into_iter()
        .map(|r| r.body_json().to_string())
        .find(|b| b.contains(TASK_NOTIF_MARKER))
        .expect("expected <task-notification> wakeup request");
    assert!(wakeup_body.contains("<task-notification>"), "{wakeup_body}");
    assert!(wakeup_body.contains("BG_CHILD_FINISHED"), "{wakeup_body}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ctrl_b_backgrounds_foreground_agent_mid_flight_and_delivers_notification() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;

    let _parent_1 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_contains(req, "CTRLB_PARENT") && !body_has_function_call_output(req, "ag-ctrlb")
        },
        sse(vec![
            ev_response_created("p-1"),
            ev_function_call(
                "ag-ctrlb",
                "agent",
                &json!({
                    "description": "Slow foreground agent",
                    "prompt": "CHILD_CTRLB_WORK",
                    "run_in_background": false
                })
                .to_string(),
            ),
            ev_completed("p-1"),
        ]),
    )
    .await;

    // Non-blocking delay gives the test deterministic time to press Ctrl+B while child is running.
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path_regex(".*/responses$"))
        .and(|req: &wiremock::Request| {
            body_contains(req, "CHILD_CTRLB_WORK") && !body_contains(req, "CTRLB_PARENT")
        })
        .respond_with(
            sse_response(sse(vec![
                ev_response_created("c-cb"),
                ev_assistant_message("c-cb-m", "CTRLB_CHILD_DONE"),
                ev_completed("c-cb"),
            ]))
            .set_delay(Duration::from_millis(700)),
        )
        .expect(1)
        .mount(&server)
        .await;

    let parent_2 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_has_function_call_output(req, "ag-ctrlb") && !body_contains(req, TASK_NOTIF_MARKER)
        },
        sse(vec![
            ev_response_created("p-2"),
            ev_assistant_message("p-m2", "MOVED_TO_BG"),
            ev_completed("p-2"),
        ]),
    )
    .await;

    let parent_wakeup = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_contains(req, TASK_NOTIF_MARKER),
        sse(vec![
            ev_response_created("p-3"),
            ev_assistant_message("p-m3", "RECEIVED_CTRLB_RESULT"),
            ev_completed("p-3"),
        ]),
    )
    .await;

    let test = test_codex()
        .with_config(|cfg| {
            let _ = cfg.features.enable(Feature::Collab);
        })
        .build_with_auto_env(&server)
        .await?;

    submit_turn(&test, "CTRLB_PARENT").await?;
    wait_for_event(&test.codex, |ev| {
        matches!(
            ev,
            EventMsg::SubagentTaskUpdated(u) if u.task.status == SubagentTaskStatus::Running
        )
    })
    .await;

    // Simulate user pressing Ctrl+B.
    let backgrounded = test.codex.background_foreground_terminals().await;
    assert!(
        backgrounded > 0,
        "Ctrl+B should background foreground subagent"
    );

    // First parent turn completes immediately with AsyncLaunched; second completes after wakeup.
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;
    let launch_out = parent_2
        .function_call_output_text("ag-ctrlb")
        .expect("backgrounded output");
    assert!(
        launch_out.contains("Async agent launched successfully"),
        "{launch_out}"
    );

    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;

    let wakeup_body = parent_wakeup
        .requests()
        .into_iter()
        .map(|r| r.body_json().to_string())
        .find(|b| b.contains(TASK_NOTIF_MARKER))
        .expect("expected <task-notification> wakeup request");
    assert!(wakeup_body.contains("<task-notification>"), "{wakeup_body}");
    assert!(wakeup_body.contains("CTRLB_CHILD_DONE"), "{wakeup_body}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explore_subagent_enforces_read_only_tool_filter() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;

    let _parent_1 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_contains(req, "EXPLORE_PARENT") && !body_has_function_call_output(req, "ag-exp")
        },
        sse(vec![
            ev_response_created("p-1"),
            ev_function_call(
                "ag-exp",
                "agent",
                &json!({
                    "description": "Read-only scan",
                    "prompt": "CHILD_EXPLORE_PROMPT",
                    "subagent_type": "Explore",
                    "run_in_background": false
                })
                .to_string(),
            ),
            ev_completed("p-1"),
        ]),
    )
    .await;

    let child_mock = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_contains(req, "CHILD_EXPLORE_PROMPT"),
        sse(vec![
            ev_response_created("c-exp"),
            ev_assistant_message("c-exp-m", "EXPLORE_REPORT"),
            ev_completed("c-exp"),
        ]),
    )
    .await;

    let _parent_2 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_has_function_call_output(req, "ag-exp"),
        sse(vec![
            ev_response_created("p-2"),
            ev_assistant_message("p-m2", "DONE"),
            ev_completed("p-2"),
        ]),
    )
    .await;

    let test = test_codex()
        .with_config(|cfg| {
            let _ = cfg.features.enable(Feature::Collab);
        })
        .build_with_auto_env(&server)
        .await?;

    submit_turn(&test, "EXPLORE_PARENT").await?;
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;

    let child_body = child_mock.single_request().body_json();
    let tool_names: Vec<String> = child_body
        .get("tools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|t| {
            t.get("name")
                .and_then(Value::as_str)
                .map(ToString::to_string)
        })
        .collect();
    assert!(
        !tool_names.iter().any(|n| n == "apply_patch"),
        "{tool_names:?}"
    );
    assert!(!tool_names.iter().any(|n| n == "agent"), "{tool_names:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn task_stop_cancels_running_background_subagent() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;

    let _parent_1 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_contains(req, "STOP_PARENT_1") && !body_has_function_call_output(req, "ag-stop")
        },
        sse(vec![
            ev_response_created("p-1"),
            ev_function_call(
                "ag-stop",
                "agent",
                &json!({
                    "description": "Long agent",
                    "prompt": "CHILD_STOP_ME",
                    "run_in_background": true
                })
                .to_string(),
            ),
            ev_completed("p-1"),
        ]),
    )
    .await;

    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path_regex(".*/responses$"))
        .and(|req: &wiremock::Request| {
            body_contains(req, "CHILD_STOP_ME") && !body_contains(req, "STOP_PARENT_1")
        })
        .respond_with(
            sse_response(sse(vec![
                ev_response_created("c-late"),
                ev_assistant_message("c-late-m", "SHOULD_NOT_COMPLETE"),
                ev_completed("c-late"),
            ]))
            .set_delay(Duration::from_secs(30)),
        )
        .mount(&server)
        .await;

    let parent_2 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_has_function_call_output(req, "ag-stop"),
        sse(vec![
            ev_response_created("p-2"),
            ev_assistant_message("p-m2", "BG_STARTED"),
            ev_completed("p-2"),
        ]),
    )
    .await;

    let test = test_codex()
        .with_config(|cfg| {
            let _ = cfg.features.enable(Feature::Collab);
        })
        .build_with_auto_env(&server)
        .await?;

    submit_turn(&test, "STOP_PARENT_1").await?;
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;

    let launch_out = parent_2
        .function_call_output_text("ag-stop")
        .expect("bg launch output");
    let agent_id = extract_agent_id(&launch_out);

    let _parent_3 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_contains(req, "STOP_PARENT_2") && !body_has_function_call_output(req, "ts-1")
        },
        sse(vec![
            ev_response_created("p-3"),
            ev_function_call(
                "ts-1",
                "task_stop",
                &json!({ "task_id": agent_id }).to_string(),
            ),
            ev_completed("p-3"),
        ]),
    )
    .await;

    let parent_4 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_has_function_call_output(req, "ts-1"),
        sse(vec![
            ev_response_created("p-4"),
            ev_assistant_message("p-m4", "STOPPED_IT"),
            ev_completed("p-4"),
        ]),
    )
    .await;

    submit_turn(&test, "STOP_PARENT_2").await?;
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;

    let stop_out = parent_4
        .function_call_output_text("ts-1")
        .expect("task_stop output");
    assert!(stop_out.contains("Successfully stopped"), "{stop_out}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_message_resumes_completed_agent_from_rollout() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;

    let _parent_1 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_contains(req, "RESUME_PARENT_1") && !body_has_function_call_output(req, "ag-r1")
        },
        sse(vec![
            ev_response_created("p-1"),
            ev_function_call(
                "ag-r1",
                "agent",
                &json!({
                    "description": "Initial analysis",
                    "prompt": "CHILD_INIT_PROMPT",
                    "run_in_background": false
                })
                .to_string(),
            ),
            ev_completed("p-1"),
        ]),
    )
    .await;

    let _child_1 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_contains(req, "CHILD_INIT_PROMPT") && !body_contains(req, "CHILD_FOLLOWUP_PROMPT")
        },
        sse(vec![
            ev_response_created("c-1"),
            ev_assistant_message("c-m1", "INIT_ANSWER"),
            ev_completed("c-1"),
        ]),
    )
    .await;

    let parent_2 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_has_function_call_output(req, "ag-r1"),
        sse(vec![
            ev_response_created("p-2"),
            ev_assistant_message("p-m2", "GOT_INIT"),
            ev_completed("p-2"),
        ]),
    )
    .await;

    let test = test_codex()
        .with_config(|cfg| {
            let _ = cfg.features.enable(Feature::Collab);
        })
        .build_with_auto_env(&server)
        .await?;

    submit_turn(&test, "RESUME_PARENT_1").await?;
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;

    let init_out = parent_2
        .function_call_output_text("ag-r1")
        .expect("init agent output");
    let agent_id = extract_agent_id(&init_out);

    let _parent_3 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_contains(req, "RESUME_PARENT_2") && !body_has_function_call_output(req, "sm-1")
        },
        sse(vec![
            ev_response_created("p-3"),
            ev_function_call(
                "sm-1",
                "send_message",
                &json!({
                    "to": agent_id,
                    "message": "CHILD_FOLLOWUP_PROMPT"
                })
                .to_string(),
            ),
            ev_completed("p-3"),
        ]),
    )
    .await;

    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path_regex(".*/responses$"))
        .and(|req: &wiremock::Request| {
            body_contains(req, "CHILD_FOLLOWUP_PROMPT") && !body_contains(req, "RESUME_PARENT_1")
        })
        .respond_with(
            sse_response(sse(vec![
                ev_response_created("c-2"),
                ev_assistant_message("c-m2", "FOLLOWUP_ANSWER"),
                ev_completed("c-2"),
            ]))
            .set_delay(Duration::from_millis(400)),
        )
        .expect(1)
        .mount(&server)
        .await;

    let parent_4 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_has_function_call_output(req, "sm-1") && !body_contains(req, TASK_NOTIF_MARKER)
        },
        sse(vec![
            ev_response_created("p-4"),
            ev_assistant_message("p-m4", "SENT_FOLLOWUP"),
            ev_completed("p-4"),
        ]),
    )
    .await;

    let parent_wakeup = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_contains(req, TASK_NOTIF_MARKER),
        sse(vec![
            ev_response_created("p-5"),
            ev_assistant_message("p-m5", "GOT_FOLLOWUP_NOTIF"),
            ev_completed("p-5"),
        ]),
    )
    .await;

    submit_turn(&test, "RESUME_PARENT_2").await?;
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;
    wait_for_event(&test.codex, |ev| matches!(ev, EventMsg::TurnComplete(_))).await;

    let sm_out = parent_4
        .function_call_output_text("sm-1")
        .expect("send_message output");
    assert!(sm_out.contains("resumed it in the background"), "{sm_out}");

    let wakeup_body = parent_wakeup
        .requests()
        .into_iter()
        .map(|r| r.body_json().to_string())
        .find(|b| b.contains(TASK_NOTIF_MARKER))
        .expect("expected <task-notification> wakeup request");
    assert!(wakeup_body.contains("<task-notification>"), "{wakeup_body}");
    assert!(wakeup_body.contains("FOLLOWUP_ANSWER"), "{wakeup_body}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worktree_isolation_cleans_up_when_unchanged() -> Result<()> {
    skip_if_no_network!(Ok(()));
    let server = start_mock_server().await;

    let _parent_1 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| {
            body_contains(req, "WT_PARENT") && !body_has_function_call_output(req, "ag-wt")
        },
        sse(vec![
            ev_response_created("p-1"),
            ev_function_call(
                "ag-wt",
                "agent",
                &json!({
                    "description": "Isolated check",
                    "prompt": "CHILD_WT_NOOP",
                    "isolation": "worktree",
                    "run_in_background": false
                })
                .to_string(),
            ),
            ev_completed("p-1"),
        ]),
    )
    .await;

    let _child = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_contains(req, "CHILD_WT_NOOP"),
        sse(vec![
            ev_response_created("c-wt"),
            ev_assistant_message("c-wt-m", "NO_CHANGES_NEEDED"),
            ev_completed("c-wt"),
        ]),
    )
    .await;

    let parent_2 = mount_sse_once_match(
        &server,
        |req: &wiremock::Request| body_has_function_call_output(req, "ag-wt"),
        sse(vec![
            ev_response_created("p-2"),
            ev_assistant_message("p-m2", "WT_DONE"),
            ev_completed("p-2"),
        ]),
    )
    .await;

    let test = test_codex()
        .with_config(|cfg| {
            let _ = cfg.features.enable(Feature::Collab);
        })
        .build_with_auto_env(&server)
        .await?;

    // Initialize a real git repo in the test workspace so worktree isolation activates.
    let cwd = test.cwd.path();
    let run_git = |args: &[&str]| -> Result<()> {
        let status = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "Codex Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Codex Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()?;
        assert!(status.success(), "git {args:?} failed");
        Ok(())
    };
    run_git(&["init"])?;
    std::fs::write(cwd.join("README.md"), "hello\n")?;
    run_git(&["add", "README.md"])?;
    run_git(&["commit", "-m", "init"])?;

    submit_turn(&test, "WT_PARENT").await?;
    let _ = wait_for_event_match(&test.codex, |ev| match ev {
        EventMsg::TurnComplete(_) => Some(()),
        _ => None,
    })
    .await;

    let out = parent_2
        .single_request()
        .function_call_output_text("ag-wt")
        .expect("worktree agent output");
    assert!(out.contains("NO_CHANGES_NEEDED"), "{out}");
    // Unchanged worktree must be automatically cleaned up and NOT reported as retained.
    assert!(!out.contains("worktreePath:"), "{out}");
    assert_eq!(test.codex.list_subagents().await.0.len(), 1);
    Ok(())
}
