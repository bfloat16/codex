//! Claude Code-aligned subagent runtime: roles, task tracking, worktree isolation, and control.

pub(crate) mod control;
mod lifecycle;
pub(crate) mod role;
pub(crate) mod status;
pub(crate) mod task;
mod workflow;
pub(crate) mod worktree;

pub(crate) use codex_protocol::protocol::AgentStatus;
pub(crate) use control::AgentControl;
pub(crate) use control::SendMessageOutcome;
pub(crate) use control::SpawnSubagentParams;
pub(crate) use control::StopAgentOutcome;
pub use control::SubagentTaskDetail;
pub(crate) use lifecycle::is_background_tasks_disabled;
pub use role::AgentToolFilter;
pub use role::DEFAULT_ROLE_NAME;
pub use role::ResolvedAgentDefinition;
pub use role::list_available_agents;
pub(crate) use status::agent_status_from_event;
pub(crate) use task::SubagentRunOutcome;
pub(crate) use task::preview_text;
pub(crate) use workflow::run_workflow_agent;

use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::SubAgentSource;

/// Depth that a child spawned from `session_source` would run at (root = 0, direct child = 1).
pub(crate) fn next_thread_spawn_depth(session_source: &SessionSource) -> i32 {
    match session_source {
        SessionSource::SubAgent(SubAgentSource::ThreadSpawn { depth, .. }) => {
            depth.saturating_add(1)
        }
        _ => 1,
    }
}

/// Returns `true` when spawning a child at `next_depth` would exceed `max_depth`.
pub(crate) fn exceeds_thread_spawn_depth_limit(next_depth: i32, max_depth: i32) -> bool {
    next_depth > max_depth
}
