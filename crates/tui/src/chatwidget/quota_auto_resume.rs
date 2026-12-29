//! Automatic continuation after a Codex subscription usage limit resets.

use super::*;
use codex_app_server_protocol::RateLimitReachedType;
use codex_app_server_protocol::RateLimitSnapshot;

const MAX_CONSECUTIVE_AUTO_RESUMES: u8 = 3;
const AUTO_RESUME_PROMPT: &str = "Continue from where you left off.";

#[derive(Default)]
pub(super) struct QuotaAutoResumeState {
    armed: bool,
    consecutive_auto_resumes: u8,
    suppress_human_reset_once: bool,
}

impl QuotaAutoResumeState {
    pub(super) fn is_armed(&self) -> bool {
        self.armed
    }
}

impl ChatWidget {
    pub(super) fn arm_quota_auto_resume(&mut self) {
        if !self.local_settings.tui.auto_resume_on_usage_limit {
            return;
        }
        if matches!(
            self.codex_rate_limit_reached_type,
            Some(
                RateLimitReachedType::WorkspaceOwnerCreditsDepleted
                    | RateLimitReachedType::WorkspaceMemberCreditsDepleted
            )
        ) {
            return;
        }
        if self.quota_auto_resume.consecutive_auto_resumes >= MAX_CONSECUTIVE_AUTO_RESUMES {
            self.quota_auto_resume.armed = false;
            self.add_info_message(
                "Auto-resume stopped after repeated usage-limit hits. Send a message manually once your quota resets."
                    .to_string(),
                /*hint*/ None,
            );
            return;
        }
        if self.quota_auto_resume.armed {
            return;
        }
        self.quota_auto_resume.armed = true;

        let reset_hint = self.cached_exhausted_reset_label();
        let message = match reset_hint {
            Some(label) => format!(
                "Auto-resume armed (resets {label}). Codex will continue automatically once quota resets. Press Esc or send a message to cancel."
            ),
            None => "Auto-resume armed. Codex will continue automatically once quota resets. Press Esc or send a message to cancel."
                .to_string(),
        };
        self.add_info_message(message, /*hint*/ None);
    }

    pub(super) fn on_quota_auto_resume_snapshot(
        &mut self,
        snapshot: &RateLimitSnapshot,
        limit_id: &str,
    ) {
        if !self.quota_auto_resume.armed {
            return;
        }
        if !self.local_settings.tui.auto_resume_on_usage_limit {
            self.quota_auto_resume.armed = false;
            return;
        }
        let is_relevant = limit_id.eq_ignore_ascii_case("codex")
            || snapshot
                .limit_name
                .as_deref()
                .is_some_and(|name| name == self.current_model());
        if !is_relevant {
            return;
        }

        let has_credits = snapshot
            .credits
            .as_ref()
            .is_some_and(|credits| credits.unlimited || credits.has_credits);
        let is_exhausted = !has_credits
            && snapshot
                .primary
                .iter()
                .chain(snapshot.secondary.iter())
                .any(|window| f64::from(window.used_percent) >= 100.0);
        if is_exhausted {
            return;
        }

        // Quota has recovered: disarm and continue automatically.
        self.quota_auto_resume.armed = false;
        self.input_queue.rate_limit_recovery_pending = false;
        if self.bottom_pane.is_task_running() {
            return;
        }
        self.quota_auto_resume.consecutive_auto_resumes = self
            .quota_auto_resume
            .consecutive_auto_resumes
            .saturating_add(1);
        self.add_info_message(
            "Usage limit reset — automatically resuming.".to_string(),
            /*hint*/ None,
        );
        if !self.input_queue.queued_user_messages.is_empty() {
            self.maybe_send_next_queued_input();
        } else {
            self.quota_auto_resume.suppress_human_reset_once = true;
            self.submit_user_message(UserMessage::from(AUTO_RESUME_PROMPT.to_string()));
        }
    }

    pub(crate) fn cancel_quota_auto_resume(&mut self, notify: bool) {
        if !self.quota_auto_resume.armed {
            return;
        }
        self.quota_auto_resume.armed = false;
        if notify {
            self.add_info_message(
                "Cancelled automatic quota-reset resume.".to_string(),
                /*hint*/ None,
            );
        }
    }

    pub(super) fn on_human_prompt_for_quota_auto_resume(&mut self) {
        if std::mem::take(&mut self.quota_auto_resume.suppress_human_reset_once) {
            return;
        }
        self.quota_auto_resume.consecutive_auto_resumes = 0;
        self.cancel_quota_auto_resume(/*notify*/ false);
    }

    fn cached_exhausted_reset_label(&self) -> Option<String> {
        self.rate_limit_snapshots_by_limit_id
            .iter()
            .filter(|(limit_id, display)| {
                limit_id.eq_ignore_ascii_case("codex") || display.limit_name == self.current_model()
            })
            .flat_map(|(_, display)| display.primary.iter().chain(display.secondary.iter()))
            .filter(|window| window.used_percent >= 100.0)
            .find_map(|window| window.resets_at.clone())
    }
}
