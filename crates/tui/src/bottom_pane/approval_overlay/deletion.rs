//! Unattended deletion prompts fail closed. Only a displayed request owns a
//! deadline, and interacting with it leaves the decision to the user.

use super::*;

const INPUT_GRACE: Duration = Duration::from_millis(150);
const RESPONSE_WINDOW: Duration = Duration::from_secs(120);
const MAX_UNANSWERED: u8 = 3;

impl ApprovalRequest {
    pub(super) fn is_deletion(&self) -> bool {
        match self {
            Self::Exec(request) => {
                request.kind == CommandExecutionApprovalKind::Command
                    && request.network_approval_context.is_none()
                    && request
                        .reason
                        .as_deref()
                        .is_some_and(is_file_deletion_reason)
            }
            Self::ApplyPatch(request) => {
                request
                    .reason
                    .as_deref()
                    .is_some_and(is_file_deletion_reason)
                    || request
                        .changes
                        .values()
                        .any(|change| matches!(change, FileChange::Delete { .. }))
            }
            Self::Permissions(_) | Self::McpElicitation(_) => false,
        }
    }
}

impl ApprovalOverlay {
    pub(super) fn arm_deletion_timer(&mut self, request: &ApprovalRequest, now: Instant) {
        let shown = request.is_deletion().then_some(now);
        self.deletion_accept_after = shown.map(|start| start + INPUT_GRACE);
        self.deletion_deadline = shown.map(|start| {
            if self.unanswered_deletions.get() >= MAX_UNANSWERED {
                start
            } else {
                start + RESPONSE_WINDOW
            }
        });
    }

    pub(super) fn deletion_notice(&self, now: Instant) -> Option<Line<'static>> {
        let left = self.deletion_deadline?.saturating_duration_since(now);
        let seconds = left.as_millis().div_ceil(1000);
        let minutes = seconds / 60;
        let seconds = seconds % 60;
        let message = format!(
            "⚠ Codex will automatically block this deletion in {minutes}:{seconds:02} if you don't respond."
        );
        Some(Line::from(message.fg(crate::style::warning_color())))
    }

    pub(super) fn note_approval_input(&mut self) -> bool {
        if self.deletion_deadline.take().is_none() {
            return false;
        }
        self.unanswered_deletions.set(0);
        self.list.footer_note = None;
        true
    }

    pub(super) fn expire_deletion(&mut self, now: Instant) -> bool {
        let mut expired = false;
        while !self.done
            && self
                .deletion_deadline
                .is_some_and(|deadline| now >= deadline)
        {
            let Some(request) = self.current_request.as_ref() else {
                break;
            };
            // A timeout is a refusal, never a user choice or a turn cancellation.
            let thread_id = request.thread_id();
            match request {
                ApprovalRequest::Exec(exec) => self.app_event_tx.exec_approval(
                    thread_id,
                    exec.id.clone(),
                    CommandExecutionApprovalDecision::Decline,
                ),
                ApprovalRequest::ApplyPatch(patch) => self.app_event_tx.patch_approval(
                    thread_id,
                    patch.id.clone(),
                    FileChangeApprovalDecision::Decline,
                ),
                ApprovalRequest::Permissions(_) | ApprovalRequest::McpElicitation(_) => break,
            }
            let count = self.unanswered_deletions.get();
            let message = if count >= MAX_UNANSWERED {
                "Codex blocked this deletion after three unanswered deletion requests."
            } else {
                self.unanswered_deletions.set(count + 1);
                "Codex blocked this deletion because the approval request timed out."
            };
            self.app_event_tx.send(AppEvent::InsertHistoryCell(Box::new(
                history_cell::new_warning_event(message.to_owned()),
            )));
            expired = true;
            self.current_complete = true;
            self.advance_queue(now);
        }
        expired
    }
}

#[cfg(test)]
#[path = "deletion_tests.rs"]
mod tests;
