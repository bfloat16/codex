//! No-op analytics client.
//!
//! First-party OpenAI product analytics reporting is disabled in this fork;
//! all tracking methods are zero-cost no-ops that never perform network I/O
//! or spawn background tasks.

use std::sync::Arc;

use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::ClientResponsePayload;
use codex_app_server_protocol::InitializeParams;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ServerNotification;
use codex_app_server_protocol::ServerRequest;
use codex_app_server_protocol::ServerResponse;
use codex_login::AuthManager;
use codex_protocol::ThreadId;
use codex_protocol::protocol::Event;
use codex_protocol::request_permissions::RequestPermissionsResponse;

use crate::events::AppServerRpcTransport;
use crate::events::GuardianReviewAnalyticsResult;
use crate::events::GuardianReviewTrackContext;
use crate::facts::AnalyticsJsonRpcError;
use crate::facts::ArtifactOperation;
use crate::facts::CodexCompactionEvent;
use crate::facts::CodexGoalEvent;
use crate::facts::ControlToolCallFact;
use crate::facts::HookRunFact;
use crate::facts::ImagePreparationFact;
use crate::facts::SkillInvocation;
use crate::facts::SubAgentThreadStartedInput;
use crate::facts::TrackEventsContext;
use crate::facts::TurnCodexErrorFact;
use crate::facts::TurnProfileFact;
use crate::facts::TurnResolvedConfigFact;
use crate::facts::TurnTokenUsageFact;
use crate::guardian_v2::GuardianV2Event;
use crate::thread_hint::ThreadHintStatusEvent;

#[derive(Clone, Default)]
pub struct AnalyticsEventsClient;

impl AnalyticsEventsClient {
    #[inline]
    pub fn new(
        _auth_manager: Arc<AuthManager>,
        _base_url: String,
        _analytics_enabled: Option<bool>,
    ) -> Self {
        Self
    }

    #[inline]
    pub fn disabled() -> Self {
        Self
    }

    #[inline]
    pub async fn flush(&self) {}

    #[inline]
    pub fn is_enabled(&self) -> bool {
        false
    }

    #[inline]
    pub fn track_skill_invocations(
        &self,
        _tracking: TrackEventsContext,
        _invocations: Vec<SkillInvocation>,
    ) {
    }

    #[inline]
    pub fn track_artifact_operation(
        &self,
        _tracking: TrackEventsContext,
        _operation: ArtifactOperation,
    ) {
    }

    #[inline]
    pub fn track_initialize(
        &self,
        _connection_id: u64,
        _params: InitializeParams,
        _product_client_id: String,
        _rpc_transport: AppServerRpcTransport,
    ) {
    }

    #[inline]
    pub fn track_subagent_thread_started(&self, _input: SubAgentThreadStartedInput) {}

    #[inline]
    pub fn track_guardian_session_event(&self, _thread_id: ThreadId, _event: &Event) {}

    #[inline]
    pub fn track_control_tool_call(&self, _input: ControlToolCallFact) {}

    #[inline]
    pub fn track_guardian_review(
        &self,
        _tracking: &GuardianReviewTrackContext,
        _result: GuardianReviewAnalyticsResult,
        _completed_at_ms: u64,
    ) {
    }

    #[inline]
    pub fn track_request(
        &self,
        _connection_id: u64,
        _request_id: RequestId,
        _request: &ClientRequest,
    ) {
    }

    #[inline]
    pub fn track_hook_run(&self, _tracking: TrackEventsContext, _hook: HookRunFact) {}

    #[inline]
    pub fn track_compaction(&self, _event: CodexCompactionEvent) {}

    #[inline]
    pub fn track_guardian_v2_event(&self, _event: GuardianV2Event) {}

    #[inline]
    pub fn track_goal_event(&self, _event: CodexGoalEvent) {}

    #[inline]
    pub fn track_thread_hint_status(&self, _event: ThreadHintStatusEvent) {}

    #[inline]
    pub fn track_image_preparation(&self, _fact: ImagePreparationFact) {}

    #[inline]
    pub fn track_turn_resolved_config(&self, _fact: TurnResolvedConfigFact) {}

    #[inline]
    pub fn track_turn_token_usage(&self, _fact: TurnTokenUsageFact) {}

    #[inline]
    pub fn track_turn_profile(&self, _fact: TurnProfileFact) {}

    #[inline]
    pub fn track_turn_codex_error(&self, _fact: TurnCodexErrorFact) {}

    #[inline]
    pub fn track_response(
        &self,
        _connection_id: u64,
        _request_id: RequestId,
        _response: &ClientResponsePayload,
    ) {
    }

    #[inline]
    pub fn track_response_with_thread_originator(
        &self,
        _connection_id: u64,
        _request_id: RequestId,
        _response: &ClientResponsePayload,
        _thread_originator: String,
    ) {
    }

    #[inline]
    pub fn track_error_response(
        &self,
        _connection_id: u64,
        _request_id: RequestId,
        _error: JSONRPCErrorError,
        _error_type: Option<AnalyticsJsonRpcError>,
    ) {
    }

    #[inline]
    pub fn track_server_request(&self, _connection_id: u64, _request: ServerRequest) {}

    #[inline]
    pub fn track_server_response(&self, _completed_at_ms: u64, _response: ServerResponse) {}

    #[inline]
    pub fn track_effective_permissions_approval_response(
        &self,
        _completed_at_ms: u64,
        _request_id: RequestId,
        _response: RequestPermissionsResponse,
    ) {
    }

    #[inline]
    pub fn track_server_request_aborted(&self, _completed_at_ms: u64, _request_id: RequestId) {}

    #[inline]
    pub fn track_notification(&self, _notification: &ServerNotification) {}
}
