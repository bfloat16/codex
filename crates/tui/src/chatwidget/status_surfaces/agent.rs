//! Project the displayed thread's telemetry into the main composer's configured status line.
use super::*;
use crate::bottom_pane::status_line_from_segments;
use codex_app_server_protocol::SubagentTaskStatus;

impl ChatWidget {
    pub(crate) fn sync_agent_status_line(&mut self, agent: &mut ChatWidget) {
        let (items, _) = self.status_line_items_with_invalids();
        let (line, hyperlink) = self.status_line_content(&items, Some(agent));
        self.bottom_pane
            .display_agent_status_line(&agent.bottom_pane, line, hyperlink);
    }

    pub(super) fn status_line_content(
        &mut self,
        items: &[StatusLineItem],
        mut agent: Option<&mut ChatWidget>,
    ) -> (Option<Line<'static>>, Option<String>) {
        let combine_window = items.contains(&StatusLineItem::ContextUsed)
            && items.contains(&StatusLineItem::ContextWindowSize);
        let shared_workspace = agent
            .as_ref()
            .is_none_or(|view| view.status_line_cwd() == self.status_line_cwd());
        let task = agent
            .as_ref()
            .and_then(|view| view.thread_id)
            .and_then(|id| self.subagent_tasks.get(&id.to_string()));
        let task_status = task.map(|task| task.status);
        let branch = task.and_then(|task| task.worktree_branch.clone());
        let mut segments = Vec::new();
        for &item in items {
            if item == StatusLineItem::Permissions
                || (combine_window && item == StatusLineItem::ContextWindowSize)
            {
                continue;
            }
            let source = match item {
                StatusLineItem::FiveHourLimit | StatusLineItem::WeeklyLimit => &mut *self,
                StatusLineItem::GitBranch
                | StatusLineItem::PullRequestNumber
                | StatusLineItem::BranchChanges
                | StatusLineItem::WorkspaceHeadline
                    if shared_workspace =>
                {
                    &mut *self
                }
                _ => agent.as_deref_mut().unwrap_or(self),
            };
            let value = match item {
                StatusLineItem::ContextUsed if combine_window => {
                    source.status_line_context_used_with_window()
                }
                StatusLineItem::GitBranch if !shared_workspace => branch.clone(),
                StatusLineItem::Status => Some(match task_status {
                    Some(SubagentTaskStatus::Completed) => "Completed".into(),
                    Some(SubagentTaskStatus::Failed) => "Failed".into(),
                    Some(SubagentTaskStatus::Killed) => "Stopped".into(),
                    Some(SubagentTaskStatus::Running) if !source.is_agent_turn_running() => {
                        "Working".into()
                    }
                    Some(SubagentTaskStatus::Running) | None => source.run_state_status_text(),
                }),
                _ => source.status_line_value_for_item(item),
            };
            if let Some(value) = value {
                segments.push((item, value));
            }
        }
        let hyperlink = (shared_workspace && items.contains(&StatusLineItem::PullRequestNumber))
            .then(|| self.status_line_pull_request_url())
            .flatten();
        (
            status_line_from_segments(segments, self.local_settings.tui.status_line_use_colors),
            hyperlink,
        )
    }
}

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;
