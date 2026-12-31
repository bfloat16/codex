//! Saved model-default feedback, independent of active thread settings.
//!
//! A successful config write can still be overridden. Report that distinction without
//! replacing the active task's explicit selection with launch-time configuration.

use super::App;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_protocol::ConfigEdit;
use codex_protocol::openai_models::ReasoningEffort;
use color_eyre::eyre::Result;

impl App {
    pub(super) async fn persist_reasoning_effort(
        &mut self,
        request_handle: AppServerRequestHandle,
        effort: Option<ReasoningEffort>,
    ) {
        if let Err(err) = self
            .persist_model_defaults(
                request_handle,
                vec![crate::config_update::build_reasoning_effort_edit(effort)],
                "default reasoning effort",
            )
            .await
        {
            let error = crate::config_update::format_config_error(&err);
            tracing::error!(error = %error, "failed to persist reasoning effort");
            self.chat_widget
                .add_error_message(format!("Failed to save default reasoning effort: {error}"));
        }
    }

    pub(super) async fn persist_model_defaults(
        &mut self,
        request_handle: AppServerRequestHandle,
        edits: Vec<ConfigEdit>,
        _setting: &str,
    ) -> Result<()> {
        crate::config_update::write_config_batch(request_handle, edits).await?;
        Ok(())
    }
}
