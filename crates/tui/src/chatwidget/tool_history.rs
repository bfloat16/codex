//! Keep in-flight tool entries addressable after they move out of the active tail.

use super::*;
use crate::history_cell::LiveToolCell;

impl ChatWidget {
    pub(super) fn retain_running_tool(
        &mut self,
        cell: Box<dyn HistoryCell>,
    ) -> Box<dyn HistoryCell> {
        let ids: Vec<String> = if let Some(exec) = cell.as_any().downcast_ref::<ExecCell>() {
            exec.iter_calls()
                .filter(|call| {
                    call.duration.is_none()
                        || self.interrupted_unified_exec_calls.contains(&call.call_id)
                })
                .map(|call| call.call_id.clone())
                .collect()
        } else if let Some(mcp) = cell.as_any().downcast_ref::<McpToolCallCell>() {
            mcp.tool_group_preview_is_active()
                .then(|| mcp.call_id().to_string())
                .into_iter()
                .collect()
        } else if let Some(search) = cell.as_any().downcast_ref::<WebSearchCell>() {
            search.running_call_ids()
        } else if let Some(img) = cell
            .as_any()
            .downcast_ref::<history_cell::ImageGenerationCell>()
        {
            img.is_running()
                .then(|| img.call_id().to_string())
                .into_iter()
                .collect()
        } else if let Some(subagent) = cell.as_any().downcast_ref::<history_cell::SubagentCell>() {
            subagent.running_item_ids()
        } else {
            Vec::new()
        };
        if ids.is_empty() {
            return cell;
        }
        let shared = LiveToolCell::new(cell);
        for id in ids {
            self.transcript
                .running_tool_cells
                .insert(id, shared.clone());
        }
        Box::new(shared)
    }

    pub(super) fn finalize_retained_tools(&mut self, background_shells: &HashSet<String>) {
        for shared in self.transcript.running_tool_cells.values() {
            let mut cell = shared.lock();
            if let Some(exec) = cell.as_any_mut().downcast_mut::<ExecCell>() {
                exec.mark_failed_except(background_shells);
            } else if let Some(mcp) = cell.as_any_mut().downcast_mut::<McpToolCallCell>() {
                mcp.mark_failed();
            } else if let Some(search) = cell.as_any_mut().downcast_mut::<WebSearchCell>() {
                search.complete();
            } else if let Some(img) = cell
                .as_any_mut()
                .downcast_mut::<history_cell::ImageGenerationCell>()
            {
                img.mark_failed();
            } else if let Some(subagent) = cell
                .as_any_mut()
                .downcast_mut::<history_cell::SubagentCell>()
            {
                subagent.mark_failed();
            }
        }
        self.transcript.running_tool_cells.retain(|id, shared| {
            if self.interrupted_unified_exec_calls.contains(id) || background_shells.contains(id) {
                return true;
            }
            let cell = shared.lock();
            if let Some(subagent) = cell.as_any().downcast_ref::<history_cell::SubagentCell>() {
                return subagent.has_running_entries();
            }
            cell.as_any()
                .downcast_ref::<McpToolCallCell>()
                .is_some_and(|mcp| mcp.is_backgrounded() && mcp.tool_group_preview_is_active())
        });
    }
}
