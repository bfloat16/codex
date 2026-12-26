use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::handlers::unified_exec::ExecCommandArgs;

pub(crate) fn emit_metric_for_tool_read(_invocation: &ToolInvocation, _success: bool) {}

pub(crate) fn shell_script_for_invocation(invocation: &ToolInvocation) -> Option<String> {
    let ToolPayload::Function { arguments } = &invocation.payload else {
        return None;
    };

    if !invocation.tool_name.is_default_namespace() {
        return None;
    }

    match invocation.tool_name.name.as_str() {
        "exec_command" => serde_json::from_str::<ExecCommandArgs>(arguments)
            .ok()
            .map(|params| params.cmd),
        _ => None,
    }
}
