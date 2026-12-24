use super::generated_hook_schemas;
use pretty_assertions::assert_eq;

#[test]
fn loads_generated_hook_schemas() {
    let schemas = generated_hook_schemas();

    assert_eq!(schemas.post_tool_use_command_input["type"], "object");
    assert_eq!(schemas.post_tool_use_command_output["type"], "object");
    assert_eq!(schemas.permission_request_command_input["type"], "object");
    assert_eq!(schemas.permission_request_command_output["type"], "object");
    assert_eq!(schemas.post_compact_command_input["type"], "object");
    assert_eq!(schemas.post_compact_command_output["type"], "object");
    assert_eq!(schemas.pre_tool_use_command_input["type"], "object");
    assert_eq!(schemas.pre_tool_use_command_output["type"], "object");
    assert_eq!(schemas.pre_compact_command_input["type"], "object");
    assert_eq!(schemas.pre_compact_command_output["type"], "object");
    assert_eq!(schemas.session_start_command_input["type"], "object");
    assert_eq!(schemas.session_start_command_output["type"], "object");
    assert_eq!(schemas.session_end_command_input["type"], "object");
    assert_eq!(schemas.subagent_start_command_input["type"], "object");
    assert_eq!(schemas.subagent_start_command_output["type"], "object");
    assert_eq!(schemas.subagent_stop_command_input["type"], "object");
    assert_eq!(schemas.subagent_stop_command_output["type"], "object");
    assert_eq!(schemas.user_prompt_submit_command_input["type"], "object");
    assert_eq!(schemas.user_prompt_submit_command_output["type"], "object");
    assert_eq!(schemas.stop_command_input["type"], "object");
    assert_eq!(schemas.stop_command_output["type"], "object");
    assert_eq!(schemas.interrupt_command_input["type"], "object");
    assert_eq!(schemas.interrupt_command_output["type"], "object");
}
