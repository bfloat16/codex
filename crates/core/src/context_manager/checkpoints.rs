//! Turn-anchored, immutable in-memory context checkpoints for atomic conversation rewind.
//!
//! Each checkpoint captures the exact pre-turn model history (`Arc<Vec<ResponseItemEnvelope>>`,
//! O(1) refcount clone) alongside every baseline (`reference_context_item`, `world_state_baseline`,
//! `previous_turn_settings`, `retained_context`, `guardian_history`, `auto_compact_window`, token
//! usage, and collaboration mode). Rewinding to `before_turn_id` restores that exact snapshot
//! atomically—even across compactions—without heuristic item scanning or session restarts.

use std::sync::Arc;

use codex_history::GuardianHistoryCheckpoint;
use codex_history::ResponseItemEnvelope;
use codex_history::RetainedContext;
use codex_protocol::config_types::ModeKind;
use codex_protocol::protocol::TokenUsageInfo;
use codex_protocol::protocol::TokenUsageRecord;
use codex_protocol::protocol::TurnContextItem;

use crate::context::world_state::WorldStateSnapshot;
use crate::session::PreviousTurnSettings;
use crate::state::AutoCompactWindow;

const MAX_CONTEXT_CHECKPOINTS: usize = 512;

#[derive(Clone, Debug)]
pub(crate) struct ContextCheckpoint {
    pub(crate) turn_id: String,
    pub(crate) items: Arc<Vec<ResponseItemEnvelope>>,
    pub(crate) reference_context_item: Option<TurnContextItem>,
    pub(crate) world_state_baseline: Option<WorldStateSnapshot>,
    pub(crate) previous_turn_settings: Option<PreviousTurnSettings>,
    pub(crate) retained_context: Arc<RetainedContext>,
    pub(crate) guardian_history: Option<GuardianHistoryCheckpoint>,
    pub(crate) auto_compact_window: AutoCompactWindow,
    pub(crate) token_info: Option<TokenUsageInfo>,
    pub(crate) latest_token_usage_record: Option<TokenUsageRecord>,
    pub(crate) next_turn_is_first: bool,
    pub(crate) collaboration_mode: ModeKind,
    pub(crate) is_user_turn: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ContextCheckpointStore {
    checkpoints: Vec<ContextCheckpoint>,
}

impl ContextCheckpointStore {
    pub(crate) fn record(&mut self, checkpoint: ContextCheckpoint) {
        if let Some(existing) = self
            .checkpoints
            .iter_mut()
            .rev()
            .find(|existing| existing.turn_id == checkpoint.turn_id)
        {
            *existing = checkpoint;
            return;
        }
        self.checkpoints.push(checkpoint);
        if self.checkpoints.len() > MAX_CONTEXT_CHECKPOINTS {
            let overflow = self.checkpoints.len() - MAX_CONTEXT_CHECKPOINTS;
            self.checkpoints.drain(..overflow);
        }
    }

    pub(crate) fn find(&self, turn_id: &str) -> Option<&ContextCheckpoint> {
        self.checkpoints
            .iter()
            .rev()
            .find(|checkpoint| checkpoint.turn_id == turn_id)
    }

    pub(crate) fn take_and_truncate(&mut self, before_turn_id: &str) -> Option<ContextCheckpoint> {
        let index = self
            .checkpoints
            .iter()
            .rposition(|checkpoint| checkpoint.turn_id == before_turn_id)?;
        let checkpoint = self.checkpoints[index].clone();
        self.checkpoints.truncate(index);
        Some(checkpoint)
    }

    /// Resolves the turn ID `num_turns` user-turn checkpoints from the end (1-indexed, matching
    /// legacy `Op::ThreadRollback { num_turns }`).
    pub(crate) fn nth_turn_id_from_end(&self, num_turns: u32) -> Option<String> {
        let mut remaining = usize::try_from(num_turns).ok()?;
        if remaining == 0 || self.checkpoints.is_empty() {
            return None;
        }
        let mut target: Option<String> = None;
        for checkpoint in self.checkpoints.iter().rev() {
            if checkpoint.is_user_turn {
                target = Some(checkpoint.turn_id.clone());
                remaining -= 1;
                if remaining == 0 {
                    break;
                }
            }
        }
        target
    }

    pub(crate) fn mark_last_as_user_turn(&mut self) {
        if let Some(last) = self.checkpoints.last_mut() {
            last.is_user_turn = true;
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.checkpoints.is_empty()
    }

    pub(crate) fn clear(&mut self) {
        self.checkpoints.clear();
    }

    pub(crate) fn replace_all(&mut self, checkpoints: Vec<ContextCheckpoint>) {
        self.checkpoints = checkpoints;
        if self.checkpoints.len() > MAX_CONTEXT_CHECKPOINTS {
            let overflow = self.checkpoints.len() - MAX_CONTEXT_CHECKPOINTS;
            self.checkpoints.drain(..overflow);
        }
    }

    pub(crate) fn turn_ids(&self) -> Vec<String> {
        self.checkpoints
            .iter()
            .map(|checkpoint| checkpoint.turn_id.clone())
            .collect()
    }
}

#[cfg(test)]
#[path = "../../test/context_manager/checkpoints_tests.rs"]
mod tests;
