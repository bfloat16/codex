//! Bounded app-server transcript loading for resume, fork, and transcript views.

use std::collections::HashMap;
use std::collections::HashSet;

use super::AppServerSession;
use crate::history_cell::HistoryRenderMode;
use crate::legacy_core::config::Config;
use crate::resize_reflow_cap::resize_reflow_max_rows;
use crate::thread_transcript::RawReasoningVisibility;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::SortDirection;
use codex_app_server_protocol::Thread;
use codex_app_server_protocol::ThreadHistoryMode;
use codex_app_server_protocol::ThreadItem;
use codex_app_server_protocol::ThreadItemsListParams;
use codex_app_server_protocol::ThreadItemsListResponse;
use codex_app_server_protocol::ThreadTurnsListParams;
use codex_app_server_protocol::ThreadTurnsListResponse;
use codex_app_server_protocol::Turn;
use codex_app_server_protocol::TurnItemsView;
use codex_protocol::ThreadId;
use color_eyre::eyre::Result;
use color_eyre::eyre::WrapErr;

pub(crate) const INITIAL_HISTORY_TURN_LIMIT: u32 = 5;
pub(crate) const HISTORY_ITEM_PAGE_LIMIT: u32 = 100;
pub(crate) const HISTORY_ITEM_SCAN_LIMIT: usize = 4 * HISTORY_ITEM_PAGE_LIMIT as usize;
pub(crate) const RESUME_COMPACTION_HISTORY_LIMIT: usize = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HistoryHydrationScope {
    Initial,
    Complete,
}

pub(crate) fn thread_items_page_params(
    thread_id: ThreadId,
    turn_id: Option<&str>,
    cursor: Option<String>,
    limit: u32,
) -> ThreadItemsListParams {
    ThreadItemsListParams {
        thread_id: thread_id.to_string(),
        turn_id: turn_id.map(str::to_string),
        cursor,
        limit: Some(limit),
        sort_direction: Some(SortDirection::Desc),
    }
}

fn advancing_cursor(
    current: Option<&str>,
    next: Option<String>,
    seen_cursors: &mut HashSet<String>,
) -> Option<String> {
    if let Some(current) = current {
        seen_cursors.insert(current.to_string());
    }
    next.filter(|next| seen_cursors.insert(next.clone()))
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ThreadHistoryPagination {
    pub(super) history_mode: ThreadHistoryMode,
    next_turn_cursor: Option<String>,
    next_item_cursor: Option<String>,
    seen_turn_cursors: HashSet<String>,
    seen_item_cursors: HashSet<String>,
    compactions_seen: usize,
    loading_older: bool,
}

impl AppServerSession {
    pub(crate) fn has_older_history(&self, thread_id: ThreadId) -> bool {
        self.history_pagination
            .get(&thread_id)
            .is_some_and(|page| page.next_item_cursor.is_some())
    }

    pub(crate) fn begin_older_history_page(&mut self, thread_id: ThreadId) -> Option<String> {
        let page = self.history_pagination.get_mut(&thread_id)?;
        if page.loading_older {
            return None;
        }
        let cursor = page.next_item_cursor.clone()?;
        page.loading_older = true;
        Some(cursor)
    }

    pub(crate) fn cancel_older_history_page(&mut self, thread_id: ThreadId) {
        if let Some(page) = self.history_pagination.get_mut(&thread_id) {
            page.loading_older = false;
        }
    }

    pub(crate) fn clear_thread_history_pagination(&mut self, thread_id: ThreadId) {
        self.history_pagination.remove(&thread_id);
    }

    pub(crate) async fn apply_older_history_page(
        &mut self,
        thread_id: ThreadId,
        cursor: &str,
        page: ThreadItemsListResponse,
        turns: &mut Vec<Turn>,
    ) -> Result<Vec<(Option<String>, ThreadItem)>> {
        let Some(mut state) = self.history_pagination.get(&thread_id).cloned() else {
            return Ok(Vec::new());
        };
        if !state.loading_older || state.next_item_cursor.as_deref() != Some(cursor) {
            return Ok(Vec::new());
        }
        let items = self
            .merge_thread_item_page(thread_id, page, &mut state, turns)
            .await?;
        state.loading_older = false;
        self.history_pagination.insert(thread_id, state);
        Ok(items)
    }

    pub(crate) async fn thread_items_page(
        &mut self,
        thread_id: ThreadId,
        turn_id: Option<&str>,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<ThreadItemsListResponse> {
        let request_id = self.next_request_id();
        self.client
            .request_typed(ClientRequest::ThreadItemsList {
                request_id,
                params: thread_items_page_params(thread_id, turn_id, cursor, limit),
            })
            .await
            .wrap_err("failed to load a bounded thread item page")
    }

    pub(crate) async fn thread_turns_page(
        &mut self,
        thread_id: ThreadId,
        cursor: Option<String>,
    ) -> Result<ThreadTurnsListResponse> {
        let request_id = self.next_request_id();
        self.client
            .request_typed(ClientRequest::ThreadTurnsList {
                request_id,
                params: ThreadTurnsListParams {
                    thread_id: thread_id.to_string(),
                    cursor,
                    limit: Some(INITIAL_HISTORY_TURN_LIMIT),
                    sort_direction: Some(SortDirection::Desc),
                    items_view: Some(TurnItemsView::NotLoaded),
                },
            })
            .await
            .wrap_err("failed to load a bounded thread history page")
    }

    async fn merge_thread_item_page(
        &mut self,
        thread_id: ThreadId,
        page: ThreadItemsListResponse,
        state: &mut ThreadHistoryPagination,
        turns: &mut Vec<Turn>,
    ) -> Result<Vec<(Option<String>, ThreadItem)>> {
        state.next_item_cursor = advancing_cursor(
            state.next_item_cursor.as_deref(),
            page.next_cursor,
            &mut state.seen_item_cursors,
        );
        let mut items = Vec::new();
        let mut seen_ids_by_turn: HashMap<String, HashSet<String>> = HashMap::new();
        let mut prepended_by_turn: HashMap<String, Vec<ThreadItem>> = HashMap::new();
        let mut compaction_boundary_turn_id: Option<String> = None;
        for entry in page.data {
            let is_compaction_boundary = matches!(entry.item, ThreadItem::ContextCompaction { .. });
            while !turns.iter().any(|turn| turn.id == entry.turn_id) {
                let Some(cursor) = state.next_turn_cursor.take() else {
                    break;
                };
                let page = self
                    .thread_turns_page(thread_id, Some(cursor.clone()))
                    .await?;
                state.next_turn_cursor = advancing_cursor(
                    Some(&cursor),
                    page.next_cursor,
                    &mut state.seen_turn_cursors,
                );
                turns.splice(0..0, page.data.into_iter().rev());
            }
            let mut inserted = false;
            if let Some(turn) = turns.iter().find(|turn| turn.id == entry.turn_id) {
                let seen = seen_ids_by_turn
                    .entry(entry.turn_id.clone())
                    .or_insert_with(|| {
                        turn.items
                            .iter()
                            .map(|item| item.id().to_string())
                            .collect()
                    });
                if seen.insert(entry.item.id().to_string()) {
                    inserted = true;
                    items.push((Some(entry.turn_id.clone()), entry.item.clone()));
                    prepended_by_turn
                        .entry(entry.turn_id.clone())
                        .or_default()
                        .push(entry.item);
                }
            }
            if is_compaction_boundary {
                if inserted || !turns.iter().any(|turn| turn.id == entry.turn_id) {
                    state.compactions_seen = state.compactions_seen.saturating_add(1);
                }
                if state.compactions_seen >= RESUME_COMPACTION_HISTORY_LIMIT {
                    // Stop history hydration once we reach the configured compaction round limit so
                    // resumed sessions keep recent compaction windows while bounding memory/time.
                    compaction_boundary_turn_id = Some(entry.turn_id);
                    state.next_item_cursor = None;
                    state.next_turn_cursor = None;
                    break;
                }
            }
        }
        for (turn_id, mut batch) in prepended_by_turn {
            if let Some(turn) = turns.iter_mut().find(|turn| turn.id == turn_id) {
                batch.reverse();
                turn.items.splice(0..0, batch);
                turn.items_view = TurnItemsView::Summary;
            }
        }
        if let Some(boundary_turn_id) = compaction_boundary_turn_id
            && let Some(boundary_turn_idx) =
                turns.iter().position(|turn| turn.id == boundary_turn_id)
        {
            turns.drain(0..boundary_turn_idx);
        }
        items.reverse();
        Ok(items)
    }

    /// Hydrates paginated threads through bounded turn and item pages.
    ///
    /// Legacy servers expose neither paging method, so only legacy threads may
    /// use `thread/read(includeTurns: true)` to preserve their existing history.
    pub(crate) async fn hydrate_initial_thread_history(
        &mut self,
        thread: &mut Thread,
        turn_cursor: Option<String>,
        item_cursor: Option<String>,
        config: Option<&Config>,
        local_settings: Option<&crate::local_settings::LocalSettings>,
        scope: HistoryHydrationScope,
    ) -> Result<()> {
        let thread_id = ThreadId::from_string(&thread.id)
            .wrap_err("invalid thread id in bounded history response")?;
        if thread.history_mode == ThreadHistoryMode::Legacy {
            if thread.turns.is_empty() {
                thread.turns = Box::pin(self.thread_read(thread_id, /*include_turns*/ true))
                    .await?
                    .turns;
            }
            truncate_turns_at_compaction_limit(&mut thread.turns, RESUME_COMPACTION_HISTORY_LIMIT);
            self.history_pagination.entry(thread_id).or_default();
            return Ok(());
        }

        let page = self.thread_turns_page(thread_id, turn_cursor).await?;
        thread.turns = page.data.into_iter().rev().collect();
        let mut state = ThreadHistoryPagination {
            history_mode: ThreadHistoryMode::Paginated,
            next_turn_cursor: page.next_cursor,
            next_item_cursor: item_cursor,
            ..ThreadHistoryPagination::default()
        };
        let width = crossterm::terminal::size()
            .map(|(width, _)| width.max(/*other*/ 1))
            .unwrap_or(/*default*/ 80);
        let row_budget = local_settings
            .and_then(|settings| resize_reflow_max_rows(settings.terminal_resize_reflow()));
        let item_budget = match (scope, config, row_budget) {
            (HistoryHydrationScope::Complete, _, _)
            | (HistoryHydrationScope::Initial, Some(_), None) => None,
            (HistoryHydrationScope::Initial, Some(_), Some(max_rows)) => {
                Some(max_rows.saturating_add(HISTORY_ITEM_SCAN_LIMIT))
            }
            (HistoryHydrationScope::Initial, None, _) => Some(HISTORY_ITEM_PAGE_LIMIT as usize),
        };
        let mut scanned_items = 0;
        let mut rendered_rows = 0;
        loop {
            let remaining_rows = row_budget.map(|budget| budget.saturating_sub(rendered_rows));
            let remaining_items = item_budget.map(|budget| budget.saturating_sub(scanned_items));
            if remaining_rows == Some(0) || remaining_items == Some(0) {
                break;
            }
            let limit = remaining_items
                .unwrap_or(HISTORY_ITEM_PAGE_LIMIT as usize)
                .min(HISTORY_ITEM_PAGE_LIMIT as usize);
            let limit = if rendered_rows == 0 && scanned_items != 0 {
                limit
            } else {
                limit.min(remaining_rows.unwrap_or(limit))
            } as u32;
            let page = self
                .thread_items_page(
                    thread_id,
                    /*turn_id*/ None,
                    state.next_item_cursor.clone(),
                    limit,
                )
                .await?;
            if page.data.is_empty() {
                state.next_item_cursor = None;
                break;
            }
            scanned_items = scanned_items.saturating_add(page.data.len());
            let items = self
                .merge_thread_item_page(thread_id, page, &mut state, &mut thread.turns)
                .await?;
            if state.next_item_cursor.is_none() {
                break;
            }
            if row_budget.is_some() {
                if let Some((config, local_settings)) = config.zip(local_settings) {
                    rendered_rows = rendered_history_rows(
                        thread_id,
                        thread,
                        items,
                        config,
                        local_settings,
                        width,
                        rendered_rows,
                    );
                } else {
                    rendered_rows = rendered_rows.saturating_add(items.len());
                }
            }
        }
        if config.is_some() {
            self.history_pagination.insert(thread_id, state);
        }
        Ok(())
    }
}

fn truncate_turns_at_compaction_limit(turns: &mut Vec<Turn>, max_compactions: usize) {
    if max_compactions == 0 {
        return;
    }
    let mut compactions_seen = 0usize;
    let mut cutoff = None;
    'outer: for (turn_idx, turn) in turns.iter().enumerate().rev() {
        for (item_idx, item) in turn.items.iter().enumerate().rev() {
            if matches!(item, ThreadItem::ContextCompaction { .. }) {
                compactions_seen += 1;
                if compactions_seen >= max_compactions {
                    cutoff = Some((turn_idx, item_idx));
                    break 'outer;
                }
            }
        }
    }
    if let Some((turn_idx, item_idx)) = cutoff {
        turns.drain(0..turn_idx);
        if let Some(first_turn) = turns.first_mut() {
            first_turn.items.drain(0..item_idx);
        }
    }
}

fn rendered_history_rows(
    thread_id: ThreadId,
    thread: &Thread,
    items: Vec<(Option<String>, ThreadItem)>,
    config: &Config,
    local_settings: &crate::local_settings::LocalSettings,
    width: u16,
    rendered_rows: usize,
) -> usize {
    let visibility = if config.show_raw_agent_reasoning {
        RawReasoningVisibility::Visible
    } else {
        RawReasoningVisibility::Hidden
    };
    let mode = if local_settings.tui.raw_output_mode {
        HistoryRenderMode::Raw
    } else {
        HistoryRenderMode::Rich
    };
    crate::render::highlight::without_syntax_highlighting(|| {
        crate::thread_transcript::thread_turn_items_to_transcript_cells(
            Some(thread_id),
            &thread.cwd,
            items,
            visibility,
            Some(config),
        )
        .into_iter()
        .fold(rendered_rows, |rows, cell| {
            let height = usize::from(cell.desired_height_for_mode(width, mode));
            rows + height + usize::from(height != 0 && rows != 0 && !cell.is_stream_continuation())
        })
    })
}

#[cfg(test)]
#[path = "../../test/app_server_session/history_tests.rs"]
mod tests;
