//! A read owns one request token, so closing and reopening the same run cannot reuse a stale reply.
use super::*;
use crate::bottom_pane::background_controls;
use codex_protocol::workflow::WorkflowAgent;
use codex_protocol::workflow::WorkflowAgentStatus as Status;
use codex_protocol::workflow::WorkflowDetail;
use crossterm::event::KeyEventKind;
use crossterm::event::KeyModifiers;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Level {
    #[default]
    Phases,
    Agents,
    Transcript,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Preview {
    Script,
    Logs,
}

#[derive(Clone, Debug)]
pub(super) struct Save {
    pub(super) name: String,
    pub(super) project: bool,
    pub(super) overwrite: bool,
}

#[derive(Clone, Debug, Default)]
pub(in crate::bottom_pane) struct Browser {
    pub(super) id: String,
    pub(super) detail: Option<WorkflowDetail>,
    pub(super) level: Level,
    pub(super) preview: Option<Preview>,
    pub(super) phase: usize,
    pub(super) agent: usize,
    pub(super) filter: Option<Status>,
    pub(super) scroll: usize,
    pub(super) expanded: bool,
    pub(super) bottom: Cell<usize>,
    pub(super) page: Cell<usize>,
    pub(super) save: Option<Save>,
    pub(super) notice: Option<Result<String, String>>,
    pub(super) pending: Option<WorkflowAction>,
    request: Option<Uuid>,
    refresh_again: bool,
    guard_replacement: bool,
}

impl TasksView {
    pub(crate) fn apply_workflows(&mut self, mut tasks: Vec<WorkflowSnapshot>) {
        let prev = self.selected_row_id();
        tasks.sort_by(|a, b| a.id.cmp(&b.id));
        self.workflow_error = None;
        self.workflows = tasks;
        self.clamp_selection(prev.as_ref());
        if let TasksViewScreen::Workflow(browser) = &self.screen
            && self
                .workflows
                .iter()
                .any(|task| task.id == browser.id && workflow_active(task))
        {
            self.final_read = true;
        }
    }

    pub(crate) fn apply_workflow_read(
        &mut self,
        request: Uuid,
        result: Result<WorkflowDetail, String>,
    ) {
        let TasksViewScreen::Workflow(browser) = &mut self.screen else {
            return;
        };
        if browser.request != Some(request) {
            return;
        }
        browser.request = None;
        match result {
            Ok(mut detail) => {
                let phase = browser.phase_name().map(str::to_owned);
                let agent = browser.agents().get(browser.agent).map(|a| a.index);
                for a in &detail.agents {
                    if !detail.phases.contains(&a.phase) {
                        detail.phases.push(a.phase.clone());
                    }
                }
                browser.phase = detail
                    .phases
                    .iter()
                    .position(|p| Some(p) == phase.as_ref())
                    .unwrap_or_default();
                browser.detail = Some(detail);
                let agents = browser.agents();
                let selected = agents.iter().position(|a| Some(a.index) == agent);
                let fallback = browser.agent.min(agents.len().saturating_sub(1));
                if agent.is_some() && selected.is_none() && browser.level != Level::Phases {
                    browser.guard_replacement = true;
                }
                if browser.level == Level::Transcript && selected.is_none() {
                    browser.level = Level::Agents;
                    if browser.preview.is_none() {
                        browser.scroll = 0;
                    }
                }
                browser.agent = selected.unwrap_or(fallback);
            }
            Err(err) => browser.notice = Some(Err(err)),
        }
        if std::mem::take(&mut browser.refresh_again) {
            browser.refresh(&self.app_event_tx);
        }
    }

    pub(crate) fn apply_workflow_control(
        &mut self,
        id: &str,
        action: WorkflowAction,
        result: Result<String, String>,
    ) {
        let TasksViewScreen::Workflow(browser) = &mut self.screen else {
            self.workflow_error = result.err();
            return;
        };
        if browser.id != id || browser.pending.as_ref() != Some(&action) {
            return;
        }
        browser.pending = None;
        if let Some(save) = &mut browser.save {
            if result.is_ok() {
                browser.save = None;
            } else if result
                .as_ref()
                .is_err_and(|err| err.to_lowercase().contains("already exists"))
            {
                save.overwrite = true;
            }
        } else {
            browser.refresh(&self.app_event_tx);
        }
        browser.notice = Some(result);
    }
}

impl Browser {
    pub(super) fn new(id: String) -> Self {
        Self {
            id,
            ..Self::default()
        }
    }

    pub(super) fn refresh(&mut self, tx: &AppEventSender) {
        if self.request.is_some() {
            self.refresh_again = true;
            return;
        }
        let request = Uuid::new_v4();
        self.request = Some(request);
        tx.send(AppEvent::ReadWorkflow {
            id: self.id.clone(),
            request,
        });
    }

    pub(super) fn phase_name(&self) -> Option<&str> {
        self.detail
            .as_ref()?
            .phases
            .get(self.phase)
            .map(String::as_str)
    }

    pub(super) fn agents(&self) -> Vec<&WorkflowAgent> {
        let Some(detail) = &self.detail else {
            return Vec::new();
        };
        let phase = self.phase_name();
        detail
            .agents
            .iter()
            .filter(|a| {
                Some(a.phase.as_str()) == phase && self.filter.is_none_or(|s| s == a.status)
            })
            .collect()
    }

    fn control(&mut self, tx: &AppEventSender, action: WorkflowAction) {
        if self.pending.is_none() {
            self.pending = Some(action.clone());
            tx.send(AppEvent::ControlWorkflow {
                id: self.id.clone(),
                action,
            });
        }
    }

    pub(super) fn edit_name(&mut self, key: KeyEvent, tx: &AppEventSender) {
        if key.kind == KeyEventKind::Release || self.pending.is_some() {
            return;
        }
        let Some(save) = &mut self.save else { return };
        self.notice = None;
        match key.code {
            KeyCode::Esc => self.save = None,
            KeyCode::Enter if key.kind == KeyEventKind::Press && !save.name.is_empty() => {
                let action = WorkflowAction::Save {
                    name: save.name.clone(),
                    project: save.project,
                    overwrite: save.overwrite,
                };
                self.control(tx, action);
            }
            code => {
                save.overwrite = false;
                match code {
                    KeyCode::Tab | KeyCode::Left | KeyCode::Right => save.project = !save.project,
                    KeyCode::Backspace => {
                        save.name.pop();
                    }
                    KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        save.name.clear()
                    }
                    KeyCode::Char(c)
                        if !crate::key_hint::has_ctrl_or_alt(key.modifiers)
                            && save.name.len() < 128
                            && (c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) =>
                    {
                        save.name.push(c)
                    }
                    _ => {}
                }
            }
        }
    }

    // Returning false pops back to the parent task list.
    pub(super) fn navigate(
        &mut self,
        code: KeyCode,
        task: &WorkflowSnapshot,
        tx: &AppEventSender,
    ) -> bool {
        self.notice = None;
        let page = self.page.get().max(1);
        let active = task.status == WorkflowStatus::Running;
        match code {
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Left => {
                self.scroll = 0;
                if self.preview.take().is_none() {
                    self.level = match self.level {
                        Level::Phases => return false,
                        Level::Agents => {
                            if self.filter.is_some() {
                                let selected = self.agents().get(self.agent).map(|a| a.index);
                                self.filter = None;
                                self.agent = self
                                    .agents()
                                    .iter()
                                    .position(|a| Some(a.index) == selected)
                                    .unwrap_or_default();
                            }
                            Level::Phases
                        }
                        Level::Transcript => Level::Agents,
                    };
                }
            }
            KeyCode::Char('p') if workflow_active(task) => {
                self.control(
                    tx,
                    if active {
                        WorkflowAction::Pause
                    } else {
                        WorkflowAction::Resume
                    },
                );
            }
            KeyCode::Char('s')
                if self.pending.is_none()
                    && self.detail.as_ref().is_some_and(|d| !d.script.is_empty()) =>
            {
                let name = task
                    .name
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '_' {
                            c
                        } else {
                            '-'
                        }
                    })
                    .take(128)
                    .collect();
                self.save = Some(Save {
                    name,
                    project: false,
                    overwrite: false,
                });
            }
            KeyCode::Char('v' | 'l') => {
                let preview = if code == KeyCode::Char('v') {
                    Preview::Script
                } else {
                    Preview::Logs
                };
                self.preview = (self.preview != Some(preview)).then_some(preview);
                self.scroll = if self.preview == Some(Preview::Logs) {
                    usize::MAX
                } else {
                    0
                };
            }
            _ if self.preview.is_some() => background_controls::navigate_detail(
                code,
                &mut self.scroll,
                self.bottom.get(),
                page,
            ),
            KeyCode::Char('x') if active && self.level == Level::Phases => {
                self.control(tx, WorkflowAction::Stop)
            }
            KeyCode::Char('r') if self.level == Level::Phases => self.refresh(tx),
            KeyCode::Char('x' | 'r') if active && self.level != Level::Phases => {
                if std::mem::take(&mut self.guard_replacement) {
                    self.notice = Some(Err(
                        "Agent selection changed. Check the new selection.".into()
                    ));
                    return true;
                }
                if let Some(agent) = self.agents().get(self.agent)
                    && agent.status == Status::Running
                {
                    let index = agent.index;
                    self.control(
                        tx,
                        if code == KeyCode::Char('x') {
                            WorkflowAction::Skip { index }
                        } else {
                            WorkflowAction::Restart { index }
                        },
                    );
                }
            }
            KeyCode::Char('f') if self.level == Level::Agents => {
                self.guard_replacement = false;
                self.filter = match self.filter {
                    None => Some(Status::Running),
                    Some(Status::Running) => Some(Status::Queued),
                    Some(Status::Queued) => Some(Status::Failed),
                    Some(Status::Failed) => Some(Status::Completed),
                    Some(Status::Completed) => Some(Status::Skipped),
                    Some(Status::Skipped) => None,
                };
                self.agent = 0;
            }
            KeyCode::Enter | KeyCode::Right => {
                self.guard_replacement = false;
                if self.level == Level::Phases && self.phase_name().is_some() {
                    self.level = Level::Agents;
                } else if self.level == Level::Agents && !self.agents().is_empty() {
                    self.level = Level::Transcript;
                    self.expanded = false;
                    self.scroll = 0;
                } else if self.level == Level::Transcript && code == KeyCode::Enter {
                    self.expanded = !self.expanded;
                    self.scroll = 0;
                }
            }
            _ if self.level == Level::Transcript => background_controls::navigate_detail(
                code,
                &mut self.scroll,
                self.bottom.get(),
                page,
            ),
            _ => {
                let phases = self.level == Level::Phases;
                let len = if phases {
                    self.detail.as_ref().map_or(0, |d| d.phases.len())
                } else {
                    self.agents().len()
                };
                let mut scroll = ScrollState::new();
                scroll.selected_idx = Some(if phases { self.phase } else { self.agent });
                if background_controls::navigate_list(code, &mut scroll, len, page) {
                    self.guard_replacement = false;
                    if phases {
                        let next = scroll.selected_idx.unwrap_or_default();
                        if next != self.phase {
                            self.phase = next;
                            self.agent = 0;
                        }
                    } else {
                        self.agent = scroll.selected_idx.unwrap_or_default();
                    }
                }
            }
        }
        true
    }
}
