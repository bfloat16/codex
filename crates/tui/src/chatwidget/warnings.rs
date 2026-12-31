use super::ChatWidget;
use crate::history_cell::StartupWarningsCell;
use std::collections::HashSet;

const FALLBACK_MODEL_METADATA_WARNING_PREFIX: &str = "Model metadata for `";
const FALLBACK_MODEL_METADATA_WARNING_SUFFIX: &str =
    "` not found. Defaulting to fallback metadata; this can degrade performance and cause issues.";

pub(super) enum WarningSource {
    Config,
    Session,
}

#[derive(Default)]
pub(super) struct WarningDisplayState {
    /// Completed resume history does not end startup; active work does.
    pub(super) startup_complete: bool,
    fallback_model_metadata_slugs: HashSet<String>,
    shown_bypasses: HashSet<&'static str>,
}

impl WarningDisplayState {
    pub(super) fn should_display(&mut self, message: &str) -> bool {
        fallback_model_metadata_warning_slug(message)
            .is_none_or(|slug| self.fallback_model_metadata_slugs.insert(slug.to_string()))
    }
}

impl ChatWidget {
    pub(super) fn on_server_warning(&mut self, message: String, source: WarningSource) {
        // Both initialize and thread startup report these flags as plain text.
        // Either notification can arrive first, even across the first turn boundary.
        let bypass = if message.starts_with("`--dangerously-bypass-deletion-approval` is enabled.")
        {
            Some("Deletion approval bypass enabled")
        } else if message.starts_with("`--dangerously-bypass-hook-trust` is enabled.") {
            Some("Hook trust bypass enabled")
        } else {
            None
        };
        if let Some(summary) = bypass
            && !self.warning_display_state.shown_bypasses.insert(summary)
        {
            return;
        }
        if self.warning_display_state.startup_complete
            || (matches!(source, WarningSource::Session) && bypass.is_none())
        {
            self.on_warning(message);
        } else if self.warning_display_state.should_display(&message) {
            let cell = match bypass {
                Some(summary) => StartupWarningsCell::notice(message, summary),
                None => StartupWarningsCell::new(vec![message]),
            };
            self.add_to_history(cell);
            self.request_redraw();
        }
    }
}

fn fallback_model_metadata_warning_slug(message: &str) -> Option<&str> {
    message
        .strip_prefix(FALLBACK_MODEL_METADATA_WARNING_PREFIX)?
        .strip_suffix(FALLBACK_MODEL_METADATA_WARNING_SUFFIX)
}

#[cfg(test)]
#[path = "warnings_tests.rs"]
mod tests;
