//! Event-driven wait for asynchronous tools in this session.
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use codex_tools::JsonSchema;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolName;
use codex_tools::ToolSpec;
use serde::Deserialize;

use super::parse_arguments;
use crate::function_tool::FunctionCallError;
use crate::tools::context::FunctionToolOutput;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct YieldArgs {}

// The router is built once per sampling step. Multiple calls in the same
// response must not independently wait for successive notifications.
pub(crate) struct YieldHandler {
    guidance: &'static str,
    used: AtomicBool,
}

impl YieldHandler {
    pub(crate) fn new(guidance: &'static str) -> Self {
        Self {
            guidance,
            used: AtomicBool::new(false),
        }
    }
}

impl ToolExecutor<ToolInvocation> for YieldHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain("yield")
    }

    fn supports_parallel_tool_calls(&self) -> bool {
        false
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec::Function(ResponsesApiTool {
            name: "yield".into(),
            description: format!(
                "Pause within the current turn until a background report or new input arrives. Returns immediately if input is queued or nothing is running. {}",
                self.guidance
            ),
            strict: false,
            defer_loading: None,
            parameters: JsonSchema::object(
                BTreeMap::new(),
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
        Box::pin(async move {
            let ToolPayload::Function { arguments } = &invocation.payload else {
                return Err(FunctionCallError::RespondToModel(
                    "Expected yield arguments".into(),
                ));
            };
            let _: YieldArgs = parse_arguments(arguments)?;
            let message = if self.used.swap(true, Ordering::Relaxed) {
                "Another yield in this response already handled the wait.".into()
            } else {
                invocation
                    .session
                    .yield_for_background_work(
                        &invocation.step_context.turn,
                        &invocation.cancellation_token,
                    )
                    .await
            };
            Ok(boxed_tool_output(FunctionToolOutput::from_text(
                message,
                Some(true),
            )))
        })
    }
}

impl CoreToolRuntime for YieldHandler {
    fn is_builtin_control_tool(&self) -> bool {
        true
    }
}
