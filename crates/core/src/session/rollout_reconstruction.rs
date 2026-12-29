//! Single-pass chronological rollout reconstruction with turn-anchored [`ContextCheckpoint`]s.
//!
//! Replaying a rollout captures a [`ContextCheckpoint`] at every `EventMsg::TurnStarted`, using
//! the exact same fields as live turn execution. When `EventMsg::ThreadRewound` is encountered,
//! replay restores that exact checkpoint—guaranteeing that warm in-memory rewind and cold resume
//! always produce identical model-visible context, baselines, compaction windows, and token state.

use super::*;
use crate::context::GuardianContextMode;
use crate::context::world_state::WorldStateSnapshot;
use crate::context_manager::ContextCheckpoint;
use crate::context_manager::ContextCheckpointStore;
use crate::context_manager::is_user_turn_boundary;
use crate::state::AutoCompactWindow;
use crate::state::AutoCompactWindowIds;
use codex_history::ResponseItemEnvelope;
use codex_protocol::protocol::SessionContextWindow;
use codex_protocol::protocol::TokenUsageInfo;
use codex_protocol::protocol::TokenUsageRecord;
use uuid::Uuid;

// Return value of `Session::reconstruct_history_from_rollout`, bundling the rebuilt history with
// the resume/fork hydration metadata and surviving turn checkpoints derived from the same replay.
#[derive(Debug)]
pub(super) struct RolloutReconstruction {
    pub(super) history: Vec<ResponseItemEnvelope>,
    pub(super) retained_context: codex_history::RetainedContext,
    pub(super) guardian_history: Option<codex_history::GuardianHistoryCheckpoint>,
    pub(super) previous_turn_settings: Option<PreviousTurnSettings>,
    pub(super) reference_context_item: Option<TurnContextItem>,
    pub(super) world_state_baseline: Option<WorldStateSnapshot>,
    pub(super) window_number: u64,
    pub(super) first_window_id: Option<Uuid>,
    pub(super) previous_window_id: Option<Uuid>,
    pub(super) window_id: Option<Uuid>,
    pub(super) checkpoints: Vec<ContextCheckpoint>,
    pub(super) token_info: Option<TokenUsageInfo>,
    pub(super) latest_token_usage_record: Option<TokenUsageRecord>,
    pub(super) next_turn_is_first: bool,
    pub(super) collaboration_mode: Option<codex_protocol::config_types::ModeKind>,
}

#[derive(Default)]
struct SegmentContextGate {
    pending_turn_context: Option<TurnContextItem>,
    has_user_turn: bool,
    has_full_world_state_since_compaction: bool,
}

impl SegmentContextGate {
    fn reset_for_new_turn(&mut self) {
        self.pending_turn_context = None;
        self.has_user_turn = false;
        self.has_full_world_state_since_compaction = false;
    }

    fn has_baseline(&self) -> bool {
        self.has_user_turn || self.has_full_world_state_since_compaction
    }

    fn try_commit(
        &mut self,
        history: &mut ContextManager,
        previous_turn_settings: &mut Option<PreviousTurnSettings>,
    ) {
        if self.has_baseline()
            && let Some(ctx) = self.pending_turn_context.take()
        {
            *previous_turn_settings = Some(PreviousTurnSettings {
                model: ctx.model.clone(),
                comp_hash: ctx.comp_hash.clone(),
            });
            history.set_reference_context_item(Some(ctx));
        }
    }
}

impl Session {
    pub(super) async fn reconstruct_history_from_rollout(
        &self,
        turn_context: &TurnContext,
        rollout_items: &[RolloutItem],
    ) -> RolloutReconstruction {
        let mut history = ContextManager::with_guardian_context_mode(
            self.guardian_context_mode,
            &turn_context.session_source,
        );
        let truncation_policy = turn_context.model_info().truncation_policy.into();

        let has_legacy_compaction_without_window_number =
            rollout_items.iter().any(|item| {
                matches!(item, RolloutItem::Compacted(compacted) if compacted.window_number.is_none())
            });
        let initial_window_ids = if has_legacy_compaction_without_window_number {
            None
        } else {
            rollout_items.iter().find_map(|item| match item {
                RolloutItem::SessionMeta(session_meta) => session_meta
                    .meta
                    .context_window
                    .as_ref()
                    .and_then(window_ids_from_session_context_window),
                _ => None,
            })
        };

        let mut auto_compact_window = AutoCompactWindow::new_with_ids(
            initial_window_ids.unwrap_or_else(AutoCompactWindowIds::new_initial),
        );
        let mut has_explicit_window = initial_window_ids.is_some();
        let mut compaction_count: u64 = 0;
        let mut previous_turn_settings: Option<PreviousTurnSettings> = None;
        let mut latest_token_usage_record: Option<TokenUsageRecord> = None;
        let mut next_turn_is_first = true;
        let mut checkpoints = ContextCheckpointStore::default();
        struct ReplayTurnMeta {
            turn_id: String,
            has_user: bool,
            compaction_count: u64,
            saw_legacy_compaction: bool,
            previous_collaboration_mode: Option<codex_protocol::config_types::ModeKind>,
        }
        let mut replay_turns: Vec<ReplayTurnMeta> = Vec::new();
        let mut current_collaboration_mode: Option<codex_protocol::config_types::ModeKind> = None;
        let mut saw_legacy_compaction_without_replacement_history = false;
        let mut segment_gate = SegmentContextGate::default();
        let mut in_explicit_turn = false;
        let mut explicit_turn_has_user_message = false;
        let mut pending_steered_checkpoint: Option<(ContextCheckpoint, ReplayTurnMeta)> = None;
        let mut pending_implicit_turn_checkpoint: Option<(ContextCheckpoint, ReplayTurnMeta)> =
            None;

        for (item_index, item) in rollout_items.iter().enumerate() {
            match item {
                RolloutItem::EventMsg(EventMsg::TurnStarted(event)) => {
                    in_explicit_turn = true;
                    explicit_turn_has_user_message = false;
                    pending_steered_checkpoint = None;
                    pending_implicit_turn_checkpoint = None;
                    segment_gate.reset_for_new_turn();
                    let checkpoint = ContextCheckpoint {
                        turn_id: event.turn_id.clone(),
                        items: history.items_arc(),
                        reference_context_item: history.reference_context_item(),
                        world_state_baseline: history.world_state_baseline(),
                        previous_turn_settings: previous_turn_settings.clone(),
                        retained_context: history.retained_context_arc(),
                        guardian_history: history.guardian_history_checkpoint(),
                        auto_compact_window,
                        token_info: history.token_info(),
                        latest_token_usage_record: latest_token_usage_record.clone(),
                        next_turn_is_first,
                        collaboration_mode: current_collaboration_mode
                            .unwrap_or(event.collaboration_mode_kind),
                        is_user_turn: false,
                    };
                    checkpoints.record(checkpoint);
                    replay_turns.push(ReplayTurnMeta {
                        turn_id: event.turn_id.clone(),
                        has_user: false,
                        compaction_count,
                        saw_legacy_compaction: saw_legacy_compaction_without_replacement_history,
                        previous_collaboration_mode: current_collaboration_mode,
                    });
                    current_collaboration_mode = Some(event.collaboration_mode_kind);
                }
                RolloutItem::EventMsg(EventMsg::TurnComplete(_) | EventMsg::TurnAborted(_)) => {
                    in_explicit_turn = false;
                    explicit_turn_has_user_message = false;
                    pending_steered_checkpoint = None;
                    pending_implicit_turn_checkpoint = None;
                }
                RolloutItem::RetainedContext(event) => {
                    history.record_retained_context(event);
                }
                RolloutItem::ResponseItem(response_item) => {
                    if is_user_turn_boundary(&response_item.item) {
                        if in_explicit_turn {
                            if explicit_turn_has_user_message {
                                // Mid-turn steered user prompt: snapshot right before recording it
                                // so `ItemCompleted(UserMessage)` can bind its `item.id` as a
                                // standalone rewind checkpoint.
                                pending_steered_checkpoint = Some((
                                    ContextCheckpoint {
                                        turn_id: String::new(),
                                        items: history.items_arc(),
                                        reference_context_item: history.reference_context_item(),
                                        world_state_baseline: history.world_state_baseline(),
                                        previous_turn_settings: previous_turn_settings.clone(),
                                        retained_context: history.retained_context_arc(),
                                        guardian_history: history.guardian_history_checkpoint(),
                                        auto_compact_window,
                                        token_info: history.token_info(),
                                        latest_token_usage_record: latest_token_usage_record
                                            .clone(),
                                        next_turn_is_first,
                                        collaboration_mode: current_collaboration_mode.unwrap_or(
                                            codex_protocol::config_types::ModeKind::Default,
                                        ),
                                        is_user_turn: true,
                                    },
                                    ReplayTurnMeta {
                                        turn_id: String::new(),
                                        has_user: true,
                                        compaction_count,
                                        saw_legacy_compaction:
                                            saw_legacy_compaction_without_replacement_history,
                                        previous_collaboration_mode: current_collaboration_mode,
                                    },
                                ));
                            } else {
                                explicit_turn_has_user_message = true;
                            }
                        } else if pending_implicit_turn_checkpoint.is_none() {
                            let synthetic_id = format!("rollout-{item_index}");
                            pending_implicit_turn_checkpoint = Some((
                                ContextCheckpoint {
                                    turn_id: synthetic_id.clone(),
                                    items: history.items_arc(),
                                    reference_context_item: history.reference_context_item(),
                                    world_state_baseline: history.world_state_baseline(),
                                    previous_turn_settings: previous_turn_settings.clone(),
                                    retained_context: history.retained_context_arc(),
                                    guardian_history: history.guardian_history_checkpoint(),
                                    auto_compact_window,
                                    token_info: history.token_info(),
                                    latest_token_usage_record: latest_token_usage_record.clone(),
                                    next_turn_is_first,
                                    collaboration_mode: current_collaboration_mode
                                        .unwrap_or(codex_protocol::config_types::ModeKind::Default),
                                    is_user_turn: true,
                                },
                                ReplayTurnMeta {
                                    turn_id: synthetic_id,
                                    has_user: true,
                                    compaction_count,
                                    saw_legacy_compaction:
                                        saw_legacy_compaction_without_replacement_history,
                                    previous_collaboration_mode: current_collaboration_mode,
                                },
                            ));
                        }
                        next_turn_is_first = false;
                        segment_gate.has_user_turn = true;
                        segment_gate.try_commit(&mut history, &mut previous_turn_settings);
                        if let Some(meta) = replay_turns.last_mut() {
                            meta.has_user = true;
                        }
                        checkpoints.mark_last_as_user_turn();
                    }
                    history.record_annotated_items(
                        std::slice::from_ref(response_item),
                        truncation_policy,
                    );
                }
                RolloutItem::EventMsg(EventMsg::ItemCompleted(event)) => {
                    if let codex_protocol::items::TurnItem::UserMessage(msg) = &event.item
                        && let Some((mut checkpoint, mut meta)) = pending_steered_checkpoint.take()
                    {
                        checkpoint.turn_id = msg.id.clone();
                        meta.turn_id = msg.id.clone();
                        checkpoints.record(checkpoint);
                        replay_turns.push(meta);
                    }
                }
                RolloutItem::EventMsg(EventMsg::UserMessage(_)) => {
                    if !in_explicit_turn {
                        let synthetic_id = format!("rollout-{item_index}");
                        let (mut checkpoint, mut meta) =
                            pending_implicit_turn_checkpoint.take().unwrap_or_else(|| {
                                (
                                    ContextCheckpoint {
                                        turn_id: synthetic_id.clone(),
                                        items: history.items_arc(),
                                        reference_context_item: history.reference_context_item(),
                                        world_state_baseline: history.world_state_baseline(),
                                        previous_turn_settings: previous_turn_settings.clone(),
                                        retained_context: history.retained_context_arc(),
                                        guardian_history: history.guardian_history_checkpoint(),
                                        auto_compact_window,
                                        token_info: history.token_info(),
                                        latest_token_usage_record: latest_token_usage_record
                                            .clone(),
                                        next_turn_is_first,
                                        collaboration_mode: current_collaboration_mode.unwrap_or(
                                            codex_protocol::config_types::ModeKind::Default,
                                        ),
                                        is_user_turn: true,
                                    },
                                    ReplayTurnMeta {
                                        turn_id: synthetic_id.clone(),
                                        has_user: true,
                                        compaction_count,
                                        saw_legacy_compaction:
                                            saw_legacy_compaction_without_replacement_history,
                                        previous_collaboration_mode: current_collaboration_mode,
                                    },
                                )
                            });
                        checkpoint.turn_id = synthetic_id.clone();
                        meta.turn_id = synthetic_id;
                        checkpoints.record(checkpoint);
                        replay_turns.push(meta);
                    }
                    next_turn_is_first = false;
                    segment_gate.has_user_turn = true;
                    segment_gate.try_commit(&mut history, &mut previous_turn_settings);
                    if let Some(meta) = replay_turns.last_mut() {
                        meta.has_user = true;
                    }
                    checkpoints.mark_last_as_user_turn();
                }
                RolloutItem::TurnContext(ctx) => {
                    segment_gate.pending_turn_context = Some(ctx.clone());
                    segment_gate.try_commit(&mut history, &mut previous_turn_settings);
                }
                RolloutItem::WorldState(world_state) => {
                    if world_state.full {
                        history
                            .set_world_state_baseline(WorldStateSnapshot::from(&world_state.state));
                        segment_gate.has_full_world_state_since_compaction = true;
                        segment_gate.try_commit(&mut history, &mut previous_turn_settings);
                    } else if let Some(mut baseline) = history.world_state_baseline() {
                        baseline.apply_merge_patch(&world_state.state);
                        history.set_world_state_baseline(baseline);
                    } else {
                        tracing::warn!("ignored world-state patch without a full snapshot");
                    }
                }
                RolloutItem::TokenUsageRecord(record) => {
                    latest_token_usage_record = Some(record.clone());
                }
                RolloutItem::EventMsg(EventMsg::TokenCount(event)) => {
                    if let Some(info) = &event.info {
                        history.set_token_info(Some(info.clone()));
                    }
                }
                RolloutItem::Compacted(compacted) => {
                    compaction_count = compaction_count.saturating_add(1);
                    next_turn_is_first = false;
                    if let Some(items) = &compacted.replacement_history {
                        history.replace_annotated(items.clone());
                        history.restore_review_context(
                            compacted.retained_context.as_ref(),
                            compacted.guardian_history.as_ref(),
                        );
                    } else {
                        saw_legacy_compaction_without_replacement_history = true;
                        let identity =
                            if self.guardian_context_mode == GuardianContextMode::ThreadOwned {
                                compact::CompactedMessageIdentity::Preserve
                            } else {
                                compact::CompactedMessageIdentity::Regenerate
                            };
                        let user_messages = compact::collect_annotated_user_messages(
                            history.annotated_items(),
                            identity,
                        );
                        let rebuilt = compact::build_compacted_history(
                            Vec::new(),
                            &user_messages,
                            &compacted.message,
                        );
                        let retained_context = history.retained_context().clone();
                        history.replace_annotated(rebuilt);
                        history.restore_retained_context(Some(&retained_context));
                    }
                    history.set_reference_context_item(/*item*/ None);
                    history.clear_world_state_baseline();
                    segment_gate.pending_turn_context = None;
                    segment_gate.has_full_world_state_since_compaction = false;
                    segment_gate.has_user_turn |= compacted
                        .replacement_history
                        .as_deref()
                        .is_some_and(|items| {
                            items
                                .iter()
                                .any(|envelope| is_user_turn_boundary(&envelope.item))
                        });
                    if let Some(record) = &compacted.latest_token_usage_record {
                        latest_token_usage_record = Some(record.clone());
                    }
                    if let Some(window_number) = compacted.window_number {
                        let current_ids = auto_compact_window.ids();
                        let window_id = compacted
                            .window_id
                            .as_deref()
                            .and_then(parse_uuid_v7)
                            .unwrap_or(current_ids.window_id);
                        let first_window_id = compacted
                            .first_window_id
                            .as_deref()
                            .and_then(parse_uuid_v7)
                            .unwrap_or(current_ids.first_window_id);
                        let previous_window_id = compacted
                            .previous_window_id
                            .as_deref()
                            .and_then(parse_uuid_v7);
                        auto_compact_window.restore(
                            window_number,
                            AutoCompactWindowIds {
                                first_window_id,
                                previous_window_id,
                                window_id,
                            },
                        );
                        has_explicit_window = true;
                    }
                }
                RolloutItem::EventMsg(EventMsg::ThreadRewound(rewound)) => {
                    in_explicit_turn = false;
                    explicit_turn_has_user_message = false;
                    pending_steered_checkpoint = None;
                    pending_implicit_turn_checkpoint = None;
                    segment_gate.reset_for_new_turn();
                    if let Some(checkpoint) = checkpoints.take_and_truncate(&rewound.before_turn_id)
                    {
                        history.restore_from_checkpoint(&checkpoint);
                        previous_turn_settings = checkpoint.previous_turn_settings;
                        auto_compact_window = checkpoint.auto_compact_window;
                        latest_token_usage_record = checkpoint.latest_token_usage_record;
                        next_turn_is_first = checkpoint.next_turn_is_first;
                        if let Some(cut) = replay_turns
                            .iter()
                            .rposition(|meta| meta.turn_id == rewound.before_turn_id)
                        {
                            compaction_count = replay_turns[cut].compaction_count;
                            saw_legacy_compaction_without_replacement_history =
                                replay_turns[cut].saw_legacy_compaction;
                            current_collaboration_mode =
                                replay_turns[cut].previous_collaboration_mode;
                            replay_turns.truncate(cut);
                        }
                    } else {
                        tracing::warn!(
                            before_turn_id = rewound.before_turn_id.as_str(),
                            "rollout replay encountered ThreadRewound for unknown turn id"
                        );
                    }
                }
                RolloutItem::EventMsg(EventMsg::ThreadRolledBack(rollback)) => {
                    in_explicit_turn = false;
                    explicit_turn_has_user_message = false;
                    pending_steered_checkpoint = None;
                    pending_implicit_turn_checkpoint = None;
                    segment_gate.reset_for_new_turn();
                    // Read-only backward compatibility for legacy rollouts written with
                    // `ThreadRolledBack { num_turns }`.
                    let mut remaining = usize::try_from(rollback.num_turns).unwrap_or(usize::MAX);
                    let mut target_turn_id: Option<String> = None;
                    let mut cut_idx = replay_turns.len();
                    for (idx, meta) in replay_turns.iter().enumerate().rev() {
                        if remaining == 0 {
                            break;
                        }
                        if meta.has_user {
                            remaining -= 1;
                            target_turn_id = Some(meta.turn_id.clone());
                            cut_idx = idx;
                        }
                    }
                    if let Some(before_turn_id) = target_turn_id
                        && let Some(checkpoint) = checkpoints.take_and_truncate(&before_turn_id)
                    {
                        history.restore_from_checkpoint(&checkpoint);
                        previous_turn_settings = checkpoint.previous_turn_settings;
                        auto_compact_window = checkpoint.auto_compact_window;
                        latest_token_usage_record = checkpoint.latest_token_usage_record;
                        next_turn_is_first = checkpoint.next_turn_is_first;
                        compaction_count = replay_turns[cut_idx].compaction_count;
                        saw_legacy_compaction_without_replacement_history =
                            replay_turns[cut_idx].saw_legacy_compaction;
                        current_collaboration_mode =
                            replay_turns[cut_idx].previous_collaboration_mode;
                        replay_turns.truncate(cut_idx);
                    } else {
                        history.drop_last_n_user_turns(rollback.num_turns);
                    }
                }
                RolloutItem::SessionMeta(_)
                | RolloutItem::EventMsg(_)
                | RolloutItem::SecurityRiskScore(_) => {}
            }
        }

        let reference_context_item = if saw_legacy_compaction_without_replacement_history {
            None
        } else {
            history.reference_context_item()
        };
        let world_state_baseline = history.world_state_baseline();
        let token_info = history.token_info();
        let (window_number, first_window_id, previous_window_id, window_id) = if has_explicit_window
        {
            let ids = auto_compact_window.ids();
            (
                auto_compact_window.window_number(),
                Some(ids.first_window_id),
                ids.previous_window_id,
                Some(ids.window_id),
            )
        } else {
            (compaction_count, None, None, None)
        };

        let surviving_checkpoints = checkpoints
            .turn_ids()
            .into_iter()
            .filter_map(|turn_id| checkpoints.find(&turn_id).cloned())
            .collect();

        RolloutReconstruction {
            retained_context: history.retained_context().clone(),
            guardian_history: history.guardian_history_checkpoint(),
            history: history.into_annotated_items(),
            previous_turn_settings,
            reference_context_item,
            world_state_baseline,
            window_number,
            first_window_id,
            previous_window_id,
            window_id,
            checkpoints: surviving_checkpoints,
            token_info,
            latest_token_usage_record,
            next_turn_is_first,
            collaboration_mode: current_collaboration_mode,
        }
    }
}

fn parse_uuid_v7(value: &str) -> Option<Uuid> {
    Uuid::parse_str(value)
        .ok()
        .filter(|uuid| uuid.get_version_num() == 7)
}

fn window_ids_from_session_context_window(
    context_window: &SessionContextWindow,
) -> Option<AutoCompactWindowIds> {
    let id = parse_uuid_v7(&context_window.window_id)?;
    Some(AutoCompactWindowIds {
        first_window_id: id,
        previous_window_id: None,
        window_id: id,
    })
}
