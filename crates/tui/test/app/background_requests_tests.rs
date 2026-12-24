use super::*;
use crate::app::test_support::make_test_app;
use app_test_support::ChatGptAuthFixture;
use app_test_support::write_chatgpt_auth;
use codex_app_server_protocol::ThreadUsage;
use codex_config::types::AuthCredentialsStoreMode;
use codex_protocol::mcp::Tool;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn fetch_thread_usage_uses_app_server_auth_after_persisted_account_changes() {
    let mut app = make_test_app().await;
    let server = wiremock::MockServer::start().await;
    let thread_id = ThreadId::new();
    app.config.chatgpt_base_url = server.uri();
    app.config.cli_auth_credentials_store_mode = AuthCredentialsStoreMode::File;
    write_chatgpt_auth(
        app.config.codex_home.as_path(),
        ChatGptAuthFixture::new("chatgpt-token").account_id("account-123"),
        AuthCredentialsStoreMode::File,
    )
    .expect("write ChatGPT authentication");
    let app_server = crate::start_embedded_app_server_for_picker(&app.config)
        .await
        .expect("start authenticated embedded app server");
    write_chatgpt_auth(
        app.config.codex_home.as_path(),
        ChatGptAuthFixture::new("different-token").account_id("different-account"),
        AuthCredentialsStoreMode::File,
    )
    .expect("replace persisted ChatGPT authentication");

    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path(
            "/api/codex/usage/thread_usage/query",
        ))
        .and(wiremock::matchers::header(
            "authorization",
            "Bearer chatgpt-token",
        ))
        .and(wiremock::matchers::header(
            "chatgpt-account-id",
            "account-123",
        ))
        .and(wiremock::matchers::body_json(serde_json::json!({
            "thread_ids": [thread_id.to_string()]
        })))
        .respond_with(
            wiremock::ResponseTemplate::new(/*s*/ 200).set_body_json(serde_json::json!({
                "threads": [{
                    "thread_id": thread_id.to_string(),
                    "estimated_usage_credits_micros": 46_000_000,
                    "estimated_usage_usd_micros": 1_820_000
                }]
            })),
        )
        .expect(/*r*/ 1)
        .mount(&server)
        .await;

    assert_eq!(
        fetch_thread_usage(app_server.request_handle(), thread_id)
            .await
            .expect("read thread usage through the authenticated app server"),
        ThreadUsageOutcome::Available(ThreadUsage {
            thread_id: thread_id.to_string(),
            estimated_usage_credits_micros: 46_000_000,
            estimated_usage_usd_micros: Some(1_820_000),
            groups: Vec::new(),
        })
    );
}

#[test]
fn mcp_inventory_maps_prefix_tool_names_by_server() {
    let statuses = vec![
        McpServerStatus {
            tools_error: None,
            name: "docs".to_string(),
            runtime_status: None,
            plugin_id: None,
            server_info: None,
            tools: HashMap::from([(
                "list".to_string(),
                Tool {
                    description: None,
                    name: "list".to_string(),
                    title: None,
                    input_schema: serde_json::json!({"type": "object"}),
                    output_schema: None,
                    annotations: None,
                    icons: None,
                    meta: None,
                },
            )]),
            resources: Vec::new(),
            resource_templates: Vec::new(),
            auth_status: codex_app_server_protocol::McpAuthStatus::Unsupported,
        },
        McpServerStatus {
            tools_error: None,
            name: "disabled".to_string(),
            runtime_status: None,
            plugin_id: None,
            server_info: None,
            tools: HashMap::new(),
            resources: Vec::new(),
            resource_templates: Vec::new(),
            auth_status: codex_app_server_protocol::McpAuthStatus::Unsupported,
        },
    ];

    let (tools, resources, resource_templates, auth_statuses) =
        mcp_inventory_maps_from_statuses(statuses);
    let mut resource_names = resources.keys().cloned().collect::<Vec<_>>();
    resource_names.sort();
    let mut template_names = resource_templates.keys().cloned().collect::<Vec<_>>();
    template_names.sort();

    assert_eq!(
        tools.keys().cloned().collect::<Vec<_>>(),
        vec!["mcp__docs__list".to_string()]
    );
    assert_eq!(resource_names, vec!["disabled", "docs"]);
    assert_eq!(template_names, vec!["disabled", "docs"]);
    assert_eq!(
        auth_statuses.get("disabled"),
        Some(&McpAuthStatus::Unsupported)
    );
}

#[tokio::test]
async fn mcp_inventory_omits_thread_id_for_closed_agent_thread() {
    let mut app = make_test_app().await;
    let thread_id = ThreadId::new();
    app.active_thread_id = Some(thread_id);
    app.agent_navigation.upsert(
        thread_id, /*agent_nickname*/ None, /*agent_role*/ None, /*is_closed*/ false,
    );

    assert_eq!(
        app.mcp_inventory_request_thread_id(Some(thread_id)),
        Some(thread_id)
    );

    app.agent_navigation.mark_closed(thread_id);

    assert_eq!(app.mcp_inventory_request_thread_id(Some(thread_id)), None);
}

#[test]
fn build_feedback_upload_params_includes_thread_id_and_rollout_path() {
    let thread_id = ThreadId::new();
    let rollout_path = PathBuf::from("/tmp/rollout.jsonl");

    let params = build_feedback_upload_params(
        Some(thread_id),
        Some(rollout_path.clone()),
        FeedbackCategory::SafetyCheck,
        Some("needs follow-up".to_string()),
        Some("turn-123".to_string()),
        /*include_logs*/ true,
    );

    assert_eq!(params.classification, "safety_check");
    assert_eq!(params.reason, Some("needs follow-up".to_string()));
    assert_eq!(params.thread_id, Some(thread_id.to_string()));
    assert_eq!(
        params
            .tags
            .as_ref()
            .and_then(|tags| tags.get("turn_id"))
            .map(String::as_str),
        Some("turn-123")
    );
    assert_eq!(params.include_logs, true);
    assert_eq!(params.extra_log_files, Some(vec![rollout_path]));
}

#[test]
fn build_feedback_upload_params_omits_rollout_path_without_logs() {
    let params = build_feedback_upload_params(
        /*origin_thread_id*/ None,
        Some(PathBuf::from("/tmp/rollout.jsonl")),
        FeedbackCategory::GoodResult,
        /*reason*/ None,
        /*turn_id*/ None,
        /*include_logs*/ false,
    );

    assert_eq!(params.classification, "good_result");
    assert_eq!(params.reason, None);
    assert_eq!(params.thread_id, None);
    assert_eq!(params.tags, None);
    assert_eq!(params.include_logs, false);
    assert_eq!(params.extra_log_files, None);
}
