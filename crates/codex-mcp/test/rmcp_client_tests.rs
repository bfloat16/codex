use super::*;
use codex_protocol::mcp::MCP_APP_UI_EXTENSION_ID;
use codex_protocol::mcp::OPENAI_FORM_EXTENSION_ID;
use pretty_assertions::assert_eq;
use rmcp::model::JsonObject;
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
