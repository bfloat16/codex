//! Claude Code-aligned subagent tool handlers: `agent`, `send_message`, and `task_stop`.

use crate::agent::DEFAULT_ROLE_NAME;
use crate::agent::ResolvedAgentDefinition;
use crate::agent::SendMessageOutcome;
use crate::agent::SpawnSubagentParams;
use crate::agent::SubagentRunOutcome;
use crate::agent::preview_text;
use crate::function_tool::FunctionCallError;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolOutput;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::parse_arguments;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;
use codex_config::config_toml::AgentIsolationMode;
use codex_prompts::SEND_MESSAGE_TOOL_DESCRIPTION;
use codex_prompts::TASK_STOP_TOOL_DESCRIPTION;
use codex_prompts::build_agent_tool_description;
use codex_protocol::items::SubagentToolCallItem;
use codex_protocol::items::SubagentToolCallStatus;
use codex_protocol::items::SubagentToolKind;
use codex_protocol::items::TurnItem;
use codex_protocol::openai_models::ReasoningEffort;
use codex_tools::JsonSchema;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;

/// Tool handler for `agent`: launches a specialized or general-purpose subagent.
pub struct AgentToolHandler {
    available_agents: Vec<ResolvedAgentDefinition>,
    background_tasks_enabled: bool,
}

impl AgentToolHandler {
    pub(crate) fn new(
        available_agents: Vec<ResolvedAgentDefinition>,
        background_tasks_enabled: bool,
    ) -> Self {
        Self {
            available_agents,
            background_tasks_enabled,
        }
    }
}

#[derive(Debug, Deserialize)]
struct AgentToolArgs {
    description: String,
    prompt: String,
    #[serde(default)]
    subagent_type: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    reasoning_effort: Option<ReasoningEffort>,
    #[serde(default)]
    run_in_background: Option<bool>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    fork_context: Option<bool>,
    #[serde(default)]
    isolation: Option<AgentIsolationMode>,
}

impl ToolExecutor<ToolInvocation> for AgentToolHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain("agent")
    }

    fn spec(&self) -> ToolSpec {
        let lines: Vec<String> = self
            .available_agents
            .iter()
            .map(ResolvedAgentDefinition::format_prompt_line)
            .collect();
        let description = build_agent_tool_description(&lines, self.background_tasks_enabled);

        let mut properties = BTreeMap::from([
            (
                "description".to_string(),
                JsonSchema::string(Some(
                    "A short (3-5 word) description of the task".to_string(),
                )),
            ),
            (
                "prompt".to_string(),
                JsonSchema::string(Some("The full task for the agent to perform".to_string())),
            ),
            (
                "subagent_type".to_string(),
                JsonSchema::string(Some(
                    "Optional specialized agent type (defaults to `general-purpose`).".to_string(),
                )),
            ),
            (
                "model".to_string(),
                JsonSchema::string(Some(
                    "Optional model override for this agent. Inherits from parent if omitted."
                        .to_string(),
                )),
            ),
            (
                "reasoning_effort".to_string(),
                JsonSchema::string(Some(
                    "Optional reasoning effort override for this agent (e.g., low, medium, high)."
                        .to_string(),
                )),
            ),
            (
                "name".to_string(),
                JsonSchema::string(Some(
                    "Optional human-readable name making this agent addressable via `send_message`."
                        .to_string(),
                )),
            ),
            (
                "fork_context".to_string(),
                JsonSchema::boolean(Some(
                    "Set to true to inherit the parent's conversation history instead of starting fresh."
                        .to_string(),
                )),
            ),
            (
                "isolation".to_string(),
                JsonSchema::string(Some(
                    "Optional isolation mode. `\"worktree\"` creates an isolated git worktree that is auto-cleaned if unchanged."
                        .to_string(),
                )),
            ),
        ]);

        if self.background_tasks_enabled {
            properties.insert(
                "run_in_background".to_string(),
                JsonSchema::boolean(Some(
                    "Agents run in the background by default; you will be notified via `<task-notification>` when one completes. Set to false only when your very next action depends on this agent's result and nothing else could usefully happen while it runs — otherwise leave it in the background so you can continue other work or let the user send new instructions."
                        .to_string(),
                )),
            );
        }

        ToolSpec::Function(ResponsesApiTool {
            name: "agent".to_string(),
            description,
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(
                properties,
                Some(vec!["description".to_string(), "prompt".to_string()]),
                Some(false.into()),
            ),
            output_schema: None,
        })
    }

    fn supports_parallel_tool_calls(&self) -> bool {
        true
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(self.handle_call(invocation))
    }
}

impl CoreToolRuntime for AgentToolHandler {}

impl AgentToolHandler {
    async fn handle_call(
        &self,
        invocation: ToolInvocation,
    ) -> Result<Box<dyn ToolOutput>, FunctionCallError> {
        let ToolInvocation {
            session,
            turn,
            cancellation_token,
            call_id,
            payload,
            ..
        } = invocation;
        let arguments = extract_function_args(payload, "agent")?;
        let args: AgentToolArgs = parse_arguments(&arguments)?;

        let description = args.description.trim().to_string();
        if description.is_empty() {
            return Err(FunctionCallError::RespondToModel(
                "`description` must not be empty".to_string(),
            ));
        }
        let prompt = args.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(FunctionCallError::RespondToModel(
                "`prompt` must not be empty".to_string(),
            ));
        }

        let agent_type = args
            .subagent_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_ROLE_NAME)
            .to_string();
        let run_in_background = args
            .run_in_background
            .unwrap_or(self.background_tasks_enabled);

        let begin_item = SubagentToolCallItem {
            id: call_id.clone(),
            tool: SubagentToolKind::Agent,
            status: SubagentToolCallStatus::InProgress,
            agent_id: None,
            agent_type: Some(agent_type.clone()),
            agent_name: args.name.clone(),
            description: Some(description.clone()),
            prompt: Some(prompt.clone()),
            model: args.model.clone(),
            reasoning_effort: args.reasoning_effort.clone(),
            run_in_background,
            tool_use_count: 0,
            total_tokens: 0,
            duration_ms: 0,
            last_activity: None,
            recent_activities: Vec::new(),
            result_preview: None,
            error: None,
            worktree_path: None,
            worktree_branch: None,
            output_file: None,
        };
        emit_item_started(&session, &turn, begin_item.clone()).await;

        let outcome = session
            .services
            .agent_control
            .run_agent(
                session.clone(),
                turn.clone(),
                SpawnSubagentParams {
                    call_id: call_id.clone(),
                    description: description.clone(),
                    prompt: prompt.clone(),
                    subagent_type: Some(agent_type.clone()),
                    model: args.model,
                    reasoning_effort: args.reasoning_effort,
                    run_in_background,
                    name: args.name,
                    fork_context: args.fork_context.unwrap_or(false),
                    isolation: args.isolation,
                },
                cancellation_token,
            )
            .await;

        match outcome {
            Err(err) => {
                let mut end_item = begin_item;
                end_item.status = SubagentToolCallStatus::Failed;
                end_item.error = Some(err.clone());
                emit_item_completed(&session, &turn, end_item).await;
                Err(FunctionCallError::RespondToModel(err))
            }
            Ok(SubagentRunOutcome::AsyncLaunched {
                agent_id,
                description,
                output_file,
            }) => {
                let mut end_item = begin_item;
                end_item.status = SubagentToolCallStatus::AsyncLaunched;
                end_item.agent_id = Some(agent_id);
                end_item.run_in_background = true;
                end_item.output_file = output_file.clone();
                emit_item_completed(&session, &turn, end_item).await;

                let output_line = output_file
                    .as_deref()
                    .map(|path| {
                        format!(
                            "\noutput_file: {path}\nDo NOT read or tail this file via shell or file tools — it is the full subagent transcript and reading it will overflow your context. If the user asks for progress, say the agent is still running; you'll get a completion notification."
                        )
                    })
                    .unwrap_or_default();
                let text = format!(
                    "Async agent launched successfully.\nagentId: {agent_id} (internal ID - do not mention to user. Use `send_message` with `to: '{agent_id}'` to continue this agent.)\ndescription: {description}\nThe agent is working in the background. You will be notified automatically via `<task-notification>` when it completes.\nDo not duplicate this agent's work — work on non-overlapping tasks, or briefly tell the user what you launched and end your response.{output_line}"
                );
                Ok(boxed_tool_output(FunctionToolOutput::from_text(
                    text,
                    Some(true),
                )))
            }
            Ok(SubagentRunOutcome::Completed(result)) => {
                let mut end_item = begin_item;
                end_item.status = SubagentToolCallStatus::Completed;
                end_item.agent_id = Some(result.agent_id);
                end_item.tool_use_count = result.tool_use_count;
                end_item.total_tokens = result.total_tokens;
                end_item.duration_ms = result.duration_ms;
                end_item.result_preview = Some(preview_text(&result.final_text));
                if let Some(wt) = &result.retained_worktree {
                    end_item.worktree_path = Some(wt.path.clone());
                    end_item.worktree_branch = wt.branch.clone();
                }
                emit_item_completed(&session, &turn, end_item).await;

                let body = if result.final_text.trim().is_empty() {
                    "(Subagent completed but returned no output.)".to_string()
                } else {
                    result.final_text
                };
                let worktree_info = match &result.retained_worktree {
                    Some(wt) => {
                        let branch = wt
                            .branch
                            .as_deref()
                            .map(|b| format!("\nworktreeBranch: {b}"))
                            .unwrap_or_default();
                        format!("\nworktreePath: {}{branch}", wt.path)
                    }
                    None => String::new(),
                };
                let text = if result.is_one_shot && worktree_info.is_empty() {
                    body
                } else {
                    format!(
                        "{body}\n\nagentId: {} (use `send_message` with `to: '{}'` to continue this agent){worktree_info}\n<usage>total_tokens: {}\ntool_uses: {}\nduration_ms: {}</usage>",
                        result.agent_id,
                        result.agent_id,
                        result.total_tokens,
                        result.tool_use_count,
                        result.duration_ms,
                    )
                };
                Ok(boxed_tool_output(FunctionToolOutput::from_text(
                    text,
                    Some(true),
                )))
            }
            Ok(SubagentRunOutcome::Failed {
                agent_id,
                error,
                partial_text,
                tool_use_count,
                total_tokens,
                duration_ms,
            }) => {
                let mut end_item = begin_item;
                end_item.status = SubagentToolCallStatus::Failed;
                end_item.agent_id = Some(agent_id);
                end_item.tool_use_count = tool_use_count;
                end_item.total_tokens = total_tokens;
                end_item.duration_ms = duration_ms;
                end_item.error = Some(error.clone());
                end_item.result_preview = partial_text.as_deref().map(preview_text);
                emit_item_completed(&session, &turn, end_item).await;

                let detail = match partial_text {
                    Some(partial) if !partial.trim().is_empty() => {
                        format!("Subagent failed: {error}\n\nPartial output:\n{partial}")
                    }
                    _ => format!("Subagent failed: {error}"),
                };
                Ok(boxed_tool_output(FunctionToolOutput::from_text(
                    detail,
                    Some(false),
                )))
            }
            Ok(SubagentRunOutcome::Cancelled {
                agent_id,
                tool_use_count,
                total_tokens,
                duration_ms,
            }) => {
                let mut end_item = begin_item;
                end_item.status = SubagentToolCallStatus::Killed;
                end_item.agent_id = Some(agent_id);
                end_item.tool_use_count = tool_use_count;
                end_item.total_tokens = total_tokens;
                end_item.duration_ms = duration_ms;
                emit_item_completed(&session, &turn, end_item).await;
                Ok(boxed_tool_output(FunctionToolOutput::from_text(
                    "Subagent was stopped.".to_string(),
                    Some(false),
                )))
            }
        }
    }
}

/// Tool handler for `send_message`: delivers a message to a running subagent or auto-resumes a stopped one.
pub struct SendMessageToolHandler;

#[derive(Debug, Deserialize)]
struct SendMessageArgs {
    to: String,
    message: String,
    #[serde(default)]
    summary: Option<String>,
}

impl ToolExecutor<ToolInvocation> for SendMessageToolHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain("send_message")
    }

    fn spec(&self) -> ToolSpec {
        let properties = BTreeMap::from([
            (
                "to".to_string(),
                JsonSchema::string(Some("Target subagent `name` or `agent_id`.".to_string())),
            ),
            (
                "message".to_string(),
                JsonSchema::string(Some(
                    "Message or follow-up instruction to send.".to_string(),
                )),
            ),
            (
                "summary".to_string(),
                JsonSchema::string(Some("Optional 5-10 word UI preview summary.".to_string())),
            ),
        ]);
        ToolSpec::Function(ResponsesApiTool {
            name: "send_message".to_string(),
            description: SEND_MESSAGE_TOOL_DESCRIPTION.to_string(),
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(
                properties,
                Some(vec!["to".to_string(), "message".to_string()]),
                Some(false.into()),
            ),
            output_schema: None,
        })
    }

    fn supports_parallel_tool_calls(&self) -> bool {
        true
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(self.handle_call(invocation))
    }
}

impl CoreToolRuntime for SendMessageToolHandler {}

impl SendMessageToolHandler {
    async fn handle_call(
        &self,
        invocation: ToolInvocation,
    ) -> Result<Box<dyn ToolOutput>, FunctionCallError> {
        let ToolInvocation {
            session,
            turn,
            call_id,
            payload,
            ..
        } = invocation;
        let arguments = extract_function_args(payload, "send_message")?;
        let args: SendMessageArgs = parse_arguments(&arguments)?;
        if args.message.trim().is_empty() {
            return Err(FunctionCallError::RespondToModel(
                "`message` must not be empty".to_string(),
            ));
        }

        let begin_item = SubagentToolCallItem {
            id: call_id.clone(),
            tool: SubagentToolKind::SendMessage,
            status: SubagentToolCallStatus::InProgress,
            agent_id: None,
            agent_type: None,
            agent_name: Some(args.to.clone()),
            description: args.summary.clone(),
            prompt: Some(args.message.clone()),
            model: None,
            reasoning_effort: None,
            run_in_background: false,
            tool_use_count: 0,
            total_tokens: 0,
            duration_ms: 0,
            last_activity: None,
            recent_activities: Vec::new(),
            result_preview: None,
            error: None,
            worktree_path: None,
            worktree_branch: None,
            output_file: None,
        };
        emit_item_started(&session, &turn, begin_item.clone()).await;

        let result = session
            .services
            .agent_control
            .send_message(
                session.clone(),
                turn.clone(),
                call_id,
                &args.to,
                args.message,
            )
            .await;

        match result {
            Ok(SendMessageOutcome::Queued {
                agent_id,
                target_label,
            }) => {
                let mut end_item = begin_item;
                end_item.status = SubagentToolCallStatus::Completed;
                end_item.agent_id = Some(agent_id);
                emit_item_completed(&session, &turn, end_item).await;

                let payload = json!({
                    "success": true,
                    "agent_id": agent_id.to_string(),
                    "message": format!("Message queued for delivery to {target_label} at its next tool round."),
                });
                Ok(boxed_tool_output(FunctionToolOutput::from_text(
                    payload.to_string(),
                    Some(true),
                )))
            }
            Ok(SendMessageOutcome::ResumedInBackground {
                agent_id,
                target_label,
                previous_status,
                output_file,
            }) => {
                let mut end_item = begin_item;
                end_item.status = SubagentToolCallStatus::AsyncLaunched;
                end_item.agent_id = Some(agent_id);
                end_item.run_in_background = true;
                end_item.output_file = output_file.clone();
                emit_item_completed(&session, &turn, end_item).await;

                let out_hint = output_file
                    .as_deref()
                    .map(|p| format!(" Output: {p}"))
                    .unwrap_or_default();
                let payload = json!({
                    "success": true,
                    "agent_id": agent_id.to_string(),
                    "message": format!("Agent \"{target_label}\" was stopped ({previous_status}); resumed it in the background with your message. You'll be notified when it finishes.{out_hint}"),
                });
                Ok(boxed_tool_output(FunctionToolOutput::from_text(
                    payload.to_string(),
                    Some(true),
                )))
            }
            Err(err) => {
                let mut end_item = begin_item;
                end_item.status = SubagentToolCallStatus::Failed;
                end_item.error = Some(err.clone());
                emit_item_completed(&session, &turn, end_item).await;
                Err(FunctionCallError::RespondToModel(err))
            }
        }
    }
}

/// Tool handler for `task_stop`: stops a running background subagent or background shell terminal.
pub struct TaskStopToolHandler;

#[derive(Debug, Deserialize)]
struct TaskStopArgs {
    task_id: String,
}

impl ToolExecutor<ToolInvocation> for TaskStopToolHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain("task_stop")
    }

    fn spec(&self) -> ToolSpec {
        let properties = BTreeMap::from([(
            "task_id".to_string(),
            JsonSchema::string(Some(
                "ID (or subagent name) of the running background task to stop.".to_string(),
            )),
        )]);
        ToolSpec::Function(ResponsesApiTool {
            name: "task_stop".to_string(),
            description: TASK_STOP_TOOL_DESCRIPTION.to_string(),
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(
                properties,
                Some(vec!["task_id".to_string()]),
                Some(false.into()),
            ),
            output_schema: None,
        })
    }

    fn supports_parallel_tool_calls(&self) -> bool {
        true
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(self.handle_call(invocation))
    }
}

impl CoreToolRuntime for TaskStopToolHandler {}

impl TaskStopToolHandler {
    async fn handle_call(
        &self,
        invocation: ToolInvocation,
    ) -> Result<Box<dyn ToolOutput>, FunctionCallError> {
        let ToolInvocation {
            session,
            turn,
            call_id,
            payload,
            ..
        } = invocation;
        let arguments = extract_function_args(payload, "task_stop")?;
        let args: TaskStopArgs = parse_arguments(&arguments)?;
        let task_id = args.task_id.trim();
        if task_id.is_empty() {
            return Err(FunctionCallError::RespondToModel(
                "`task_id` must not be empty".to_string(),
            ));
        }

        let begin_item = SubagentToolCallItem {
            id: call_id,
            tool: SubagentToolKind::TaskStop,
            status: SubagentToolCallStatus::InProgress,
            agent_id: None,
            agent_type: None,
            agent_name: Some(task_id.to_string()),
            description: Some(format!("Stop task {task_id}")),
            prompt: None,
            model: None,
            reasoning_effort: None,
            run_in_background: false,
            tool_use_count: 0,
            total_tokens: 0,
            duration_ms: 0,
            last_activity: None,
            recent_activities: Vec::new(),
            result_preview: None,
            error: None,
            worktree_path: None,
            worktree_branch: None,
            output_file: None,
        };
        emit_item_started(&session, &turn, begin_item.clone()).await;

        // Try stopping a running subagent first.
        if let crate::agent::StopAgentOutcome::Stopped(stopped) =
            session.services.agent_control.stop_agent(task_id).await
        {
            let mut end_item = begin_item;
            end_item.status = SubagentToolCallStatus::Completed;
            end_item.agent_id = Some(stopped.agent_id);
            end_item.description = Some(stopped.description.clone());
            emit_item_completed(&session, &turn, end_item).await;

            let payload = json!({
                "message": format!("Successfully stopped agent task: {} ({})", stopped.agent_id, stopped.description),
                "task_id": stopped.agent_id.to_string(),
                "task_type": "local_agent",
                "description": stopped.description,
            });
            return Ok(boxed_tool_output(FunctionToolOutput::from_text(
                payload.to_string(),
                Some(true),
            )));
        }

        // Fall back to stopping a running background shell terminal by integer process ID.
        if let Ok(process_id) = task_id.parse::<i32>()
            && session.terminate_background_terminal(process_id).await
        {
            let mut end_item = begin_item;
            end_item.status = SubagentToolCallStatus::Completed;
            emit_item_completed(&session, &turn, end_item).await;

            let payload = json!({
                "message": format!("Successfully stopped background terminal: {process_id}"),
                "task_id": process_id.to_string(),
                "task_type": "local_shell",
            });
            return Ok(boxed_tool_output(FunctionToolOutput::from_text(
                payload.to_string(),
                Some(true),
            )));
        }

        // Fall back to stopping a running background MCP task by task_id (call_id).
        if session.stop_mcp_task(task_id).await {
            let mut end_item = begin_item;
            end_item.status = SubagentToolCallStatus::Completed;
            emit_item_completed(&session, &turn, end_item).await;

            let payload = json!({
                "message": format!("Successfully stopped background MCP task: {task_id}"),
                "task_id": task_id.to_string(),
                "task_type": "mcp_task",
            });
            return Ok(boxed_tool_output(FunctionToolOutput::from_text(
                payload.to_string(),
                Some(true),
            )));
        }

        let err = format!("No running background task found with ID or name: {task_id}");
        let mut end_item = begin_item;
        end_item.status = SubagentToolCallStatus::Failed;
        end_item.error = Some(err.clone());
        emit_item_completed(&session, &turn, end_item).await;
        Err(FunctionCallError::RespondToModel(err))
    }
}

fn extract_function_args(
    payload: ToolPayload,
    tool_name: &str,
) -> Result<String, FunctionCallError> {
    match payload {
        ToolPayload::Function { arguments } => Ok(arguments),
        _ => Err(FunctionCallError::RespondToModel(format!(
            "{tool_name} handler received unsupported payload"
        ))),
    }
}

async fn emit_item_started(session: &Session, turn: &TurnContext, item: SubagentToolCallItem) {
    session
        .emit_turn_item_started(turn, &TurnItem::SubagentToolCall(item))
        .await;
}

async fn emit_item_completed(session: &Session, turn: &TurnContext, item: SubagentToolCallItem) {
    session
        .emit_turn_item_completed(turn, TurnItem::SubagentToolCall(item))
        .await;
}
