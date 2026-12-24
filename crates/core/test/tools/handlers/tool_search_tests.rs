use super::*;
use crate::tools::handlers::DynamicToolHandler;
use crate::tools::handlers::McpHandler;
use crate::tools::registry::ToolExposure;
use codex_mcp::ToolInfo;
use codex_protocol::dynamic_tools::DynamicToolFunctionSpec;
use codex_protocol::dynamic_tools::DynamicToolNamespaceSpec;
use codex_tools::ResponsesApiNamespace;
use codex_tools::ResponsesApiNamespaceTool;
use codex_tools::ResponsesApiTool;
use pretty_assertions::assert_eq;
use rmcp::model::Tool;
use std::sync::Arc;

#[test]
fn cache_reuses_immutable_handlers_and_rebuilds_for_current_registry_changes() {
    let cache = ToolSearchHandlerCache::default();
    let runtime: Arc<dyn CoreToolRuntime> = Arc::new(
        McpHandler::new(tool_info("calendar", "create_event", "Create events"))
            .expect("MCP tool should convert"),
    );
    let mut registry = ToolRegistry::default();
    registry.register_trusted_with_exposure(Arc::clone(&runtime), ToolExposure::Deferred);

    let first = cache.get_or_build(&registry, ToolSearchSourceListing::Include);
    let second = cache.get_or_build(&registry, ToolSearchSourceListing::Include);
    assert!(Arc::ptr_eq(&first, &second));

    let without_sources = cache.get_or_build(&registry, ToolSearchSourceListing::Omit);
    assert!(!Arc::ptr_eq(&first, &without_sources));

    let mut replacement_registry = ToolRegistry::default();
    let replacement = Arc::new(
        McpHandler::new(tool_info("calendar", "create_event", "Create events"))
            .expect("replacement MCP tool should convert"),
    );
    replacement_registry.register_trusted_with_exposure(replacement, ToolExposure::Deferred);
    let replacement = cache.get_or_build(&replacement_registry, ToolSearchSourceListing::Omit);
    assert!(!Arc::ptr_eq(&without_sources, &replacement));

    let mut disabled_registry = ToolRegistry::default();
    disabled_registry.register_trusted_with_exposure(runtime, ToolExposure::Direct);
    let disabled = cache.get_or_build(&disabled_registry, ToolSearchSourceListing::Omit);
    assert!(!Arc::ptr_eq(&replacement, &disabled));
    assert!(disabled.search_infos.is_empty());
}

#[test]
fn cache_rechecks_dynamic_tool_metadata_while_reusing_immutable_mcp_handlers() {
    let cache = ToolSearchHandlerCache::default();
    let mcp_runtime: Arc<dyn CoreToolRuntime> = Arc::new(
        McpHandler::new(tool_info("calendar", "create_event", "Create events"))
            .expect("MCP tool should convert"),
    );
    let mut dynamic_tool = DynamicToolFunctionSpec {
        name: "lookup".to_string(),
        description: "Search current records".to_string(),
        input_schema: serde_json::json!({"type": "object", "properties": {}}),
        defer_loading: true,
    };

    let mut first_registry = ToolRegistry::default();
    first_registry.register_trusted_with_exposure(Arc::clone(&mcp_runtime), ToolExposure::Deferred);
    first_registry.register_external_with_exposure(
        Arc::new(DynamicToolHandler::new(&dynamic_tool).expect("dynamic tool should convert")),
        ToolExposure::Deferred,
    );
    let first = cache.get_or_build(&first_registry, ToolSearchSourceListing::Include);

    let mut equivalent_registry = ToolRegistry::default();
    equivalent_registry
        .register_trusted_with_exposure(Arc::clone(&mcp_runtime), ToolExposure::Deferred);
    equivalent_registry.register_external_with_exposure(
        Arc::new(DynamicToolHandler::new(&dynamic_tool).expect("dynamic tool should convert")),
        ToolExposure::Deferred,
    );
    let equivalent = cache.get_or_build(&equivalent_registry, ToolSearchSourceListing::Include);
    assert!(Arc::ptr_eq(&first, &equivalent));

    dynamic_tool.description = "Search refreshed records".to_string();
    let mut refreshed_registry = ToolRegistry::default();
    refreshed_registry.register_trusted_with_exposure(mcp_runtime, ToolExposure::Deferred);
    refreshed_registry.register_external_with_exposure(
        Arc::new(DynamicToolHandler::new(&dynamic_tool).expect("dynamic tool should convert")),
        ToolExposure::Deferred,
    );
    let refreshed = cache.get_or_build(&refreshed_registry, ToolSearchSourceListing::Include);
    assert!(!Arc::ptr_eq(&first, &refreshed));
    assert!(
        refreshed.search_infos[1]
            .entry
            .search_text
            .contains("refreshed")
    );
}

#[test]
fn mixed_search_results_coalesce_mcp_namespaces() {
    let dynamic_namespace = DynamicToolNamespaceSpec {
        name: "codex_app".to_string(),
        description: "Tools in the codex_app namespace.".to_string(),
        tools: Vec::new(),
    };
    let dynamic_tools = [DynamicToolFunctionSpec {
        name: "automation_update".to_string(),
        description: "Create, update, view, or delete recurring automations.".to_string(),
        input_schema: serde_json::json!({
            "type": "object",
            "properties": {
                "mode": { "type": "string" },
            },
            "required": ["mode"],
            "additionalProperties": false,
        }),
        defer_loading: true,
    }];
    let mcp_tools = [
        tool_info("calendar", "create_event", "Create events"),
        tool_info("calendar", "list_events", "List events"),
    ];
    let mut search_infos = mcp_tools
        .iter()
        .map(|tool| {
            McpHandler::new(tool.clone())
                .expect("MCP tool should convert")
                .search_info()
                .expect("MCP handler should return search info")
        })
        .collect::<Vec<_>>();
    search_infos.extend(dynamic_tools.iter().map(|tool| {
        DynamicToolHandler::new_in_namespace(&dynamic_namespace, tool)
            .expect("dynamic tool should convert")
            .search_info()
            .expect("dynamic handler should return search info")
    }));
    let handler = ToolSearchHandler::new(search_infos, ToolSearchSourceListing::Include);
    let results = [
        &handler.search_infos[0].entry,
        &handler.search_infos[2].entry,
        &handler.search_infos[1].entry,
    ];

    let tools = handler
        .search_output_tools(results)
        .expect("mixed search output should serialize");

    assert_eq!(
        tools,
        vec![
            LoadableToolSpec::Namespace(ResponsesApiNamespace {
                name: "mcp__calendar".to_string(),
                description: "Tools in the mcp__calendar namespace.".to_string(),
                tools: vec![
                    ResponsesApiNamespaceTool::Function(ResponsesApiTool {
                        name: "create_event".to_string(),
                        description: "Create events desktop tool".to_string(),
                        strict: false,
                        defer_loading: Some(true),
                        parameters: codex_tools::JsonSchema::object(
                            Default::default(),
                            /*required*/ None,
                            Some(false.into()),
                        ),
                        output_schema: None,
                    }),
                    ResponsesApiNamespaceTool::Function(ResponsesApiTool {
                        name: "list_events".to_string(),
                        description: "List events desktop tool".to_string(),
                        strict: false,
                        defer_loading: Some(true),
                        parameters: codex_tools::JsonSchema::object(
                            Default::default(),
                            /*required*/ None,
                            Some(false.into()),
                        ),
                        output_schema: None,
                    }),
                ],
            }),
            LoadableToolSpec::Namespace(ResponsesApiNamespace {
                name: "codex_app".to_string(),
                description: "Tools in the codex_app namespace.".to_string(),
                tools: vec![ResponsesApiNamespaceTool::Function(ResponsesApiTool {
                    name: "automation_update".to_string(),
                    description: "Create, update, view, or delete recurring automations."
                        .to_string(),
                    strict: false,
                    defer_loading: Some(true),
                    parameters: codex_tools::JsonSchema::object(
                        std::collections::BTreeMap::from([(
                            "mode".to_string(),
                            codex_tools::JsonSchema::string(/*description*/ None),
                        )]),
                        Some(vec!["mode".to_string()]),
                        Some(false.into()),
                    ),
                    output_schema: None,
                })],
            }),
        ],
    );
}

fn tool_info(server_name: &str, tool_name: &str, description_prefix: &str) -> ToolInfo {
    ToolInfo {
        server_name: server_name.to_string(),
        supports_parallel_tool_calls: false,
        server_origin: None,
        callable_name: tool_name.to_string(),
        callable_namespace: format!("mcp__{server_name}"),
        namespace_description: None,
        tool: Tool::new(
            tool_name.to_string(),
            format!("{description_prefix} desktop tool"),
            Arc::new(rmcp::model::object(serde_json::json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false,
            }))),
        ),
        openai_file_input_optional_fields: Default::default(),
        connector_id: None,
        connector_name: None,
        plugin_display_names: Vec::new(),
    }
}
