use crate::unified_exec::default_exec_timeout_ms;
use crate::unified_exec::is_background_tasks_disabled;
use crate::unified_exec::max_exec_timeout_ms;
use codex_tools::JsonSchema;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolSpec;
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandToolOptions {
    pub allow_login_shell: bool,
    pub exec_permission_approvals_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowsShellGuidance {
    GitBash,
    PowerShell,
    Pwsh,
    Cmd,
    Unavailable,
    Generic,
}

#[cfg(test)]
pub fn create_exec_command_tool(options: CommandToolOptions) -> ToolSpec {
    create_exec_command_tool_with_environment_id(
        options,
        /*include_environment_id*/ false,
        /*include_shell_parameter*/ true,
        if cfg!(windows) {
            Some(WindowsShellGuidance::Generic)
        } else {
            None
        },
    )
}

pub(crate) fn create_exec_command_tool_with_environment_id(
    options: CommandToolOptions,
    include_environment_id: bool,
    include_shell_parameter: bool,
    windows_shell_guidance: Option<WindowsShellGuidance>,
) -> ToolSpec {
    let background_disabled = is_background_tasks_disabled();
    let default_timeout_ms = default_exec_timeout_ms();
    let max_timeout_ms = max_exec_timeout_ms();
    let yield_time_ms_description = if background_disabled {
        if cfg!(windows) {
            format!(
                "Maximum command runtime in milliseconds before terminating the process. Ordinary commands default to {default_timeout_ms} ms (max {max_timeout_ms} ms). Interactive sessions (tty: true) default to 10000 ms and cap at 30000 ms. The minimum on Windows is 10000 ms."
            )
        } else {
            format!(
                "Maximum command runtime in milliseconds before terminating the process. Ordinary commands default to {default_timeout_ms} ms (max {max_timeout_ms} ms). Interactive sessions (tty: true) default to 10000 ms and cap at 30000 ms. Minimum 250 ms."
            )
        }
    } else if cfg!(windows) {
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
                "Working directory for the command. Defaults to the turn cwd.".to_string(),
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
            "max_output_tokens".to_string(),
            JsonSchema::number(Some(
                "Output token budget. Defaults to 10000 tokens; larger requests may be capped by policy.".to_string(),
            )),
        ),
    ]);
    if !background_disabled {
        properties.insert(
            "run_in_background".to_string(),
            JsonSchema::boolean(Some(
                "Set to true to start a one-shot command in the background and immediately receive its session ID and output file path. Continue independent work. When only waiting for the result remains, stop and call `yield` alone, or end your turn if you are the main agent. You will be woken automatically either way."
                    .to_string(),
            )),
        );
    }
    if include_shell_parameter {
        properties.insert(
            "shell".to_string(),
            JsonSchema::string(Some(
                "Shell binary to launch. Omit to use the default shell reported in <environment_context>."
                    .to_string(),
            )),
        );
    }
    if options.allow_login_shell {
        properties.insert(
            "login".to_string(),
            JsonSchema::boolean(Some(
                "True runs the shell with -l/-i semantics; false disables them. Defaults to true."
                    .to_string(),
            )),
        );
    }
    if include_environment_id {
        properties.insert(
            "environment_id".to_string(),
            JsonSchema::string(Some(
                "Environment id from <environment_context>. Omit to use the primary environment."
                    .to_string(),
            )),
        );
    }
    properties.extend(create_approval_parameters(
        options.exec_permission_approvals_enabled,
    ));

    ToolSpec::Function(ResponsesApiTool {
        name: "exec_command".to_string(),
        description: if let Some(windows_shell_guidance) = windows_shell_guidance {
            format!(
                "Runs a command in a PTY, returning output or a session ID for ongoing interaction.\n\n{}",
                windows_shell_guidance.description()
            )
        } else {
            "Runs a command in a PTY, returning output or a session ID for ongoing interaction."
                .to_string()
        },
        strict: false,
        defer_loading: None,
        parameters: JsonSchema::object(
            properties,
            Some(vec!["cmd".to_string()]),
            Some(false.into()),
        ),
        output_schema: Some(unified_exec_output_schema_for_background(
            !background_disabled,
        )),
    })
}

pub fn create_write_stdin_tool() -> ToolSpec {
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
            Some(false.into()),
        ),
        output_schema: Some(unified_exec_output_schema()),
    })
}

pub fn create_request_permissions_tool(description: String) -> ToolSpec {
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

    ToolSpec::Function(ResponsesApiTool {
        name: "request_permissions".to_string(),
        description,
        strict: false,
        defer_loading: None,
        parameters: JsonSchema::object(
            properties,
            Some(vec!["permissions".to_string()]),
            Some(false.into()),
        ),
        output_schema: None,
    })
}

pub fn request_permissions_tool_description() -> String {
    "Request additional filesystem or network permissions from the user and wait for the client to grant a subset of the requested permission profile. Use environment_id to target a specific attached environment; omit it to use the primary environment. Relative filesystem paths resolve against the selected environment cwd. Granted permissions apply automatically to later shell-like commands in the current turn, or for the rest of the session if the client approves them at session scope."
        .to_string()
}

fn unified_exec_output_schema() -> Value {
    unified_exec_output_schema_for_background(/*include_background_fields*/ true)
}

fn unified_exec_output_schema_for_background(include_background_fields: bool) -> Value {
    let mut schema = json!({
        "type": "object",
        "properties": {
            "chunk_id": {
                "type": "string",
                "description": "Chunk identifier included when the response reports one."
            },
            "wall_time_seconds": {
                "type": "number",
                "description": "Elapsed wall time spent waiting for output in seconds."
            },
            "exit_code": {
                "type": "number",
                "description": "Process exit code when the command finished during this call."
            },
            "session_id": {
                "type": "number",
                "description": "Session identifier to pass to write_stdin when the process is still running."
            },
            "output_file": {
                "type": "string",
                "description": "Path to the on-disk output file when the command is running in the background or output spilled."
            },
            "original_token_count": {
                "type": "number",
                "description": "Approximate token count before output truncation."
            },
            "output": {
                "type": "string",
                "description": "Command output text, possibly truncated."
            }
        },
        "required": ["wall_time_seconds", "output"],
        "additionalProperties": false
    });
    if !include_background_fields
        && let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut)
    {
        properties.remove("session_id");
        properties.remove("output_file");
    }
    schema
}

fn create_approval_parameters(
    exec_permission_approvals_enabled: bool,
) -> BTreeMap<String, JsonSchema> {
    let mut sandbox_permission_values = vec![json!("use_default")];
    if exec_permission_approvals_enabled {
        sandbox_permission_values.push(json!("with_additional_permissions"));
    }
    sandbox_permission_values.push(json!("require_escalated"));
    let sandbox_permissions_description = if exec_permission_approvals_enabled {
        "Per-command sandbox override. Defaults to `use_default`; use `with_additional_permissions` with `additional_permissions`, or `require_escalated` for unsandboxed execution."
    } else {
        "Per-command sandbox override. Defaults to `use_default`; use `require_escalated` for unsandboxed execution."
    };

    let mut properties = BTreeMap::from([
        (
            "sandbox_permissions".to_string(),
            JsonSchema::string_enum(
                sandbox_permission_values,
                Some(sandbox_permissions_description.to_string()),
            ),
        ),
        (
            "justification".to_string(),
            JsonSchema::string(Some(
                "User-facing approval question for `require_escalated`; omit otherwise.".to_string(),
            )),
        ),
        (
            "prefix_rule".to_string(),
            JsonSchema::array(JsonSchema::string(/*description*/ None), Some(
                    r#"Reusable approval prefix for `cmd`, only with `sandbox_permissions: "require_escalated"`; for example ["git", "pull"]."#.to_string(),
                )),
        ),
    ]);

    if exec_permission_approvals_enabled {
        let mut additional_permissions = permission_profile_schema();
        additional_permissions.description = Some(
            "Sandboxed filesystem or network access for this command; only with `sandbox_permissions: \"with_additional_permissions\"`."
                .to_string(),
        );
        properties.insert("additional_permissions".to_string(), additional_permissions);
    }

    properties
}

fn permission_profile_schema() -> JsonSchema {
    let mut schema = JsonSchema::object(
        BTreeMap::from([
            ("network".to_string(), network_permissions_schema()),
            ("file_system".to_string(), file_system_permissions_schema()),
        ]),
        /*required*/ None,
        Some(false.into()),
    );
    schema.description = Some("Filesystem or network access request.".to_string());
    schema
}

fn network_permissions_schema() -> JsonSchema {
    let mut schema = JsonSchema::object(
        BTreeMap::from([(
            "enabled".to_string(),
            JsonSchema::boolean(Some(
                "True requests network access; false or omitted requests none.".to_string(),
            )),
        )]),
        /*required*/ None,
        Some(false.into()),
    );
    schema.description = Some("Network access request.".to_string());
    schema
}

fn file_system_permissions_schema() -> JsonSchema {
    let mut schema = JsonSchema::object(
        BTreeMap::from([
            (
                "read".to_string(),
                JsonSchema::array(
                    JsonSchema::string(/*description*/ None),
                    Some(
                        "Absolute paths to grant read access; omit when none are needed."
                            .to_string(),
                    ),
                ),
            ),
            (
                "write".to_string(),
                JsonSchema::array(
                    JsonSchema::string(/*description*/ None),
                    Some(
                        "Absolute paths to grant write access; omit when none are needed."
                            .to_string(),
                    ),
                ),
            ),
        ]),
        /*required*/ None,
        Some(false.into()),
    );
    schema.description = Some("Filesystem access request.".to_string());
    schema
}

impl WindowsShellGuidance {
    fn description(self) -> &'static str {
        match self {
            Self::GitBash => {
                r#"Windows Git Bash guidance:
- The default shell is Git Bash. Use Bash syntax for `cmd`; do not switch to PowerShell solely because the executor is Windows.
- The `workdir` field is interpreted by the Windows executor before Bash starts. Omit it to use the turn cwd, or pass a relative path or a native Windows path such as `C:\repo`; do not pass Git Bash paths such as `/c/repo` or `/`.
- Keep destructive filesystem operations in Git Bash. Do not enumerate paths in Bash and pass them to PowerShell, `cmd /c`, or batch builtins for deletion or moving. Quote paths and verify every resolved recursive delete or move target stays within the intended workspace or explicitly named directory."#
            }
            Self::PowerShell => {
                r#"Windows PowerShell guidance:
- The default shell is PowerShell. Use PowerShell syntax and native cmdlets for `cmd`. For Windows PowerShell 5.1, avoid PowerShell 7 operators such as `&&` and `||`.
- The `workdir` field is interpreted by the Windows executor. Omit it to use the turn cwd, or pass a relative or native Windows path.
- Keep destructive filesystem operations in PowerShell. Use `Remove-Item` / `Move-Item` with `-LiteralPath`, avoid string-built shell commands, and verify every resolved recursive delete or move target stays within the intended workspace or explicitly named directory.
- When using `Start-Process` to launch a background helper or service, pass `-WindowStyle Hidden` unless the user explicitly asked for a visible interactive window."#
            }
            Self::Pwsh => {
                r#"Windows PowerShell 7 guidance:
- The default shell is pwsh.exe. Use PowerShell 7 syntax and native cmdlets for `cmd`.
- The Windows executor resolves `workdir` before PowerShell starts. Use native Windows paths.
- Use `Remove-Item` or `Move-Item` with `-LiteralPath` and verify all targets stay within the requested directory.
- Use `-WindowStyle Hidden` with `Start-Process` for background helpers unless the user requested a visible window."#
            }
            Self::Cmd => {
                r#"Windows Command Prompt guidance:
- The default shell is cmd.exe. Use CMD syntax, double quotes for paths, and %NAME% for environment variables.
- The Windows executor resolves `workdir` before CMD starts. Use native Windows paths.
- Verify all deletion and move targets stay within the requested directory."#
            }
            Self::Unavailable => {
                "No shell passed the Windows sandbox check. Shell commands are unavailable in this environment."
            }
            Self::Generic => {
                r#"Windows shell guidance:
- Use the shell reported in `<environment_context>` for `cmd` syntax. Do not infer PowerShell from the Windows executor.
- The `workdir` field is interpreted by the Windows executor before the shell starts. Omit it to use the turn cwd, or pass a relative or native Windows path.
- Keep destructive filesystem operations in one shell, and verify every resolved recursive delete or move target stays within the intended workspace or explicitly named directory."#
            }
        }
    }
}

#[cfg(test)]
#[path = "../../../test/tools/handlers/shell_spec_tests.rs"]
mod tests;
