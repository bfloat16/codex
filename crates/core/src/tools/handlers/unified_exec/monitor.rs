use std::collections::BTreeMap;
use std::time::Duration;

use codex_tools::JsonSchema;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::Value;
use serde_json::json;

use super::ExecCommandHandler;
use super::monitor_ws;
use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolOutput;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::parse_arguments;
use crate::tools::handlers::rewrite_function_string_argument;
use crate::tools::handlers::updated_hook_command;
use crate::tools::hook_names::HookToolName;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::PostToolUsePayload;
use crate::tools::registry::PreToolUsePayload;
use crate::tools::registry::ToolExecutor;
use crate::unified_exec::monitor::MonitorSpec;

pub(crate) struct MonitorHandler {
    pub(crate) include_environment_id: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MonitorArgs {
    description: String,
    command: Option<String>,
    ws: Option<Value>,
    mcp: Option<McpSource>,
    timeout_ms: Option<u64>,
    #[serde(default)]
    persistent: bool,
    workdir: Option<String>,
    environment_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct McpSource {
    task_id: String,
}

enum Source {
    Shell(String),
    Mcp(String),
}

// Reject characters that can hide the command or reorder its displayed text.
fn hidden_char(ch: char) -> bool {
    (ch.is_control() && !matches!(ch, '\n' | '\t'))
        || matches!(ch, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

impl MonitorArgs {
    fn source(&self) -> Result<Source, String> {
        match (&self.command, &self.ws, &self.mcp) {
            (Some(command), None, None) if command.contains(hidden_char) => {
                Err("Monitor command contains hidden control characters".into())
            }
            (Some(command), None, None) if !command.trim().is_empty() => {
                Ok(Source::Shell(command.clone()))
            }
            (None, Some(ws), None) => monitor_ws::command(ws).map(Source::Shell),
            (None, None, Some(mcp)) if !mcp.task_id.trim().is_empty() => {
                if self.workdir.is_some() || self.environment_id.is_some() {
                    return Err("An MCP subscription uses the existing task's environment".into());
                }
                Ok(Source::Mcp(mcp.task_id.trim().to_string()))
            }
            _ => Err("Choose exactly one source: command, ws or mcp.task_id".into()),
        }
    }

    fn spec(&self) -> Result<MonitorSpec, String> {
        let description = self.description.trim();
        if description.is_empty()
            || description.chars().count() > 120
            || description.contains(char::is_control)
            || description.contains(hidden_char)
        {
            return Err("Provide a single-line description of 1–120 characters".into());
        }
        let timeout = match (self.persistent, self.timeout_ms) {
            (true, _) => None,
            (false, Some(ms @ 1_000..=3_600_000)) => Some(Duration::from_millis(ms)),
            (false, None) => Some(Duration::from_secs(300)),
            (false, Some(_)) => return Err("timeout_ms must be between 1000 and 3600000".into()),
        };
        Ok(MonitorSpec {
            description: description.into(),
            timeout,
        })
    }
}

impl ToolExecutor<ToolInvocation> for MonitorHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain("monitor")
    }

    fn spec(&self) -> ToolSpec {
        let text = |hint: &str| JsonSchema::string(Some(hint.into()));
        let ws = JsonSchema::object(
            BTreeMap::from([
                ("url".into(), text("ws:// or wss:// endpoint to listen to")),
                (
                    "protocols".into(),
                    JsonSchema::array(JsonSchema::string(None), None),
                ),
            ]),
            Some(vec!["url".into()]),
            Some(false.into()),
        );
        let mcp = JsonSchema::object(
            BTreeMap::from([(
                "task_id".into(),
                text("ID of an existing background MCP call"),
            )]),
            Some(vec!["task_id".into()]),
            Some(false.into()),
        );
        let mut properties = BTreeMap::from([
            ("description".into(),text("Short, specific label for the event being watched")),
            ("command".into(),text("Non-interactive watcher. Print and flush one line per event to stdout. Send diagnostics to stderr.")),
            ("workdir".into(),text("Working directory for the watcher")),
            ("ws".into(),ws), ("mcp".into(),mcp),
            ("timeout_ms".into(),JsonSchema::integer(Some("Lifetime in ms (1000–3600000, default 300000).".into()))),
            ("persistent".into(),JsonSchema::boolean(Some("Watch for this session without a timeout. Ignores timeout_ms. Use only for ongoing watches.".into()))),
        ]);
        if self.include_environment_id {
            properties.insert(
                "environment_id".into(),
                text("Execution environment of the watcher"),
            );
        }
        ToolSpec::Function(ResponsesApiTool {
            name: "monitor".into(),
            description: codex_prompts::MONITOR_TOOL_DESCRIPTION.into(),
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(
                properties,
                Some(vec!["description".into()]),
                Some(false.into()),
            ),
            output_schema: None,
        })
    }
    fn supports_parallel_tool_calls(&self) -> bool {
        true
    }
    fn handle<'a>(&'a self, mut invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(async move {
            let ToolPayload::Function { arguments } = &invocation.payload else {
                return Err(FunctionCallError::RespondToModel(
                    "Expected monitor arguments".into(),
                ));
            };
            let args: MonitorArgs = parse_arguments(arguments)?;
            let spec = args.spec().map_err(FunctionCallError::RespondToModel)?;
            match args.source().map_err(FunctionCallError::RespondToModel)? {
                Source::Mcp(source_id) => {
                    let id = &invocation.call_id;
                    invocation
                        .session
                        .start_monitor(id, &source_id, &spec.description, spec.timeout)
                        .await
                        .map_err(FunctionCallError::RespondToModel)?;
                    Ok(boxed_tool_output(FunctionToolOutput::from_text(
                        spec.started(id, invocation.turn.background_wait_guidance()),
                        Some(true),
                    )))
                }
                Source::Shell(command) => {
                    invocation.payload = ToolPayload::Function { arguments: json!({
                        "cmd":command,"run_in_background":true, "workdir":args.workdir, "environment_id":args.environment_id,
                    }).to_string() };
                    ExecCommandHandler::default()
                        .handle_call(invocation, Some(spec))
                        .await
                }
            }
        })
    }
}

impl CoreToolRuntime for MonitorHandler {
    fn matches_kind(&self, payload: &ToolPayload) -> bool {
        matches!(payload, ToolPayload::Function { .. })
    }
    fn pre_tool_use_payload(&self, invocation: &ToolInvocation) -> Option<PreToolUsePayload> {
        let ToolPayload::Function { arguments } = &invocation.payload else {
            return None;
        };
        let Source::Shell(command) = parse_arguments::<MonitorArgs>(arguments)
            .ok()?
            .source()
            .ok()?
        else {
            return None;
        };
        Some(PreToolUsePayload {
            tool_name: HookToolName::bash(),
            tool_input: json!({"command":command}),
        })
    }
    fn with_updated_hook_input(
        &self,
        mut invocation: ToolInvocation,
        updated_input: Value,
    ) -> Result<ToolInvocation, FunctionCallError> {
        let ToolPayload::Function { arguments } = &mut invocation.payload else {
            return Err(FunctionCallError::RespondToModel(
                "Expected monitor arguments".into(),
            ));
        };
        if parse_arguments::<MonitorArgs>(arguments)?.command.is_none() {
            return Err(FunctionCallError::RespondToModel(
                "Only command monitors support shell hook rewrites".into(),
            ));
        }
        *arguments = rewrite_function_string_argument(
            arguments,
            "monitor",
            "command",
            updated_hook_command(&updated_input)?,
        )?;
        Ok(invocation)
    }
    fn post_tool_use_payload(
        &self,
        invocation: &ToolInvocation,
        result: &dyn ToolOutput,
    ) -> Option<PostToolUsePayload> {
        self.pre_tool_use_payload(invocation)?;
        super::post_unified_exec_tool_use_payload(invocation, result)
    }
}

#[cfg(test)]
#[path = "../../../../test/tools/monitor_tests.rs"]
mod tests;
