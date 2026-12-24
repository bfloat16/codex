use super::*;
use codex_tools::JsonSchema;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;

#[test]
fn create_tool_search_tool_deduplicates_and_renders_enabled_sources() {
    assert_eq!(
        create_tool_search_tool(
            &[
                ToolSearchSourceInfo {
                    name: "Google Drive".to_string(),
                    description: Some(
                        "Use Google Drive as the single entrypoint for Drive, Docs, Sheets, and Slides work."
                            .to_string(),
                    ),
                },
                ToolSearchSourceInfo {
                    name: "Google Drive".to_string(),
                    description: None,
                },
                ToolSearchSourceInfo {
                    name: "docs".to_string(),
                    description: None,
                },
            ],
            /*default_limit*/ 8,
            ToolSearchSourceListing::Include,
        ),
        ToolSpec::ToolSearch {
            execution: "client".to_string(),
            description: "# Tool discovery\n\nSearches over deferred tool metadata with BM25 and exposes matching tools for the next model call.\n\nYou have access to tools from the following sources:\n- Google Drive: Use Google Drive as the single entrypoint for Drive, Docs, Sheets, and Slides work.\n- docs\nSome of the tools may not have been provided to you upfront, and you should use this tool (`tool_search`) to search for the required tools. For MCP tool discovery, always use `tool_search` instead of `list_mcp_resources` or `list_mcp_resource_templates`.".to_string(),
            parameters: JsonSchema::object(BTreeMap::from([
                    (
                        "limit".to_string(),
                        JsonSchema::number(Some(
                                "Maximum number of tools to return. Defaults to 8."
                                    .to_string(),
                            ),),
                    ),
                    (
                        "query".to_string(),
                        JsonSchema::string(Some("Search query for deferred tools.".to_string()),),
                    ),
                ]), Some(vec!["query".to_string()]), Some(false.into())),
        }
    );
}

#[test]
fn create_tool_search_tool_omits_sources_when_world_state_advertises_them() {
    let ToolSpec::ToolSearch { description, .. } = create_tool_search_tool(
        &[ToolSearchSourceInfo {
            name: "Google Drive".to_string(),
            description: Some("Search files and documents.".to_string()),
        }],
        /*default_limit*/ 8,
        ToolSearchSourceListing::Omit,
    ) else {
        panic!("expected tool search spec");
    };

    assert!(!description.contains("You have access to tools from the following sources"));
    assert!(!description.contains("Google Drive"));
    assert!(description.contains("use this tool (`tool_search`) to search"));
}

#[test]
fn create_tool_search_tool_bounds_aggregate_source_descriptions() {
    let long_description = "🦀".repeat(20_000);
    let sources = (0..8)
        .map(|index| ToolSearchSourceInfo {
            name: format!("source-{index:02}"),
            description: Some(long_description.clone()),
        })
        .collect::<Vec<_>>();
    let ToolSpec::ToolSearch { description, .. } = create_tool_search_tool(
        &sources,
        /*default_limit*/ 8,
        ToolSearchSourceListing::Include,
    ) else {
        panic!("expected tool search spec");
    };

    let (_, source_section) = description
        .split_once("You have access to tools from the following sources:\n")
        .expect("tool search should retain its source introduction");
    let (source_descriptions, _) = source_section
        .split_once("\nSome of the tools may not have been provided to you upfront")
        .expect("tool search should retain its discovery instructions");
    assert!(source_descriptions.len() <= MAX_TOOL_SEARCH_SOURCE_DESCRIPTION_BYTES);
    assert!(source_descriptions.starts_with("- source-00: 🦀"));
    assert!(source_descriptions.contains(&long_description));
    let advertised_names = source_descriptions
        .lines()
        .map(|line| {
            let source = line
                .strip_prefix("- ")
                .expect("each source should be a complete list item");
            source
                .split_once(": ")
                .map_or(source, |(name, _)| name)
                .to_string()
        })
        .collect::<Vec<_>>();
    let expected_names = (0..8)
        .map(|index| format!("source-{index:02}"))
        .collect::<Vec<_>>();
    assert_eq!(advertised_names, expected_names);
    assert!(description.contains("always use `tool_search`"));
}
