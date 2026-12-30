#![cfg(not(target_os = "windows"))]
#![allow(clippy::unwrap_used)]

use anyhow::Result;
use codex_config::test_support::CloudConfigBundleFixture;
use codex_config::types::AppToolApproval;
use codex_core::TurnInputRequest;
use codex_core::config::Config;
use codex_features::Feature;
use codex_history::RolloutItem;
use codex_protocol::approvals::ElicitationRequest;
use codex_protocol::config_types::ApprovalsReviewer;
use codex_protocol::config_types::CollaborationMode;
use codex_protocol::config_types::ModeKind;
use codex_protocol::config_types::Settings;
use codex_protocol::items::McpToolCallStatus;
use codex_protocol::items::TurnItem;
use codex_protocol::models::NetworkPermissions;
use codex_protocol::models::PermissionProfile;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::ElicitationAction;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::Op;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::protocol::TurnEnvironmentSelections;
use codex_protocol::request_permissions::PermissionGrantScope;
use codex_protocol::request_permissions::RequestPermissionProfile;
use codex_protocol::request_permissions::RequestPermissionsResponse;
use codex_protocol::request_user_input::RequestUserInputAnswer;
use codex_protocol::request_user_input::RequestUserInputResponse;
use codex_protocol::user_input::UserInput;
use core_test_support::PathExt;
use core_test_support::apps_test_server::AppsTestServer;
use core_test_support::apps_test_server::LINK_ID;
use core_test_support::apps_test_server::SEARCH_CALENDAR_CREATE_TOOL;
use core_test_support::apps_test_server::SEARCH_CALENDAR_LIST_TOOL;
use core_test_support::apps_test_server::SEARCH_CALENDAR_NAMESPACE;
use core_test_support::apps_test_server::recorded_apps_tool_call_by_call_id;
use core_test_support::apps_test_server::recorded_apps_tool_calls;
use core_test_support::apps_test_server::search_capable_apps_builder;
use core_test_support::responses::assert_root_turn;
use core_test_support::responses::ev_assistant_message;
use core_test_support::responses::ev_completed;
use core_test_support::responses::ev_function_call;
use core_test_support::responses::ev_function_call_with_namespace;
use core_test_support::responses::ev_response_created;
use core_test_support::responses::mount_sse_sequence;
use core_test_support::responses::sse;
use core_test_support::responses::start_mock_server;
use core_test_support::skip_if_no_network;
use core_test_support::test_codex::TestCodex;
use core_test_support::test_codex::turn_permission_fields;
use core_test_support::wait_for_event;
use core_test_support::wait_for_event_match;
use pretty_assertions::assert_eq;
use serde_json::Value;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use test_case::test_case;
use wiremock::Mock;
use wiremock::Request;
use wiremock::ResponseTemplate;
use wiremock::matchers::body_partial_json;
use wiremock::matchers::method;
use wiremock::matchers::path_regex;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_session_approval_is_scoped_to_tool_link_id() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let has_link_selector = Arc::new(Mutex::new(true));
    let lists_link_selector = Arc::clone(&has_link_selector);
    Mock::given(method("POST"))
        .and(path_regex("^/api/codex/ps/mcp/?$"))
        .and(body_partial_json(json!({ "method": "tools/list" })))
        .respond_with(move |request: &Request| {
            let body: Value = serde_json::from_slice(&request.body).expect("valid tools/list");
            let mut tool = json!({
                "name": "calendar_create_event",
                "description": "Create a calendar event.",
                "annotations": { "readOnlyHint": false },
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "title": { "type": "string" },
                        "starts_at": { "type": "string" }
                    },
                    "required": ["title", "starts_at"]
                },
                "_meta": {
                    "connector_id": "calendar",
                    "connector_name": "Calendar",
                    "_codex_apps": {
                        "resource_uri": "connector://calendar/tools/calendar_create_event",
                        "contains_mcp_source": true,
                        "connector_id": "calendar"
                    }
                }
            });
            if *lists_link_selector.lock().unwrap() {
                // The catalog account stays fixed while each call selects its account.
                tool["_meta"]["link_id"] = json!("link_a");
                tool["_meta"]["_codex_apps"]["requires_explicit_link_id"] = json!(true);
                tool["inputSchema"]["properties"]["link_id"] = json!({ "type": "string" });
                tool["inputSchema"]["required"] = json!(["title", "starts_at", "link_id"]);
            }
            ResponseTemplate::new(/*status*/ 200).set_body_json(json!({
                "jsonrpc": "2.0",
                "id": body["id"],
                "result": { "tools": [tool] }
            }))
        })
        .with_priority(/*priority*/ 1)
        .mount(&server)
        .await;

    let cases = [
        (Some("link_a"), true),
        (Some("link_b"), true),
        (None, true),
        (Some("link_a"), false),
    ];
    let responses = mount_sse_sequence(
        &server,
        cases
            .iter()
            .enumerate()
            .flat_map(|(index, (selected_link_id, _))| {
                let call_id = format!("calendar-call-{index}");
                let mut calendar_args = json!({
                    "title": "Lunch",
                    "starts_at": "2026-03-10T12:00:00Z"
                });
                if let Some(selected_link_id) = selected_link_id {
                    calendar_args["link_id"] = json!(selected_link_id);
                }
                [
                    sse(vec![
                        ev_response_created(&call_id),
                        ev_function_call_with_namespace(
                            &call_id,
                            SEARCH_CALENDAR_NAMESPACE,
                            SEARCH_CALENDAR_CREATE_TOOL,
                            &calendar_args.to_string(),
                        ),
                        ev_completed(&call_id),
                    ]),
                    sse(vec![
                        ev_response_created("resp-done"),
                        ev_assistant_message("msg-done", "done"),
                        ev_completed("resp-done"),
                    ]),
                ]
            })
            .collect(),
    )
    .await;
    let test = search_capable_apps_builder(apps_server.chatgpt_base_url)
        .with_config(move |config| {
            set_calendar_approval_mode(config, AppToolApproval::Auto);
            config.approvals_reviewer = ApprovalsReviewer::User;
            config
                .features
                .enable(Feature::ToolCallMcpElicitation)
                .expect("test config should allow feature update");
        })
        .build_with_auto_env(&server)
        .await?;

    for (index, (selected_link_id, expects_prompt)) in cases.into_iter().enumerate() {
        *has_link_selector.lock().unwrap() = selected_link_id.is_some();
        // Reconnect to publish the account selector or legacy metadata without a link.
        test.codex.submit(Op::RefreshMcpServers).await?;
        submit_user_turn(
            &test,
            "Use [$calendar](app://calendar) to create a calendar event.",
            AskForApproval::OnRequest,
            PermissionProfile::Disabled,
            /*collaboration_mode*/ None,
        )
        .await?;
        let event = wait_for_event(&test.codex, |event| {
            matches!(
                event,
                EventMsg::ElicitationRequest(_) | EventMsg::TurnComplete(_)
            )
        })
        .await;
        assert_eq!(
            matches!(event, EventMsg::ElicitationRequest(_)),
            expects_prompt,
            "unexpected approval for call {index} with link {selected_link_id:?}"
        );
        if let EventMsg::ElicitationRequest(request) = event {
            test.codex
                .submit(Op::ResolveElicitation {
                    server_name: request.server_name,
                    request_id: request.id,
                    decision: ElicitationAction::Accept,
                    content: None,
                    meta: Some(json!({ "persist": "session" })),
                })
                .await?;
            wait_for_event(&test.codex, |event| {
                matches!(event, EventMsg::TurnComplete(_))
            })
            .await;
        }
    }

    let requests = responses.requests();
    assert_eq!(requests.len(), cases.len() * 2);
    for (index, request) in requests.iter().skip(1).step_by(2).enumerate() {
        let call_id = format!("calendar-call-{index}");
        let output = request
            .function_call_output_text(&call_id)
            .expect("MCP tool output");
        let (_, result) = output.split_once("\nOutput:\n").expect("MCP output header");
        let result: Value = serde_json::from_str(result)?;
        let mut expected_result = json!({
            "_codex_apps": {
                "call_id": call_id,
                "connector_id": "calendar",
                "contains_mcp_source": true,
                "resource_uri": "connector://calendar/tools/calendar_create_event"
            }
        });
        if cases[index].0.is_some() {
            expected_result["_codex_apps"]["requires_explicit_link_id"] = json!(true);
        }
        assert_eq!(result, expected_result);
    }
    Ok(())
}

fn set_calendar_approval_mode(config: &mut Config, approval_mode: AppToolApproval) {
    let approval_mode = match approval_mode {
        AppToolApproval::Auto => "auto",
        AppToolApproval::Prompt => "prompt",
        AppToolApproval::Writes => "writes",
        AppToolApproval::Approve => "approve",
    };
    let user_config_path = config.codex_home.join("config.toml").abs();
    let user_config = toml::from_str(&format!(
        r#"
[apps.calendar]
default_tools_approval_mode = "{approval_mode}"
"#
    ))
    .expect("apps config should parse");
    config.config_layer_stack = config
        .config_layer_stack
        .with_user_config(&user_config_path, user_config)
        .expect("apps user config should be valid");
}

fn set_default_app_approval_mode_and_reviewer(
    config: &mut Config,
    approval_mode: AppToolApproval,
    default_approvals_reviewer: ApprovalsReviewer,
) {
    let approval_mode = match approval_mode {
        AppToolApproval::Auto => "auto",
        AppToolApproval::Prompt => "prompt",
        AppToolApproval::Writes => "writes",
        AppToolApproval::Approve => "approve",
    };
    let user_config_path = config.codex_home.join("config.toml").abs();
    let user_config = toml::from_str(&format!(
        r#"
[apps._default]
approvals_reviewer = "{default_approvals_reviewer}"
default_tools_approval_mode = "{approval_mode}"
"#
    ))
    .expect("apps config should parse");
    config.config_layer_stack = config
        .config_layer_stack
        .with_user_config(&user_config_path, user_config)
        .expect("apps user config should be valid");
}

async fn submit_user_turn(
    test: &TestCodex,
    text: &str,
    approval_policy: AskForApproval,
    permission_profile: PermissionProfile,
    collaboration_mode: Option<CollaborationMode>,
) -> Result<()> {
    let session_model = test.session_configured.model.clone();
    let (sandbox_policy, permission_profile) =
        turn_permission_fields(permission_profile, test.cwd.path());
    test.codex
        .start_or_steer_turn(
            TurnInputRequest::user_input(vec![UserInput::Text {
                text: text.to_string(),
                text_elements: Vec::new(),
            }])
            .with_thread_settings(ThreadSettingsOverrides {
                environments: Some(TurnEnvironmentSelections::new(
                    test.config.cwd.clone(),
                    vec![test.executor_environment().selection().clone()],
                )),
                approval_policy: Some(approval_policy),
                sandbox_policy: Some(sandbox_policy),
                permission_profile,
                collaboration_mode: collaboration_mode.or({
                    Some(CollaborationMode {
                        mode: ModeKind::Default,
                        settings: Settings {
                            model: session_model,
                            reasoning_effort: None,
                            developer_instructions: None,
                        },
                    })
                }),
                ..Default::default()
            }),
        )
        .await?;
    Ok(())
}

async fn wait_for_mcp_tool_call_item(
    test: &TestCodex,
    call_id: &str,
    status: McpToolCallStatus,
) -> Option<bool> {
    wait_for_event_match(&test.codex, |event| {
        let item = match event {
            EventMsg::ItemStarted(event) => &event.item,
            EventMsg::ItemCompleted(event) => &event.item,
            _ => return None,
        };
        let TurnItem::McpToolCall(item) = item else {
            return None;
        };
        (item.id == call_id && item.status == status).then_some(item.read_only_hint)
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[test_case(false; "without strict auto review")]
#[test_case(true; "with strict auto review")]
async fn approved_mcp_tool_call_metadata_records_prior_user_input_request(
    strict_auto_review: bool,
) -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let call_id = "calendar-call-approval";
    let originating_item_id = "fc_calendar_approval_origin";
    let calendar_args = serde_json::to_string(&json!({
        "title": "Lunch",
        "starts_at": "2026-03-10T12:00:00Z"
    }))?;
    let mut response_sequence = Vec::new();
    if strict_auto_review {
        let requested_permissions = RequestPermissionProfile {
            network: Some(NetworkPermissions {
                enabled: Some(true),
            }),
            ..Default::default()
        };
        let request_permissions_args = json!({
            "reason": "Enable strict auto review before the MCP approval",
            "permissions": requested_permissions,
        });
        response_sequence.push(sse(vec![
            ev_response_created("resp-permissions"),
            ev_function_call(
                "calendar-strict-permissions",
                "request_permissions",
                &serde_json::to_string(&request_permissions_args)?,
            ),
            ev_completed("resp-permissions"),
        ]));
    }
    let mut calendar_call = ev_function_call_with_namespace(
        call_id,
        SEARCH_CALENDAR_NAMESPACE,
        SEARCH_CALENDAR_CREATE_TOOL,
        &calendar_args,
    );
    calendar_call["item"]["id"] = json!(originating_item_id);
    response_sequence.push(sse(vec![
        ev_response_created("resp-1"),
        calendar_call,
        ev_completed("resp-1"),
    ]));
    if strict_auto_review {
        response_sequence.push(sse(vec![
            ev_response_created("resp-guardian-review"),
            ev_assistant_message(
                "msg-guardian-review",
                &json!({
                    "risk_level": "low",
                    "user_authorization": "high",
                    "outcome": "allow",
                    "rationale": "Creating this calendar event is low risk.",
                })
                .to_string(),
            ),
            ev_completed("resp-guardian-review"),
        ]));
    }
    response_sequence.push(sse(vec![
        ev_response_created("resp-2"),
        ev_assistant_message("msg-1", "done"),
        ev_completed("resp-2"),
    ]));
    let mock = mount_sse_sequence(&server, response_sequence).await;

    let mut builder = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_config(move |config| {
            // The permission grant needs user review before strict review applies to the turn.
            config.approvals_reviewer = if strict_auto_review {
                ApprovalsReviewer::User
            } else {
                ApprovalsReviewer::AutoReview
            };
            config
                .features
                .enable(Feature::ToolCallMcpElicitation)
                .expect("test config should allow feature update");
            if strict_auto_review {
                config
                    .features
                    .enable(Feature::RequestPermissionsTool)
                    .expect("test config should allow feature update");
            }
            set_default_app_approval_mode_and_reviewer(
                config,
                AppToolApproval::Prompt,
                ApprovalsReviewer::User,
            );
        });
    let test = builder.build(&server).await?;

    submit_user_turn(
        &test,
        "Use [$calendar](app://calendar) to create a calendar event.",
        AskForApproval::OnRequest,
        PermissionProfile::Disabled,
        /*collaboration_mode*/ None,
    )
    .await?;

    if strict_auto_review {
        let event = wait_for_event(&test.codex, |event| {
            matches!(
                event,
                EventMsg::RequestPermissions(_) | EventMsg::TurnComplete(_)
            )
        })
        .await;
        let EventMsg::RequestPermissions(request) = event else {
            panic!("expected permission request before MCP approval, received {event:?}");
        };
        assert_eq!(request.call_id, "calendar-strict-permissions");
        test.codex
            .submit(Op::RequestPermissionsResponse {
                id: request.call_id,
                response: RequestPermissionsResponse {
                    permissions: request.permissions,
                    scope: PermissionGrantScope::Turn,
                    strict_auto_review: true,
                },
            })
            .await?;
    }

    let EventMsg::McpToolCallBegin(begin) = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::McpToolCallBegin(_))
    })
    .await
    else {
        unreachable!("event guard guarantees McpToolCallBegin");
    };
    assert_eq!(begin.call_id, call_id);

    if !strict_auto_review {
        let EventMsg::ElicitationRequest(request) = wait_for_event(&test.codex, |event| {
            matches!(
                event,
                EventMsg::ElicitationRequest(_) | EventMsg::TurnComplete(_)
            )
        })
        .await
        else {
            panic!("expected apps._default user to route the app approval to the user");
        };

        test.codex
            .submit(Op::ResolveElicitation {
                server_name: request.server_name,
                request_id: request.id,
                decision: ElicitationAction::Accept,
                content: None,
                meta: None,
            })
            .await?;
    }

    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    let response_requests = mock.requests();
    assert_eq!(
        response_requests.len(),
        2 + 2 * usize::from(strict_auto_review)
    );
    let response_body = response_requests[0].body_json();
    let turn_id = response_body["client_metadata"]["turn_id"]
        .as_str()
        .expect("Responses request turn id");
    assert_root_turn(&response_body, Some(turn_id))?;
    let apps_tool_call = recorded_apps_tool_call_by_call_id(&server, call_id).await;
    let mcp_turn_metadata = apps_tool_call
        .pointer("/params/_meta/x-codex-turn-metadata")
        .expect("MCP tools/call turn metadata");
    assert_eq!(
        mcp_turn_metadata["codex_version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        (
            mcp_turn_metadata.get("root_turn_id"),
            mcp_turn_metadata.get("parent_turn_id"),
        ),
        (None, None)
    );

    assert_eq!(
        apps_tool_call.pointer("/params/_meta/callId"),
        Some(&json!(call_id))
    );
    assert_eq!(
        apps_tool_call.pointer("/params/_meta/itemId"),
        Some(&json!(originating_item_id))
    );
    assert_eq!(
        apps_tool_call
            .pointer("/params/_meta/x-codex-turn-metadata/user_input_requested_during_turn"),
        (!strict_auto_review).then_some(&json!(true))
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_tool_call_metadata_records_prior_request_user_input_tool() -> Result<()> {
    skip_if_no_network!(Ok(()));

    let server = start_mock_server().await;
    let apps_server = AppsTestServer::mount(&server).await?;
    let request_user_input_call_id = "user-input-call";
    let calendar_call_id = "calendar-call-after-user-input";
    let request_user_input_args = json!({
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
    let calendar_args = serde_json::to_string(&json!({
        "title": "Lunch",
        "starts_at": "2026-03-10T12:00:00Z"
    }))?;
    let mock = mount_sse_sequence(
        &server,
        vec![
            sse(vec![
                ev_response_created("resp-1"),
                ev_function_call(
                    request_user_input_call_id,
                    "ask_user_question",
                    &request_user_input_args,
                ),
                ev_completed("resp-1"),
            ]),
            sse(vec![
                ev_response_created("resp-2"),
                ev_function_call_with_namespace(
                    calendar_call_id,
                    SEARCH_CALENDAR_NAMESPACE,
                    SEARCH_CALENDAR_CREATE_TOOL,
                    &calendar_args,
                ),
                ev_completed("resp-2"),
            ]),
            sse(vec![
                ev_response_created("resp-3"),
                ev_assistant_message("msg-1", "done"),
                ev_completed("resp-3"),
            ]),
        ],
    )
    .await;

    let mut builder = search_capable_apps_builder(apps_server.chatgpt_base_url.clone())
        .with_config(|config| {
            set_calendar_approval_mode(config, AppToolApproval::Approve);
        });
    let test = builder.build(&server).await?;

    submit_user_turn(
        &test,
        "Ask for confirmation, then create a calendar event.",
        AskForApproval::Never,
        PermissionProfile::Disabled,
        Some(CollaborationMode {
            mode: ModeKind::Plan,
            settings: Settings {
                model: test.session_configured.model.clone(),
                reasoning_effort: None,
                developer_instructions: None,
            },
        }),
    )
    .await?;

    let request = wait_for_event_match(&test.codex, |event| match event {
        EventMsg::RequestUserInput(request) => Some(request.clone()),
        _ => None,
    })
    .await;
    assert_eq!(request.call_id, request_user_input_call_id);

    test.codex
        .submit(Op::UserInputAnswer {
            id: request.turn_id,
            response: RequestUserInputResponse {
                answers: HashMap::from([(
                    "Proceed with the plan?".to_string(),
                    RequestUserInputAnswer {
                        answers: vec!["Yes (Recommended)".to_string()],
                        notes: None,
                    },
                )]),
                ..Default::default()
            },
        })
        .await?;

    let EventMsg::McpToolCallBegin(begin) = wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::McpToolCallBegin(_))
    })
    .await
    else {
        unreachable!("event guard guarantees McpToolCallBegin");
    };
    assert_eq!(begin.call_id, calendar_call_id);

    wait_for_event(&test.codex, |event| {
        matches!(event, EventMsg::TurnComplete(_))
    })
    .await;

    assert_eq!(mock.requests().len(), 3);
    let apps_tool_call = recorded_apps_tool_call_by_call_id(&server, calendar_call_id).await;

    assert_eq!(
        apps_tool_call
            .pointer("/params/_meta/x-codex-turn-metadata/user_input_requested_during_turn"),
        Some(&json!(true))
    );

    Ok(())
}
