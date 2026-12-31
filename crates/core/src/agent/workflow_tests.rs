use super::configure_child;
use super::validate_output;
use crate::agent::AgentToolFilter;
use crate::config::test_config;
use pretty_assertions::assert_eq;
use serde_json::json;

#[test]
fn validates_nested_workflow_results() {
    let schema = json!({
        "type": "object",
        "properties": {
            "rows": {
                "type": "array", "minItems": 1,
                "items": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "integer"},
                        "state": {"enum": ["open", "closed", null]}
                    },
                    "required": ["id"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["rows"]
    });
    assert_eq!(
        validate_output(&schema, r#"{"rows":[{"id":2,"state":null},{"id":3}]}"#),
        Ok(())
    );
    for text in [
        "unstructured",
        "null",
        "{}",
        r#"{"rows":[]}"#,
        r#"{"rows":[{}]}"#,
        r#"{"rows":[{"id":1.5}]}"#,
        r#"{"rows":[{"id":2,"state":"unknown"}]}"#,
        r#"{"rows":[{"id":3,"extra":true}]}"#,
    ] {
        assert!(validate_output(&schema, text).is_err(), "{text}");
    }
}

#[tokio::test]
async fn workflow_restrictions_extend_role_rules_and_require_an_enforceable_filter() {
    let mut config = test_config().await;
    let deny = vec!["mcp__repo.write".to_string()];
    assert!(configure_child(&mut config, /*schema*/ None, deny.clone()).is_err());
    config.agent_tool_filter = Some(AgentToolFilter {
        allowed_tools: Some(vec!["read".into(), "write".into(), "agent".into()]),
        disallowed_tools: vec!["agent".into()],
    });
    config.developer_instructions = Some("Role instructions".into());
    assert!(configure_child(&mut config, /*schema*/ None, vec!["write(*)".into()]).is_err());
    configure_child(&mut config, /*schema*/ None, deny).unwrap();
    let filter = config.agent_tool_filter.unwrap();
    assert!(filter.allows("read"));
    assert!(!filter.allows("agent"));
    assert!(!filter.allows("exec_command"));
    assert!(!filter.allows_any(&["write", "mcp__repo.WRITE"]));
    let instructions = config.developer_instructions.unwrap();
    assert!(instructions.starts_with("Role instructions"));
    assert!(instructions.contains("raw data"));
}
