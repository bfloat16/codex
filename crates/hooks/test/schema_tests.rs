use super::INTERRUPT_INPUT_FIXTURE;
use super::INTERRUPT_OUTPUT_FIXTURE;
use super::InterruptCommandInput;
use super::NullableString;
use super::PERMISSION_REQUEST_INPUT_FIXTURE;
use super::PERMISSION_REQUEST_OUTPUT_FIXTURE;
use super::POST_COMPACT_INPUT_FIXTURE;
use super::POST_COMPACT_OUTPUT_FIXTURE;
use super::POST_TOOL_USE_INPUT_FIXTURE;
use super::POST_TOOL_USE_OUTPUT_FIXTURE;
use super::PRE_COMPACT_INPUT_FIXTURE;
use super::PRE_COMPACT_OUTPUT_FIXTURE;
use super::PRE_TOOL_USE_INPUT_FIXTURE;
use super::PRE_TOOL_USE_OUTPUT_FIXTURE;
use super::PermissionRequestCommandInput;
use super::PermissionRequestCommandOutputWire;
use super::PostCompactCommandInput;
use super::PostToolUseCommandInput;
use super::PostToolUseCommandOutputWire;
use super::PreCompactCommandInput;
use super::PreToolUseCommandInput;
use super::PreToolUseCommandOutputWire;
use super::SESSION_END_INPUT_FIXTURE;
use super::SESSION_START_INPUT_FIXTURE;
use super::SESSION_START_OUTPUT_FIXTURE;
use super::STOP_INPUT_FIXTURE;
use super::STOP_OUTPUT_FIXTURE;
use super::SUBAGENT_START_INPUT_FIXTURE;
use super::SUBAGENT_START_OUTPUT_FIXTURE;
use super::SUBAGENT_STOP_INPUT_FIXTURE;
use super::SUBAGENT_STOP_OUTPUT_FIXTURE;
use super::SessionStartCommandOutputWire;
use super::StopCommandInput;
use super::SubagentCommandInputFields;
use super::SubagentStartCommandInput;
use super::SubagentStartCommandOutputWire;
use super::SubagentStopCommandInput;
use super::USER_PROMPT_SUBMIT_INPUT_FIXTURE;
use super::USER_PROMPT_SUBMIT_OUTPUT_FIXTURE;
use super::UserPromptSubmitCommandInput;
use super::UserPromptSubmitCommandOutputWire;
use super::schema_json;
use super::write_schema_fixtures;
use crate::events::common::SubagentHookContext;
use pretty_assertions::assert_eq;
use schemars::JsonSchema;
use serde_json::Value;
use serde_json::json;
use tempfile::TempDir;

fn expected_fixture(name: &str) -> &'static str {
    match name {
        POST_TOOL_USE_INPUT_FIXTURE => {
            include_str!("../schema/generated/post-tool-use.command.input.schema.json")
        }
        POST_TOOL_USE_OUTPUT_FIXTURE => {
            include_str!("../schema/generated/post-tool-use.command.output.schema.json")
        }
        PERMISSION_REQUEST_INPUT_FIXTURE => {
            include_str!("../schema/generated/permission-request.command.input.schema.json")
        }
        PERMISSION_REQUEST_OUTPUT_FIXTURE => {
            include_str!("../schema/generated/permission-request.command.output.schema.json")
        }
        POST_COMPACT_INPUT_FIXTURE => {
            include_str!("../schema/generated/post-compact.command.input.schema.json")
        }
        POST_COMPACT_OUTPUT_FIXTURE => {
            include_str!("../schema/generated/post-compact.command.output.schema.json")
        }
        PRE_COMPACT_INPUT_FIXTURE => {
            include_str!("../schema/generated/pre-compact.command.input.schema.json")
        }
        PRE_COMPACT_OUTPUT_FIXTURE => {
            include_str!("../schema/generated/pre-compact.command.output.schema.json")
        }
        PRE_TOOL_USE_INPUT_FIXTURE => {
            include_str!("../schema/generated/pre-tool-use.command.input.schema.json")
        }
        PRE_TOOL_USE_OUTPUT_FIXTURE => {
            include_str!("../schema/generated/pre-tool-use.command.output.schema.json")
        }
        SESSION_START_INPUT_FIXTURE => {
            include_str!("../schema/generated/session-start.command.input.schema.json")
        }
        SESSION_START_OUTPUT_FIXTURE => {
            include_str!("../schema/generated/session-start.command.output.schema.json")
        }
        SESSION_END_INPUT_FIXTURE => {
            include_str!("../schema/generated/session-end.command.input.schema.json")
        }
        USER_PROMPT_SUBMIT_INPUT_FIXTURE => {
            include_str!("../schema/generated/user-prompt-submit.command.input.schema.json")
        }
        USER_PROMPT_SUBMIT_OUTPUT_FIXTURE => {
            include_str!("../schema/generated/user-prompt-submit.command.output.schema.json")
        }
        SUBAGENT_START_INPUT_FIXTURE => {
            include_str!("../schema/generated/subagent-start.command.input.schema.json")
        }
        SUBAGENT_START_OUTPUT_FIXTURE => {
            include_str!("../schema/generated/subagent-start.command.output.schema.json")
        }
        SUBAGENT_STOP_INPUT_FIXTURE => {
            include_str!("../schema/generated/subagent-stop.command.input.schema.json")
        }
        SUBAGENT_STOP_OUTPUT_FIXTURE => {
            include_str!("../schema/generated/subagent-stop.command.output.schema.json")
        }
        STOP_INPUT_FIXTURE => {
            include_str!("../schema/generated/stop.command.input.schema.json")
        }
        STOP_OUTPUT_FIXTURE => {
            include_str!("../schema/generated/stop.command.output.schema.json")
        }
        INTERRUPT_INPUT_FIXTURE => {
            include_str!("../schema/generated/interrupt.command.input.schema.json")
        }
        INTERRUPT_OUTPUT_FIXTURE => {
            include_str!("../schema/generated/interrupt.command.output.schema.json")
        }
        _ => panic!("unexpected fixture name: {name}"),
    }
}

fn normalize_newlines(value: &str) -> String {
    value.replace("\r\n", "\n")
}

fn assert_output_hook_event_name_const<T: JsonSchema>(definition: &str, expected: &str) {
    let schema: Value =
        serde_json::from_slice(&schema_json::<T>().expect("serialize hook output schema"))
            .expect("parse hook output schema");

    assert_eq!(
        schema["definitions"][definition]["properties"]["hookEventName"],
        json!({
            "const": expected,
            "type": "string",
        })
    );
}

#[test]
fn generated_hook_schemas_match_fixtures() {
    let temp_dir = TempDir::new().expect("create temp dir");
    let schema_root = temp_dir.path().join("schema");
    write_schema_fixtures(&schema_root).expect("write generated hook schemas");

    for fixture in [
        POST_TOOL_USE_INPUT_FIXTURE,
        POST_TOOL_USE_OUTPUT_FIXTURE,
        PERMISSION_REQUEST_INPUT_FIXTURE,
        PERMISSION_REQUEST_OUTPUT_FIXTURE,
        POST_COMPACT_INPUT_FIXTURE,
        POST_COMPACT_OUTPUT_FIXTURE,
        PRE_COMPACT_INPUT_FIXTURE,
        PRE_COMPACT_OUTPUT_FIXTURE,
        PRE_TOOL_USE_INPUT_FIXTURE,
        PRE_TOOL_USE_OUTPUT_FIXTURE,
        SESSION_START_INPUT_FIXTURE,
        SESSION_START_OUTPUT_FIXTURE,
        SESSION_END_INPUT_FIXTURE,
        USER_PROMPT_SUBMIT_INPUT_FIXTURE,
        USER_PROMPT_SUBMIT_OUTPUT_FIXTURE,
        SUBAGENT_START_INPUT_FIXTURE,
        SUBAGENT_START_OUTPUT_FIXTURE,
        SUBAGENT_STOP_INPUT_FIXTURE,
        SUBAGENT_STOP_OUTPUT_FIXTURE,
        STOP_INPUT_FIXTURE,
        STOP_OUTPUT_FIXTURE,
        INTERRUPT_INPUT_FIXTURE,
        INTERRUPT_OUTPUT_FIXTURE,
    ] {
        let expected = normalize_newlines(expected_fixture(fixture));
        let actual = std::fs::read_to_string(schema_root.join("generated").join(fixture))
            .unwrap_or_else(|err| panic!("read generated schema {fixture}: {err}"));
        let actual = normalize_newlines(&actual);
        assert_eq!(expected, actual, "fixture should match generated schema");
    }
}

#[test]
fn hook_specific_output_event_names_are_event_specific_in_output_schemas() {
    assert_output_hook_event_name_const::<PermissionRequestCommandOutputWire>(
        "PermissionRequestHookSpecificOutputWire",
        "PermissionRequest",
    );
    assert_output_hook_event_name_const::<PostToolUseCommandOutputWire>(
        "PostToolUseHookSpecificOutputWire",
        "PostToolUse",
    );
    assert_output_hook_event_name_const::<PreToolUseCommandOutputWire>(
        "PreToolUseHookSpecificOutputWire",
        "PreToolUse",
    );
    assert_output_hook_event_name_const::<SessionStartCommandOutputWire>(
        "SessionStartHookSpecificOutputWire",
        "SessionStart",
    );
    assert_output_hook_event_name_const::<SubagentStartCommandOutputWire>(
        "SubagentStartHookSpecificOutputWire",
        "SubagentStart",
    );
    assert_output_hook_event_name_const::<UserPromptSubmitCommandOutputWire>(
        "UserPromptSubmitHookSpecificOutputWire",
        "UserPromptSubmit",
    );
}

#[test]
fn turn_scoped_hook_inputs_include_codex_turn_id_extension() {
    // Codex intentionally diverges from Claude's public hook docs here so
    // internal hook consumers can key off the active turn.
    let pre_tool_use: Value = serde_json::from_slice(
        &schema_json::<PreToolUseCommandInput>().expect("serialize pre tool use input schema"),
    )
    .expect("parse pre tool use input schema");
    let post_tool_use: Value = serde_json::from_slice(
        &schema_json::<PostToolUseCommandInput>().expect("serialize post tool use input schema"),
    )
    .expect("parse post tool use input schema");
    let pre_compact: Value = serde_json::from_slice(
        &schema_json::<PreCompactCommandInput>().expect("serialize pre compact input schema"),
    )
    .expect("parse pre compact input schema");
    let post_compact: Value = serde_json::from_slice(
        &schema_json::<PostCompactCommandInput>().expect("serialize post compact input schema"),
    )
    .expect("parse post compact input schema");
    let permission_request: Value = serde_json::from_slice(
        &schema_json::<PermissionRequestCommandInput>()
            .expect("serialize permission request input schema"),
    )
    .expect("parse permission request input schema");
    let user_prompt_submit: Value = serde_json::from_slice(
        &schema_json::<UserPromptSubmitCommandInput>()
            .expect("serialize user prompt submit input schema"),
    )
    .expect("parse user prompt submit input schema");
    let subagent_start: Value = serde_json::from_slice(
        &schema_json::<SubagentStartCommandInput>().expect("serialize subagent start input schema"),
    )
    .expect("parse subagent start input schema");
    let subagent_stop: Value = serde_json::from_slice(
        &schema_json::<SubagentStopCommandInput>().expect("serialize subagent stop input schema"),
    )
    .expect("parse subagent stop input schema");
    let stop: Value = serde_json::from_slice(
        &schema_json::<StopCommandInput>().expect("serialize stop input schema"),
    )
    .expect("parse stop input schema");
    let interrupt: Value = serde_json::from_slice(
        &schema_json::<InterruptCommandInput>().expect("serialize interrupt input schema"),
    )
    .expect("parse interrupt input schema");

    for schema in [
        &pre_tool_use,
        &permission_request,
        &post_tool_use,
        &pre_compact,
        &post_compact,
        &user_prompt_submit,
        &subagent_start,
        &subagent_stop,
        &stop,
        &interrupt,
    ] {
        assert_eq!(schema["properties"]["turn_id"]["type"], "string");
        assert!(
            schema["required"]
                .as_array()
                .expect("schema required fields")
                .contains(&Value::String("turn_id".to_string()))
        );
    }
}

#[test]
fn subagent_context_fields_are_optional_for_hooks_that_run_inside_subagents() {
    let schemas = [
        schema_json::<PreToolUseCommandInput>().expect("serialize pre tool use input schema"),
        schema_json::<PermissionRequestCommandInput>()
            .expect("serialize permission request input schema"),
        schema_json::<PostToolUseCommandInput>().expect("serialize post tool use input schema"),
        schema_json::<PreCompactCommandInput>().expect("serialize pre compact input schema"),
        schema_json::<PostCompactCommandInput>().expect("serialize post compact input schema"),
        schema_json::<UserPromptSubmitCommandInput>()
            .expect("serialize user prompt submit input schema"),
    ];

    for schema in schemas {
        let schema: Value = serde_json::from_slice(&schema).expect("parse hook input schema");
        assert_eq!(schema["properties"]["agent_id"]["type"], "string");
        assert_eq!(schema["properties"]["agent_type"]["type"], "string");
        let required = schema["required"]
            .as_array()
            .expect("schema required fields");
        assert!(!required.contains(&Value::String("agent_id".to_string())));
        assert!(!required.contains(&Value::String("agent_type".to_string())));
    }
}

#[test]
fn subagent_context_fields_serialize_flat_and_omit_when_absent() {
    let subagent = SubagentCommandInputFields::from(Some(&SubagentHookContext {
        agent_id: "agent-1".to_string(),
        agent_type: "worker".to_string(),
    }));
    let input = PreToolUseCommandInput {
        session_id: "session-1".to_string(),
        turn_id: "turn-1".to_string(),
        agent_id: subagent.agent_id,
        agent_type: subagent.agent_type,
        transcript_path: NullableString::from_path(/*path*/ None),
        cwd: "/tmp".to_string(),
        hook_event_name: "PreToolUse".to_string(),
        model: "gpt-test".to_string(),
        permission_mode: "default".to_string(),
        tool_name: "Bash".to_string(),
        tool_input: json!({ "command": "echo hello" }),
        tool_use_id: "tool-1".to_string(),
    };

    assert_eq!(
        serde_json::to_value(input).expect("serialize subagent hook input"),
        json!({
            "session_id": "session-1",
            "turn_id": "turn-1",
            "agent_id": "agent-1",
            "agent_type": "worker",
            "transcript_path": null,
            "cwd": "/tmp",
            "hook_event_name": "PreToolUse",
            "model": "gpt-test",
            "permission_mode": "default",
            "tool_name": "Bash",
            "tool_input": { "command": "echo hello" },
            "tool_use_id": "tool-1",
        })
    );

    let root_input = PreToolUseCommandInput {
        session_id: "session-1".to_string(),
        turn_id: "turn-1".to_string(),
        agent_id: None,
        agent_type: None,
        transcript_path: NullableString::from_path(/*path*/ None),
        cwd: "/tmp".to_string(),
        hook_event_name: "PreToolUse".to_string(),
        model: "gpt-test".to_string(),
        permission_mode: "default".to_string(),
        tool_name: "Bash".to_string(),
        tool_input: json!({ "command": "echo hello" }),
        tool_use_id: "tool-1".to_string(),
    };
    let root_input = serde_json::to_value(root_input).expect("serialize root hook input");
    assert_eq!(root_input.get("agent_id"), None);
    assert_eq!(root_input.get("agent_type"), None);
}
