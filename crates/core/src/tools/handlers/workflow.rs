pub(crate) mod approval;

use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolOutput;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::parse_arguments;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;
use codex_tools::JsonSchema;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use codex_workflows::Workflow;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

pub(crate) struct WorkflowHandler(pub(crate) crate::config::WorkflowSize);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Input {
    script: Option<String>,
    name: Option<String>,
    script_path: Option<std::path::PathBuf>,
    resume_from_run_id: Option<String>,
    #[serde(default, deserialize_with = "crate::workflow::explicit_args")]
    args: Option<Value>,
}

impl CoreToolRuntime for WorkflowHandler {}

impl ToolExecutor<ToolInvocation> for WorkflowHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain("workflow")
    }

    fn spec(&self) -> ToolSpec {
        use crate::config::WorkflowSize;
        let guidance = match self.0 {
            WorkflowSize::Small => {
                "Aim for fewer than 5 agents unless the user requests another size."
            }
            WorkflowSize::Medium => {
                "Aim for fewer than 10 agents unless the user requests another size."
            }
            WorkflowSize::Large => {
                "Aim for fewer than 50 agents unless the user requests another size."
            }
            WorkflowSize::Unrestricted => "",
        };
        ToolSpec::Function(ResponsesApiTool {
            name: "workflow".into(),
            description: format!("{}{guidance}",include_str!("workflow.md")),
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(
                BTreeMap::from([
                    ("script".into(), JsonSchema::string(Some("Inline asynchronous JavaScript starting with export const meta = {...}".into()))),
                    ("name".into(), JsonSchema::string(Some("Saved workflow name without .js".into()))),
                    ("scriptPath".into(), JsonSchema::string(Some("Path returned by an earlier workflow run in this thread".into()))),
                    ("resumeFromRunId".into(), JsonSchema::string(Some("Reuse matching completed steps of a previous run in this thread".into()))),
                    ("args".into(), JsonSchema {description: Some("Optional JSON value available as args.".into()), ..Default::default()}),
                ]),
                /*required*/ None,
                Some(false.into()),
            ),
            output_schema: None,
        })
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(launch(invocation))
    }
}

async fn launch(invocation: ToolInvocation) -> Result<Box<dyn ToolOutput>, FunctionCallError> {
    let ToolInvocation {
        session,
        turn,
        call_id,
        payload,
        ..
    } = invocation;
    let ToolPayload::Function { arguments } = payload else {
        return Err(FunctionCallError::RespondToModel(
            "Expected workflow arguments".into(),
        ));
    };
    let input: Input = parse_arguments(&arguments)?;
    let scripts = session.workflow_scripts().await;
    let name = input.name.clone();
    let (workflow, script, scripts) = tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
        let script = match input.script {
            Some(script) if input.name.is_none() && input.script_path.is_none() => script,
            Some(_) => anyhow::bail!("Pass only one of script, name, scriptPath"),
            None => scripts.load(input.name.as_deref(), input.script_path.as_deref())?,
        };
        Ok((Workflow::parse(&script)?, script, scripts))
    })
    .await
    .map_err(|e| FunctionCallError::RespondToModel(e.to_string()))?
    .map_err(|e| FunctionCallError::RespondToModel(e.to_string()))?;
    approval::authorize(
        &session,
        &turn,
        &call_id,
        name.as_deref(),
        &script,
        &workflow.meta,
    )
    .await?;
    let launch = crate::workflow::Launch {
        script,
        name,
        args: input.args,
        resume_from: input.resume_from_run_id,
        call_id,
    };
    let message = launch
        .start(session, turn, scripts, workflow)
        .await
        .map_err(|e| FunctionCallError::RespondToModel(e.to_string()))?;
    Ok(boxed_tool_output(FunctionToolOutput::from_text(
        message,
        Some(true),
    )))
}
