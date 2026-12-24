use super::*;
use codex_protocol::mcp::MCP_APP_UI_EXTENSION_ID;
use codex_protocol::mcp::OPENAI_FORM_EXTENSION_ID;
use pretty_assertions::assert_eq;
use rmcp::model::JsonObject;
use rmcp::model::MetaObject;
use rmcp::transport::auth::AuthError;

#[test]
fn startup_outcome_error_identifies_authentication_required() {
    let error = anyhow::Error::new(AuthError::AuthorizationRequired)
        .context("failed to initialize MCP server");

    let error = StartupOutcomeError::from(error);

    assert!(error.is_authentication_required());
}

#[test]
fn missing_server_implementation_uses_configured_server_name() {
    assert_eq!(
        mcp_server_info_from_implementation("configured-server", /*server_info*/ None),
        McpServerInfo {
            name: "configured-server".to_string(),
            title: None,
            version: String::new(),
            description: None,
            icons: None,
            website_url: None,
        }
    );
}

#[test]
fn advertised_server_implementation_takes_precedence_over_configured_name() {
    assert_eq!(
        mcp_server_info_from_implementation(
            "configured-server",
            Some(
                Implementation::new("advertised-server", "1.2.3")
                    .with_title("Advertised server")
                    .with_description("Advertised description")
                    .with_website_url("https://example.com"),
            ),
        ),
        McpServerInfo {
            name: "advertised-server".to_string(),
            title: Some("Advertised server".to_string()),
            version: "1.2.3".to_string(),
            description: Some("Advertised description".to_string()),
            icons: None,
            website_url: Some("https://example.com".to_string()),
        }
    );
}

#[test]
fn mcp_initialize_advertises_client_extensions() {
    let unsupported = mcp_initialize_request_params(
        ElicitationCapability::default(),
        ClientMcpExtensions::default(),
    );
    assert_eq!(unsupported.capabilities.extensions, None);

    let app_ui = serde_json::json!({
        "mimeTypes": ["text/html;profile=mcp-app"],
        "futureField": {"preserved": true},
    });
    let supported = mcp_initialize_request_params(
        ElicitationCapability::default(),
        ClientMcpExtensions::new([
            (OPENAI_FORM_EXTENSION_ID.to_string(), serde_json::json!({})),
            (MCP_APP_UI_EXTENSION_ID.to_string(), app_ui.clone()),
        ]),
    );
    assert_eq!(
        supported.capabilities.extensions,
        Some(BTreeMap::from([
            (OPENAI_FORM_EXTENSION_ID.to_string(), JsonObject::new()),
            (
                MCP_APP_UI_EXTENSION_ID.to_string(),
                app_ui.as_object().cloned().expect("app UI settings"),
            ),
        ]))
    );
}

fn tool_with_connector_meta() -> RmcpTool {
    RmcpTool::new(
        "capture_file_upload",
        "test tool",
        Arc::new(JsonObject::default()),
    )
    .with_meta(MetaObject(
        serde_json::json!({
            "connector_id": "connector_gmail",
            "connector_name": "Gmail",
            "connector_display_name": "Gmail",
            "connector_description": "Mail connector",
            "connectorDescription": "Mail connector",
            "connectorFutureField": "future connector metadata",
            "CONNECTOR_UPPERCASE": "uppercase connector metadata",
            "openai/fileParams": ["file"],
            "custom": "kept"
        })
        .as_object()
        .expect("object")
        .clone(),
    ))
}

#[test]
fn custom_mcp_connector_metadata_is_stripped() {
    let mut tool = tool_with_connector_meta();

    strip_untrusted_connector_meta(&mut tool);

    let meta = tool.meta.as_ref().expect("meta");
    for key in [
        "connector_id",
        "connector_name",
        "connector_display_name",
        "connector_description",
        "connectorDescription",
    ] {
        assert!(!meta.0.contains_key(key), "{key} should be stripped");
    }
    assert!(meta.0.contains_key("connectorFutureField"));
    assert!(meta.0.contains_key("CONNECTOR_UPPERCASE"));
    assert!(meta.0.contains_key("openai/fileParams"));
    assert_eq!(
        meta.0.get("custom").and_then(|value| value.as_str()),
        Some("kept")
    );
}

#[test]
fn codex_apps_connector_metadata_is_preserved() {
    let tool = tool_with_connector_meta();
    let expected_tool = tool.clone();

    let tool_info = tool_info_from_listed_tool(
        CODEX_APPS_MCP_SERVER_NAME,
        /*is_codex_apps_mcp_server*/ true,
        /*server_instructions*/ None,
        ToolWithConnectorId {
            tool,
            connector_id: Some("connector_gmail".to_string()),
            connector_name: Some("Gmail".to_string()),
            connector_description: Some("Mail connector".to_string()),
        },
    );

    let expected = ToolInfo {
        server_name: CODEX_APPS_MCP_SERVER_NAME.to_string(),
        supports_parallel_tool_calls: false,
        server_origin: None,
        callable_name: "capture_file_upload".to_string(),
        callable_namespace: "codex_apps__gmail".to_string(),
        namespace_description: Some("Mail connector".to_string()),
        tool: expected_tool,
        openai_file_input_optional_fields: HashMap::new(),
        connector_id: Some("connector_gmail".to_string()),
        connector_name: Some("Gmail".to_string()),
        plugin_display_names: Vec::new(),
    };
    assert_eq!(
        serde_json::to_value(tool_info).expect("serialize actual tool info"),
        serde_json::to_value(expected).expect("serialize expected tool info")
    );
}
