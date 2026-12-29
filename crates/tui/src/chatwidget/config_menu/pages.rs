//! Use the current thread's local display data without appending slash-command cards to history.
use chrono::Local;
use codex_protocol::num_format::format_with_separators;
use ratatui::style::Stylize;
use ratatui::text::Line;

use crate::bottom_pane::ConfigTab;
use crate::chatwidget::ChatWidget;
use crate::status::StatusRateLimitData;
use crate::status::StatusRateLimitValue;
use crate::status::compose_rate_limit_data_many;
use crate::status::render_status_limit_progress_bar;

impl ChatWidget {
    pub(in crate::chatwidget) fn refresh_config_screen(&mut self) {
        let Some(view) = self.bottom_pane.active_config_mut() else {
            return;
        };
        let mut lines = Vec::new();
        match view.tab() {
            ConfigTab::Config => {
                // Avoid rebuilding the model catalog on every keystroke or animation frame.
                if !view.refresh_pending {
                    return;
                }
                self.restore_config_items();
                return;
            }
            ConfigTab::Status => {
                lines.push(Line::from(vec![
                    "Codex ".magenta().bold(),
                    crate::version::CODEX_CLI_VERSION.dim(),
                ]));
                lines.push(Line::default());
                let mut field = |label: &str, value: String| {
                    lines.push(Line::from(vec![format!("{label:<14}").dim(), value.into()]));
                };
                field("Model", self.current_model().to_string());
                field("Provider", self.config.model_provider_id.clone());
                if let Some(effort) = self.current_reasoning_effort() {
                    field("Reasoning", effort.to_string());
                }
                field("Directory", self.config.cwd.display().to_string());
                field(
                    "Approval",
                    self.config.permissions.approval_policy.value().to_string(),
                );
                if let Some(thread_id) = self.thread_id {
                    field("Session", thread_id.to_string());
                }
            }
            ConfigTab::Usage => {
                lines.push(Line::from("Context window".bold()));
                if let (Some(used), Some(window)) = (
                    self.status_line_context_used_percent(),
                    self.status_line_context_window_size(),
                ) {
                    lines.push(
                        format!("{used}% used of {} tokens", format_with_separators(window)).into(),
                    );
                } else {
                    lines.push("Context usage unavailable".dim().into());
                }
                lines.push(Line::default());
                lines.push("Account limits".bold().into());
                let snapshots = self
                    .rate_limit_snapshots_by_limit_id
                    .values()
                    .cloned()
                    .collect::<Vec<_>>();
                let data = compose_rate_limit_data_many(&snapshots, Local::now());
                if matches!(data, StatusRateLimitData::Stale(_)) {
                    lines.push("Cached limits may be out of date".dim().into());
                }
                match data {
                    StatusRateLimitData::Missing | StatusRateLimitData::Unavailable => {
                        lines.push("No account limits reported".dim().into())
                    }
                    StatusRateLimitData::Available(rows) | StatusRateLimitData::Stale(rows) => {
                        for row in rows {
                            lines.push(row.label.into());
                            match row.value {
                                StatusRateLimitValue::Text(text) => lines.push(text.into()),
                                StatusRateLimitValue::Window {
                                    percent_used,
                                    resets_at,
                                    details,
                                } => {
                                    let left = (100.0 - percent_used).clamp(0.0, 100.0);
                                    lines.push(
                                        vec![
                                            render_status_limit_progress_bar(left).cyan(),
                                            format!("  {left:.0}% left").into(),
                                        ]
                                        .into(),
                                    );
                                    if let Some(time) = resets_at {
                                        lines.push(format!("Resets {time}").dim().into());
                                    }
                                    if let Some(detail) = details {
                                        lines.push(detail.dim().into());
                                    }
                                }
                            }
                            lines.push(Line::default());
                        }
                    }
                }
            }
            ConfigTab::Stats => {
                if let Some(info) = self
                    .token_info
                    .as_ref()
                    .filter(|_| !self.token_usage_pending)
                {
                    for (label, usage) in [
                        ("Session tokens", &info.total_token_usage),
                        ("Last request", &info.last_token_usage),
                    ] {
                        lines.push(label.bold().into());
                        for (name, count) in [
                            ("Input", usage.input_tokens),
                            ("Cached input", usage.cached_input_tokens),
                            ("Output", usage.output_tokens),
                            ("Reasoning", usage.reasoning_output_tokens),
                            ("Total", usage.total_tokens),
                        ] {
                            lines.push(
                                vec![
                                    format!("{name:<16}").dim(),
                                    format_with_separators(count).into(),
                                ]
                                .into(),
                            );
                        }
                        lines.push(Line::default());
                    }
                } else {
                    lines.push("No token usage reported for this session yet".dim().into());
                }
            }
        }
        if let Some(view) = self.bottom_pane.active_config_mut() {
            view.info = lines;
        }
    }
}
