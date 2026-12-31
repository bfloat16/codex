//! `/effort` previews both settings locally until the user accepts the view.

use super::BottomPaneView;
use super::CancellationEvent;
use super::ViewCompletion;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use crate::history_cell;
use crate::render::renderable::Renderable;
use crate::width::display_width;
use codex_protocol::config_types::ModeKind;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::openai_models::ReasoningEffortPreset;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;

pub(crate) struct EffortSliderParams {
    pub model: String,
    pub levels: Vec<ReasoningEffortPreset>,
    pub current: Option<ReasoningEffort>,
    pub mode: ModeKind,
    pub ultra_warning: Option<String>,
    /// `None` means workflows are unavailable.
    pub ultracode: Option<bool>,
    pub app_event_tx: AppEventSender,
}

impl EffortSliderParams {
    pub(crate) fn apply_level(&self, value: &str) -> Result<(), String> {
        if value.eq_ignore_ascii_case("auto") {
            self.apply_effort(/*effort*/ None, Scope::Default);
            return Ok(());
        }
        let Some(level) = self
            .levels
            .iter()
            .find(|level| level.effort.as_str().eq_ignore_ascii_case(value))
        else {
            if self.levels.is_empty() {
                return Err(format!(
                    "Reasoning effort is unavailable for {}.",
                    self.model
                ));
            }
            let choices = self
                .levels
                .iter()
                .map(|level| level.effort.as_str())
                .collect::<Vec<_>>()
                .join("|");
            return Err(format!(
                "Usage: /effort <auto|{choices}> or /effort ultracode [on|off]"
            ));
        };
        self.apply_effort(Some(&level.effort), Scope::Default);
        Ok(())
    }

    fn apply_effort(&self, effort: Option<&ReasoningEffort>, scope: Scope) {
        let tx = &self.app_event_tx;
        let model = self.model.clone();
        if effort == Some(&ReasoningEffort::Ultra) {
            tx.send(AppEvent::ApplyAdvancedReasoning {
                model,
                effort: ReasoningEffort::Ultra,
            });
            if let Some(warning) = &self.ultra_warning {
                tx.send(AppEvent::InsertHistoryCell(Box::new(
                    history_cell::new_warning_event(warning.clone()),
                )));
            }
        } else if self.mode == ModeKind::Plan && scope == Scope::Session {
            tx.send(AppEvent::UpdatePlanModeReasoningEffort(effort.cloned()));
        } else if self.mode == ModeKind::Plan {
            tx.send(AppEvent::OpenPlanReasoningScopePrompt {
                model,
                effort: effort.cloned(),
            });
        } else {
            tx.send(AppEvent::UpdateReasoningEffort(effort.cloned()));
            if scope == Scope::Default {
                tx.send(AppEvent::PersistReasoningEffort(effort.cloned()));
            }
        }
    }
}

#[derive(PartialEq)]
enum Scope {
    Default,
    Session,
}

pub(crate) struct EffortSlider {
    params: EffortSliderParams,
    initial: usize,
    selected: usize,
    ultracode: Option<bool>,
    completion: Option<ViewCompletion>,
}

impl EffortSlider {
    pub(crate) fn new(params: EffortSliderParams) -> Self {
        let initial = params
            .levels
            .iter()
            .position(|level| Some(&level.effort) == params.current.as_ref())
            .unwrap_or_default();
        Self {
            initial,
            selected: initial,
            ultracode: params.ultracode,
            params,
            completion: None,
        }
    }

    fn lines(&self, width: u16) -> Vec<Line<'_>> {
        let width = usize::from(width.saturating_sub(4)).max(1);
        let mut lines = vec![
            Line::from(vec!["Effort  ".bold(), self.params.model.as_str().dim()]),
            Line::default(),
        ];
        let levels = &self.params.levels;
        let mut labels = Line::default();
        let mut marker = 0;
        for (index, level) in levels.iter().enumerate() {
            if index != 0 {
                labels.push_span("    ");
            }
            let label = level.effort.as_str();
            if index == self.selected {
                marker = labels.width() + display_width(label) / 2;
                labels.push_span(label.cyan().bold());
            } else {
                labels.push_span(label.dim());
            }
        }
        let track_width = labels.width().max(16);
        let mut toggle = match self.ultracode {
            Some(true) => Line::from("Ultracode  on ".cyan().bold()),
            Some(false) => Line::from(vec!["Ultracode  ".bold(), "off".dim()]),
            None => Line::from("Ultracode".dim()),
        };
        let hint = if self.ultracode.is_some() {
            "tab to toggle"
        } else {
            "Workflows disabled"
        };
        let mut stacked = true;
        if levels.len() > 1 && track_width <= width {
            labels.push_span(" ".repeat(track_width - labels.width()));
            let gap = " ".repeat(track_width - 13);
            let mut scale = Line::from(format!("Faster{gap}Smarter"));
            let mut track = Line::from(vec![
                "─".repeat(marker).dim(),
                "▲".cyan().bold(),
                "─".repeat(track_width.saturating_sub(marker + 1)).dim(),
            ]);
            let toggle_width = toggle.width().max(hint.len());
            if track_width + 6 + toggle_width <= width {
                stacked = false;
                scale.push_span(" ".repeat(6 + toggle_width));
                track.push_span("      ");
                let padding = toggle_width - toggle.width();
                track.spans.append(&mut toggle.spans);
                track.push_span(" ".repeat(padding));
                labels.push_span("      ");
                labels.push_span(hint.dim());
                labels.push_span(" ".repeat(toggle_width - hint.len()));
            }
            lines.extend([scale.centered(), track.centered(), labels.centered()]);
        } else if let Some(level) = levels.get(self.selected) {
            let left = if self.selected > 0 { "← " } else { "  " };
            let right = if self.selected + 1 < levels.len() {
                " →"
            } else {
                "  "
            };
            lines.push(
                Line::from(vec![
                    left.dim(),
                    level.effort.as_str().cyan().bold(),
                    right.dim(),
                ])
                .centered(),
            );
        } else {
            lines.push(Line::from("Reasoning effort unavailable".dim()).centered());
        }
        if stacked {
            lines.push(Line::default());
            lines.push(toggle.centered());
            lines.push(Line::from(hint.dim()).centered());
        }
        if self.ultracode == Some(true) {
            lines.extend(
                textwrap::wrap(
                    "Use workflows for substantive requests in this session.",
                    width,
                )
                .into_iter()
                .map(|line| Line::from(line.into_owned().dim()).centered()),
            );
        }
        lines.push(Line::default());
        let mut shortcuts = Vec::new();
        if levels.len() > 1 {
            shortcuts.push(("← →", "adjust"));
        }
        shortcuts.push(("Enter", "apply"));
        if levels.len() > 1 {
            shortcuts.push(("s", "session only"));
        }
        shortcuts.push(("Esc", "cancel"));
        lines.extend(super::full_screen::shortcuts(
            shortcuts, "Esc", width, /*height*/ 8,
        ));
        lines
    }
}

impl Renderable for EffortSlider {
    fn desired_height(&self, width: u16) -> u16 {
        self.lines(width).len() as u16
    }

    fn render(&self, area: Rect, buf: &mut Buffer) {
        let inner = area.inner(ratatui::layout::Margin::new(
            /*horizontal*/ 2, /*vertical*/ 0,
        ));
        Paragraph::new(self.lines(area.width)).render(inner, buf);
    }
}

impl BottomPaneView for EffortSlider {
    fn handle_key_event(&mut self, key_event: KeyEvent) {
        let levels = &self.params.levels;
        match key_event.code {
            KeyCode::Left => self.selected = self.selected.saturating_sub(1),
            KeyCode::Right if self.selected + 1 < levels.len() => self.selected += 1,
            KeyCode::Tab => self.ultracode = self.ultracode.map(|enabled| !enabled),
            KeyCode::Enter | KeyCode::Char('s') => {
                if self.selected != self.initial {
                    let scope = if key_event.code == KeyCode::Enter {
                        Scope::Default
                    } else {
                        Scope::Session
                    };
                    self.params
                        .apply_effort(Some(&levels[self.selected].effort), scope);
                }
                if self.ultracode != self.params.ultracode {
                    self.params.app_event_tx.send(AppEvent::SetUltracode {
                        enabled: self.ultracode,
                    });
                }
                self.completion = Some(ViewCompletion::Accepted);
            }
            _ => {}
        }
    }

    fn on_ctrl_c(&mut self) -> CancellationEvent {
        self.completion = Some(ViewCompletion::Cancelled);
        CancellationEvent::Handled
    }

    fn is_complete(&self) -> bool {
        self.completion.is_some()
    }

    fn completion(&self) -> Option<ViewCompletion> {
        self.completion
    }
}
