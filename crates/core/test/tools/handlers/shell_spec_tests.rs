use super::*;
use pretty_assertions::assert_eq;
use std::collections::BTreeMap;

fn windows_shell_guidance_description(guidance: WindowsShellGuidance) -> String {
    format!("\n\n{}", guidance.description())
}

fn has_parameter(tool: &ToolSpec, parameter_name: &str) -> bool {
    serde_json::to_value(tool)
        .expect("tool spec should serialize")
        .pointer(&format!("/parameters/properties/{parameter_name}"))
        .is_some()
}

#[test]
fn exec_command_tool_matches_expected_spec() {
    let tool = create_exec_command_tool(CommandToolOptions {
        allow_login_shell: true,
        exec_permission_approvals_enabled: false,
    });

    let description = if cfg!(windows) {
        format!(
            "Runs a command in a PTY, returning output or a session ID for ongoing interaction.{}",
            windows_shell_guidance_description(WindowsShellGuidance::Generic)
        )
    } else {
        "Runs a command in a PTY, returning output or a session ID for ongoing interaction."
            .to_string()
    };
    let default_timeout_ms = crate::unified_exec::default_exec_timeout_ms();
    let max_timeout_ms = crate::unified_exec::max_exec_timeout_ms();
    let yield_time_ms_description = if cfg!(windows) {
        format!(
            "Wait up to this long before moving a running command to the background and returning its session ID and output file. Ordinary commands default to {default_timeout_ms} ms (max {max_timeout_ms} ms). Commands that finish sooner return immediately. Interactive sessions (tty: true) default to 10000 ms and cap at 30000 ms. The minimum on Windows is 10000 ms. Background commands send a <task-notification> on completion. Until then, treat output as partial. Do not rerun the command, poll, or sleep."
        )
    } else {
        format!(
            "Wait up to this long before moving a running command to the background and returning its session ID and output file. Ordinary commands default to {default_timeout_ms} ms (max {max_timeout_ms} ms). Commands that finish sooner return immediately. Interactive sessions (tty: true) default to 10000 ms and cap at 30000 ms. Minimum 250 ms. Background commands send a <task-notification> on completion. Until then, treat output as partial. Do not rerun the command, poll, or sleep."
        )
    };

    let mut properties = BTreeMap::from([
        (
            "cmd".to_string(),
            JsonSchema::string(Some("Shell command to execute.".to_string())),
        ),
        (
            "workdir".to_string(),
            JsonSchema::string(Some(
                    "Working directory for the command. Defaults to the turn cwd."
                        .to_string(),
                )),
        ),
        (
            "shell".to_string(),
            JsonSchema::string(Some(
                "Shell binary to launch. Omit to use the default shell reported in <environment_context>."
                    .to_string(),
            )),
        ),
        (
            "tty".to_string(),
            JsonSchema::boolean(Some(
                    "True allocates a PTY for the command; false or omitted uses plain pipes."
                        .to_string(),
                )),
        ),
        (
            "yield_time_ms".to_string(),
            JsonSchema::number(Some(yield_time_ms_description)),
        ),
        (
            "run_in_background".to_string(),
            JsonSchema::boolean(Some(
                "Set to true to start a one-shot command in the background and immediately receive its session ID and output file path. Continue independent work. When only waiting for the result remains, stop and call `yield` alone, or end your turn if you are the main agent. You will be woken automatically either way."
                    .to_string(),
            )),
        ),
        (
            "max_output_tokens".to_string(),
            JsonSchema::number(Some(
                    "Output token budget. Defaults to 10000 tokens; larger requests may be capped by policy.".to_string(),
                )),
        ),
        (
            "login".to_string(),
            JsonSchema::boolean(Some(
                    "True runs the shell with -l/-i semantics; false disables them. Defaults to true.".to_string(),
                )),
        ),
    ]);
    properties.extend(create_approval_parameters(
        /*exec_permission_approvals_enabled*/ false,
    ));

    assert_eq!(
        tool,
        ToolSpec::Function(ResponsesApiTool {
            name: "exec_command".to_string(),
            description,
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(
                properties,
                Some(vec!["cmd".to_string()]),
                Some(false.into())
            ),
            output_schema: Some(unified_exec_output_schema()),
        })
    );
}

#[test]
fn exec_command_tool_can_hide_shell_parameter() {
    let tool = create_exec_command_tool_with_environment_id(
        CommandToolOptions {
            allow_login_shell: true,
            exec_permission_approvals_enabled: false,
        },
        /*include_environment_id*/ false,
        /*include_shell_parameter*/ false,
        cfg!(windows).then_some(WindowsShellGuidance::Generic),
    );

    assert!(!has_parameter(&tool, "shell"));
    assert!(has_parameter(&tool, "cmd"));
}

#[test]
fn windows_shell_guidance_distinguishes_git_bash_and_powershell() {
    let options = CommandToolOptions {
        allow_login_shell: true,
        exec_permission_approvals_enabled: false,
    };
    let ToolSpec::Function(git_bash) = create_exec_command_tool_with_environment_id(
        options,
        /*include_environment_id*/ false,
        /*include_shell_parameter*/ true,
        Some(WindowsShellGuidance::GitBash),
    ) else {
        panic!("expected function tool");
    };
    let ToolSpec::Function(powershell) = create_exec_command_tool_with_environment_id(
        options,
        /*include_environment_id*/ false,
        /*include_shell_parameter*/ true,
        Some(WindowsShellGuidance::PowerShell),
    ) else {
        panic!("expected function tool");
    };

    assert!(git_bash.description.contains("Use Bash syntax"));
    assert!(git_bash.description.contains("`C:\\repo`"));
    assert!(!git_bash.description.contains("prefer native PowerShell"));
    assert!(powershell.description.contains("Use PowerShell syntax"));
    assert!(powershell.description.contains("`Remove-Item`"));
}

#[test]
fn write_stdin_tool_matches_expected_spec() {
    let tool = create_write_stdin_tool();

    let properties = BTreeMap::from([
        (
            "session_id".to_string(),
            JsonSchema::number(Some(
                "Identifier of the running unified exec session.".to_string(),
            )),
        ),
        (
            "chars".to_string(),
            JsonSchema::string(Some(
                "Bytes to write to stdin. Defaults to empty, which polls without writing.".to_string(),
            )),
        ),
        (
            "yield_time_ms".to_string(),
            JsonSchema::number(Some(
                "Wait before yielding output. Non-empty writes default to 250 ms and cap at 30000 ms; empty polls default to 120000 ms and wait up to the configured background terminal timeout, returning early when the process exits.".to_string(),
            )),
        ),
        (
            "max_output_tokens".to_string(),
            JsonSchema::number(Some(
                "Output token budget. Defaults to 10000 tokens; larger requests may be capped by policy.".to_string(),
            )),
        ),
    ]);

    assert_eq!(
        tool,
        ToolSpec::Function(ResponsesApiTool {
            name: "write_stdin".to_string(),
            description:
                "Send input to a `tty: true` session and read recent output. Do not poll for background completion."
                    .to_string(),
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(
                properties,
                Some(vec!["session_id".to_string()]),
                Some(false.into())
            ),
            output_schema: Some(unified_exec_output_schema()),
        })
    );
}

#[test]
fn request_permissions_tool_includes_full_permission_schema() {
    let tool =
        create_request_permissions_tool("Request extra permissions for this turn.".to_string());

    let properties = BTreeMap::from([
        (
            "reason".to_string(),
            JsonSchema::string(Some(
                "Optional short explanation for why additional permissions are needed.".to_string(),
            )),
        ),
        (
            "environment_id".to_string(),
            JsonSchema::string(Some(
                "Environment id from <environment_context>. Omit to use the primary environment."
                    .to_string(),
            )),
        ),
        ("permissions".to_string(), permission_profile_schema()),
    ]);

    assert_eq!(
        tool,
        ToolSpec::Function(ResponsesApiTool {
            name: "request_permissions".to_string(),
            description: "Request extra permissions for this turn.".to_string(),
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(
                properties,
                Some(vec!["permissions".to_string()]),
                Some(false.into())
            ),
            output_schema: None,
        })
    );
}
