//! Lightweight no-op rollout trace facade.
//!
//! Rollout trace bundle recording and replay have been removed in this fork;
//! every handle is a zero-size no-op that optimizes away under LTO.

use std::fmt::Display;
use std::path::PathBuf;

use codex_protocol::models::AdditionalPermissionProfile;
use codex_protocol::models::ResponseInputItem;
use codex_protocol::models::ResponseItem;
use codex_protocol::models::SandboxPermissions;
use codex_protocol::models::SearchToolCallParams;
use codex_protocol::protocol::AgentStatus;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::TokenUsage;
use http::HeaderMap;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value as JsonValue;

pub const CODEX_ROLLOUT_TRACE_ROOT_ENV: &str = "CODEX_ROLLOUT_TRACE_ROOT";

pub type AgentThreadId = String;
pub type CodexTurnId = String;
pub type ToolCallId = String;
pub type CompactionId = String;
pub type ModelVisibleCallId = String;
pub type CodeModeRuntimeToolId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutStatus {
    Running,
    Completed,
    Failed,
    Aborted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
    Aborted,
}

#[derive(Serialize)]
pub struct ThreadStartedTraceMetadata {
    pub thread_id: String,
    pub agent_path: String,
    pub task_name: Option<String>,
    pub nickname: Option<String>,
    pub agent_role: Option<String>,
    pub session_source: SessionSource,
    pub cwd: PathBuf,
    pub rollout_path: Option<PathBuf>,
    pub model: String,
    pub provider_name: String,
    pub approval_policy: String,
    pub sandbox_policy: String,
}

#[derive(Serialize)]
pub struct AgentResultTracePayload<'a> {
    pub child_agent_path: &'a str,
    pub message: &'a str,
    pub status: &'a AgentStatus,
}

#[derive(Serialize)]
pub struct CompactionCheckpointTracePayload<'a> {
    pub input_history: &'a [ResponseItem],
    pub replacement_history: &'a [ResponseItem],
}

pub struct ToolDispatchInvocation {
    pub thread_id: AgentThreadId,
    pub codex_turn_id: CodexTurnId,
    pub tool_call_id: ToolCallId,
    pub tool_name: String,
    pub tool_namespace: Option<String>,
    pub requester: ToolDispatchRequester,
    pub payload: ToolDispatchPayload,
}

pub enum ToolDispatchRequester {
    Model {
        model_visible_call_id: ModelVisibleCallId,
    },
    CodeCell {
        runtime_cell_id: String,
        runtime_tool_call_id: CodeModeRuntimeToolId,
    },
}

pub enum ToolDispatchPayload {
    Function {
        arguments: String,
    },
    ToolSearch {
        arguments: SearchToolCallParams,
    },
    Custom {
        input: String,
    },
    LocalShell {
        command: Vec<String>,
        workdir: Option<String>,
        timeout_ms: Option<u64>,
        sandbox_permissions: Option<SandboxPermissions>,
        prefix_rule: Option<Vec<String>>,
        additional_permissions: Option<AdditionalPermissionProfile>,
        justification: Option<String>,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum ToolDispatchResult {
    DirectResponse { response_item: ResponseInputItem },
    CodeModeResponse { value: JsonValue },
}

#[derive(Clone, Debug, Default)]
pub struct ThreadTraceContext;

impl ThreadTraceContext {
    #[inline]
    pub fn disabled() -> Self {
        Self
    }

    #[inline]
    pub fn start_root_or_disabled(_metadata: ThreadStartedTraceMetadata) -> Self {
        Self
    }

    #[inline]
    pub fn start_child_thread_trace_or_disabled(
        &self,
        _metadata: ThreadStartedTraceMetadata,
    ) -> Self {
        Self
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        false
    }

    #[inline]
    pub fn record_ended(&self, _status: RolloutStatus) {}

    #[inline]
    pub fn record_protocol_event(&self, _event: &EventMsg) {}

    #[inline]
    pub fn record_codex_turn_event(&self, _default_turn_id: &str, _event: &EventMsg) {}

    #[inline]
    pub fn record_tool_call_event(
        &self,
        _codex_turn_id: impl Into<CodexTurnId>,
        _event: &EventMsg,
    ) {
    }

    #[inline]
    pub fn record_agent_result_interaction(
        &self,
        _codex_turn_id: impl Into<CodexTurnId>,
        _child_thread_id: impl Into<AgentThreadId>,
        _payload: &AgentResultTracePayload<'_>,
    ) {
    }

    #[inline]
    pub fn record_codex_turn_started(&self, _codex_turn_id: impl Into<CodexTurnId>) {}

    #[inline]
    pub fn start_tool_dispatch_trace(
        &self,
        _invocation: impl FnOnce() -> Option<ToolDispatchInvocation>,
    ) -> ToolDispatchTraceContext {
        ToolDispatchTraceContext
    }

    #[inline]
    pub fn inference_trace_context(
        &self,
        _codex_turn_id: impl Into<CodexTurnId>,
        _model: impl Into<String>,
        _provider_name: impl Into<String>,
    ) -> InferenceTraceContext {
        InferenceTraceContext
    }

    #[inline]
    pub fn compaction_trace_context(
        &self,
        _codex_turn_id: impl Into<CodexTurnId>,
        _compaction_id: impl Into<CompactionId>,
        _model: impl Into<String>,
        _provider_name: impl Into<String>,
    ) -> CompactionTraceContext {
        CompactionTraceContext
    }

    #[inline]
    pub fn start_mcp_call_trace(
        &self,
        _tool_call_id: impl Into<ToolCallId>,
    ) -> McpCallTraceContext {
        McpCallTraceContext
    }
}

#[derive(Clone, Debug, Default)]
pub struct InferenceTraceContext;

impl InferenceTraceContext {
    #[inline]
    pub fn disabled() -> Self {
        Self
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        false
    }

    #[inline]
    pub fn start_attempt(&self) -> InferenceTraceAttempt {
        InferenceTraceAttempt
    }
}

#[derive(Clone, Debug, Default)]
pub struct InferenceTraceAttempt;

impl InferenceTraceAttempt {
    #[inline]
    pub fn disabled() -> Self {
        Self
    }

    #[inline]
    pub fn add_request_headers(&self, _headers: &mut HeaderMap) {}

    #[inline]
    pub fn record_started(&self, _request: &impl Serialize) {}

    #[inline]
    pub fn record_completed(
        &self,
        _response_id: &str,
        _upstream_request_id: Option<&str>,
        _token_usage: &Option<TokenUsage>,
        _output_items: &[ResponseItem],
    ) {
    }

    #[inline]
    pub fn record_failed(
        &self,
        _error: impl Display,
        _upstream_request_id: Option<&str>,
        _output_items: &[ResponseItem],
    ) {
    }

    #[inline]
    pub fn record_cancelled(
        &self,
        _reason: impl Display,
        _upstream_request_id: Option<&str>,
        _output_items: &[ResponseItem],
    ) {
    }
}

#[derive(Clone, Debug, Default)]
pub struct CompactionTraceContext;

impl CompactionTraceContext {
    #[inline]
    pub fn disabled() -> Self {
        Self
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        false
    }

    #[inline]
    pub fn start_attempt(&self, _request: &impl Serialize) -> CompactionTraceAttempt {
        CompactionTraceAttempt
    }

    #[inline]
    pub fn record_installed(&self, _checkpoint: &CompactionCheckpointTracePayload<'_>) {}
}

#[derive(Clone, Debug, Default)]
pub struct CompactionTraceAttempt;

impl CompactionTraceAttempt {
    #[inline]
    pub fn record_completed(&self, _output_items: &[ResponseItem]) {}

    #[inline]
    pub fn record_result<E: Display>(&self, _result: Result<&[ResponseItem], E>) {}

    #[inline]
    pub fn record_failed(&self, _error: impl Display) {}
}

#[derive(Clone, Debug, Default)]
pub struct ToolDispatchTraceContext;

impl ToolDispatchTraceContext {
    #[inline]
    pub fn disabled() -> Self {
        Self
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        false
    }

    #[inline]
    pub fn record_completed(&self, _status: ExecutionStatus, _result: ToolDispatchResult) {}

    #[inline]
    pub fn record_failed(&self, _error: impl Display) {}
}

#[derive(Clone, Debug, Default)]
pub struct McpCallTraceContext;

impl McpCallTraceContext {
    #[inline]
    pub fn disabled() -> Self {
        Self
    }

    #[inline]
    pub fn add_request_meta(&self, meta: Option<JsonValue>) -> Option<JsonValue> {
        meta
    }
}
