use super::*;
use pretty_assertions::assert_eq;

fn auth_failure_result() -> CallToolResult {
    CallToolResult {
        content: vec![serde_json::json!({
            "type": "text",
            "text": "Connector reauthentication required",
        })],
        structured_content: None,
        is_error: Some(true),
        meta: Some(serde_json::json!({
            MCP_TOOL_CODEX_APPS_META_KEY: {
                CONNECTOR_AUTH_FAILURE_META_KEY: {
                    CONNECTOR_AUTH_FAILURE_IS_AUTH_FAILURE_KEY: true,
                    CONNECTOR_AUTH_FAILURE_AUTH_REASON_KEY: "reauthentication_required",
                    CONNECTOR_AUTH_FAILURE_CONNECTOR_ID_KEY: "connector_calendar",
                    "connector_name": "Untrusted Calendar",
                    CONNECTOR_AUTH_FAILURE_LINK_ID_KEY: "link_123",
                    CONNECTOR_AUTH_FAILURE_ERROR_CODE_KEY: "UNAUTHORIZED",
                    CONNECTOR_AUTH_FAILURE_ERROR_HTTP_STATUS_CODE_KEY: 401,
                    CONNECTOR_AUTH_FAILURE_ERROR_ACTION_KEY: "TRIGGER_REAUTHENTICATION",
                },
            },
        })),
    }
}

#[test]
fn parses_auth_failure_from_trusted_connector_metadata() {
    assert_eq!(
        connector_auth_failure_from_tool_result(
            &auth_failure_result(),
            Some("connector_calendar"),
            Some("Google Calendar"),
            Some("https://chatgpt.com/apps/google-calendar/connector_calendar".to_string()),
        ),
        Some(CodexAppsConnectorAuthFailure {
            connector_id: "connector_calendar".to_string(),
            connector_name: "Google Calendar".to_string(),
            install_url: "https://chatgpt.com/apps/google-calendar/connector_calendar".to_string(),
            auth_reason: Some("reauthentication_required".to_string()),
            link_id: Some("link_123".to_string()),
            error_code: Some("UNAUTHORIZED".to_string()),
            error_http_status_code: Some(401),
            error_action: Some("TRIGGER_REAUTHENTICATION".to_string()),
        })
    );
}

#[test]
fn rejects_missing_or_mismatched_connector_ids() {
    assert_eq!(
        connector_auth_failure_from_tool_result(
            &auth_failure_result(),
            /*connector_id*/ None,
            Some("Google Calendar"),
            Some("https://chatgpt.com/apps/google-calendar/connector_calendar".to_string()),
        ),
        None
    );
    assert_eq!(
        connector_auth_failure_from_tool_result(
            &auth_failure_result(),
            Some("connector_drive"),
            Some("Google Drive"),
            Some("https://chatgpt.com/apps/google-drive/connector_drive".to_string()),
        ),
        None
    );
}

#[test]
fn builds_url_elicitation_payload() {
    let auth_failure = connector_auth_failure_from_tool_result(
        &auth_failure_result(),
        Some("connector_calendar"),
        Some("Google Calendar"),
        Some("https://chatgpt.com/apps/google-calendar/connector_calendar".to_string()),
    )
    .expect("auth failure");

    assert_eq!(
        build_auth_elicitation("call_123", &auth_failure),
        CodexAppsAuthElicitation {
            meta: serde_json::json!({
                MCP_TOOL_CODEX_APPS_META_KEY: {
                    CONNECTOR_AUTH_FAILURE_META_KEY: {
                        CONNECTOR_AUTH_FAILURE_IS_AUTH_FAILURE_KEY: true,
                        CONNECTOR_AUTH_FAILURE_CONNECTOR_ID_KEY: "connector_calendar",
                        "connector_name": "Google Calendar",
                        "install_url":
                            "https://chatgpt.com/apps/google-calendar/connector_calendar",
                        CONNECTOR_AUTH_FAILURE_AUTH_REASON_KEY: "reauthentication_required",
                        CONNECTOR_AUTH_FAILURE_LINK_ID_KEY: "link_123",
                        CONNECTOR_AUTH_FAILURE_ERROR_CODE_KEY: "UNAUTHORIZED",
                        CONNECTOR_AUTH_FAILURE_ERROR_HTTP_STATUS_CODE_KEY: 401,
                        CONNECTOR_AUTH_FAILURE_ERROR_ACTION_KEY: "TRIGGER_REAUTHENTICATION",
                    },
                },
            }),
            message: "Reconnect Google Calendar on ChatGPT to restore access for this request."
                .to_string(),
            url: "https://chatgpt.com/apps/google-calendar/connector_calendar".to_string(),
            elicitation_id: "codex_apps_auth_call_123".to_string(),
        }
    );
}

#[test]
fn builds_auth_elicitation_plan() {
    let plan = build_auth_elicitation_plan(
        "call_123",
        &auth_failure_result(),
        Some("connector_calendar"),
        Some("Google Calendar"),
        Some("https://chatgpt.com/apps/google-calendar/connector_calendar".to_string()),
    )
    .expect("auth elicitation plan");

    assert_eq!(plan.auth_failure.connector_name, "Google Calendar");
    assert_eq!(plan.elicitation.elicitation_id, "codex_apps_auth_call_123");
}
