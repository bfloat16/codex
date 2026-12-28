use chrono::DateTime;
use chrono::Utc;
use codex_features::CurrentTimeReminderDeliveryMode;
use codex_features::CurrentTimeSource;
use codex_features::Feature;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::PersistentTurnBudget;
use codex_protocol::openai_models::ReasoningEffort;

use super::session::Session;
use super::step_context::StepContext;
use super::turn_context::TurnContext;
use crate::config::Config;
use crate::config::CurrentTimeReminderConfig;
use crate::context::ContextualUserFragment;
use crate::context_manager::is_user_turn_boundary;

fn persistent_defaults_allowed(config: &Config) -> bool {
    config.current_time_reminder.is_none()
        && config
            .config_layer_stack
            .effective_config()
            .get("features")
            .and_then(|features| features.get("current_time_reminder"))
            .is_none()
}

pub(super) fn apply_persistent_defaults(config: &mut Config) {
    if !persistent_defaults_allowed(config) {
        return;
    }

    // Apply defaults only to this turn; explicit settings and managed policy win.
    if config.features.enable(Feature::CurrentTimeReminder).is_ok()
        && config.features.enabled(Feature::CurrentTimeReminder)
    {
        config.current_time_reminder = Some(CurrentTimeReminderConfig {
            sleep_tool: true,
            ..CurrentTimeReminderConfig::default()
        });
    }
}

fn effective_current_time_reminder_config(
    turn_context: &TurnContext,
    step_context: &StepContext,
) -> Option<CurrentTimeReminderConfig> {
    if turn_context
        .config
        .features
        .enabled(Feature::CurrentTimeReminder)
        && let Some(config) = turn_context.config.current_time_reminder
    {
        return Some(config);
    }

    if step_context.settings.effective_reasoning_effort() == Some(ReasoningEffort::Persistent)
        && persistent_defaults_allowed(&turn_context.config)
    {
        let mut features = turn_context.config.features.clone();
        if features.enable(Feature::CurrentTimeReminder).is_ok()
            && features.enabled(Feature::CurrentTimeReminder)
        {
            return Some(CurrentTimeReminderConfig {
                sleep_tool: true,
                ..CurrentTimeReminderConfig::default()
            });
        }
    }

    None
}

struct ExternalClockStart(anyhow::Result<DateTime<Utc>>);

// Only the model-visible budget moves. Elapsed time and runtime limits keep the real turn start.
struct PersistentRenewal(DateTime<Utc>);

fn uses_external_clock(turn: &TurnContext) -> bool {
    turn.config
        .current_time_reminder
        .is_some_and(|config| config.clock_source == CurrentTimeSource::External)
}

impl Session {
    pub(crate) async fn capture_persistent_clock_start(&self, turn: &TurnContext) {
        // Capture before hooks, even if Persistent is selected later by a steer.
        let has_budget = turn
            .model_info()
            .model_messages
            .as_ref()
            .and_then(|messages| messages.persistent_turn_budget.as_ref())
            .is_some();
        if !turn.session_source.is_non_root_agent()
            && !crate::guardian::is_basic_session_source(&turn.session_source)
            && uses_external_clock(turn)
            && has_budget
        {
            let start = self
                .services
                .time_provider
                .current_time(self.thread_id)
                .await;
            turn.extension_data.insert(ExternalClockStart(start));
        }
    }

    async fn persistent_budget_start(
        &self,
        turn: &TurnContext,
        budget: &PersistentTurnBudget,
    ) -> CodexResult<Option<DateTime<Utc>>> {
        if budget.effective_refresh_interval_seconds().is_some()
            && let Some(renewal) = turn.extension_data.get::<PersistentRenewal>()
        {
            return Ok(Some(renewal.0));
        }
        let start = if uses_external_clock(turn) {
            // An external turn that started under a model without a budget has no anchor.
            let Some(anchor) = turn.extension_data.get::<ExternalClockStart>() else {
                return Ok(None);
            };
            match &anchor.0 {
                Ok(start) => *start,
                Err(err) => {
                    let message = format!("failed to read current time: {err:#}");
                    turn.extension_data.remove::<ExternalClockStart>();
                    return Err(CodexErr::Fatal(message));
                }
            }
        } else {
            // Client history injection can prepare context before the first turn.
            let Some(start) = turn.turn_timing_state.started_at_unix_secs().await else {
                return Ok(None);
            };
            DateTime::from_timestamp_secs(start)
                .ok_or_else(|| CodexErr::Fatal("turn start is out of range".into()))?
        };
        Ok(Some(start))
    }

    pub(super) async fn persistent_deadline(
        &self,
        turn: &TurnContext,
        budget: &PersistentTurnBudget,
    ) -> CodexResult<Option<String>> {
        let Some(start) = self.persistent_budget_start(turn, budget).await? else {
            return Ok(None);
        };
        let deadline = start
            .checked_add_signed(chrono::TimeDelta::seconds(i64::from(budget.budget_seconds)))
            .ok_or_else(|| CodexErr::Fatal("persistent deadline is out of range".into()))?;
        Ok(Some(
            crate::context::CurrentTimeReminder::new(deadline).formatted_time(),
        ))
    }
}

#[derive(Default)]
pub(crate) struct CurrentTimeReminderState {
    last_delivery_time: Option<DateTime<Utc>>,
    last_window_id: Option<String>,
    pending_user_or_tool_output_boundary: bool,
}

impl CurrentTimeReminderState {
    pub(super) fn note_recorded_items(&mut self, items: &[ResponseItem]) {
        if items.iter().any(|item| {
            is_user_turn_boundary(item)
                || matches!(
                    item,
                    ResponseItem::FunctionCallOutput { .. }
                        | ResponseItem::CustomToolCallOutput { .. }
                        | ResponseItem::ToolSearchOutput { .. }
                )
        }) {
            self.pending_user_or_tool_output_boundary = true;
        }
    }

    fn take_reminder_due(
        &mut self,
        window_id: &str,
        current_time: DateTime<Utc>,
        interval_seconds: u64,
        delivery_mode: CurrentTimeReminderDeliveryMode,
    ) -> bool {
        let is_new_window = self.last_window_id.as_deref() != Some(window_id);
        // Consume the boundary for this inference even if the interval suppresses delivery.
        let follows_user_or_tool_output =
            std::mem::take(&mut self.pending_user_or_tool_output_boundary);
        if delivery_mode == CurrentTimeReminderDeliveryMode::AfterUserOrToolOutput
            && !is_new_window
            && !follows_user_or_tool_output
        {
            return false;
        }

        let reminder_is_due = is_new_window
            || interval_seconds == 0
            || self.last_delivery_time.is_none_or(|last_delivery_time| {
                current_time
                    .signed_duration_since(last_delivery_time)
                    .num_seconds()
                    >= i64::try_from(interval_seconds).unwrap_or(i64::MAX)
            });

        if reminder_is_due {
            self.last_delivery_time = Some(current_time);
            self.last_window_id = Some(window_id.to_string());
        }

        reminder_is_due
    }
}

pub(super) async fn maybe_record_current_time_reminder(
    sess: &Session,
    turn_context: &TurnContext,
    step_context: &StepContext,
    window_id: &str,
) -> CodexResult<()> {
    let reminder = effective_current_time_reminder_config(turn_context, step_context);
    let renewal = step_context.persistent_turn_budget().and_then(|budget| {
        budget
            .effective_refresh_interval_seconds()
            .map(|seconds| (budget, seconds))
    });
    if reminder.is_none() && renewal.is_none() {
        return Ok(());
    }

    let current_time = sess
        .services
        .time_provider
        .current_time(sess.thread_id)
        .await
        .map_err(|err| CodexErr::Fatal(format!("failed to read current time: {err:#}")))?;

    // Use the same clock reading even when the ordinary reminder is suppressed. After a
    // long sleep, issue one fresh budget from now instead of replaying missed intervals.
    if let Some((budget, seconds)) = renewal
        && let Some(start) = sess.persistent_budget_start(turn_context, budget).await?
        && current_time.signed_duration_since(start).num_seconds() >= i64::from(seconds)
    {
        turn_context
            .extension_data
            .insert(PersistentRenewal(current_time));
    }

    let Some(config) = reminder else {
        return Ok(());
    };

    let reminder_is_due = {
        let mut state = sess.state.lock().await;
        state.current_time_reminder.take_reminder_due(
            window_id,
            current_time,
            config.reminder_interval_seconds,
            config.delivery_mode,
        )
    };
    if !reminder_is_due {
        return Ok(());
    }

    let response_item =
        ContextualUserFragment::into(crate::context::CurrentTimeReminder::new(current_time));
    sess.record_conversation_items(turn_context, std::slice::from_ref(&response_item))
        .await;

    Ok(())
}
