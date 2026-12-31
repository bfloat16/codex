use super::ChatWidget;
use codex_protocol::workflow::WorkflowAction;
use codex_protocol::workflow::WorkflowDetail;
use codex_protocol::workflow::WorkflowSnapshot;
use uuid::Uuid;

impl ChatWidget {
    pub(crate) fn show_workflow(&mut self, id: String) {
        if !self.workflows.contains_key(&id) {
            return;
        }
        self.show_tasks_view(crate::bottom_pane::TasksViewTab::Workflows);
        if let Some(view) = self.bottom_pane.tasks_view_mut() {
            view.open_workflow(id);
        }
    }

    pub(crate) fn begin_workflow_list(&mut self) -> u64 {
        self.workflow_revision += 1;
        self.workflow_revision
    }

    pub(super) fn on_workflow_updated(&mut self, task: WorkflowSnapshot) {
        self.workflow_revision += 1;
        self.workflows.insert(task.id.clone(), task);
        self.sync_workflows();
    }

    pub(crate) fn workflows_loaded(
        &mut self,
        revision: u64,
        result: Result<Vec<WorkflowSnapshot>, String>,
    ) {
        match result {
            Ok(tasks) => {
                // If a notification raced this list, only populate missing rows.
                if revision == self.workflow_revision {
                    self.workflows.clear();
                }
                for task in tasks {
                    self.workflows.entry(task.id.clone()).or_insert(task);
                }
                self.sync_workflows();
            }
            Err(err) if revision == self.workflow_revision => {
                if let Some(view) = self.bottom_pane.tasks_view_mut() {
                    view.workflow_error = Some(err);
                    self.request_redraw();
                }
            }
            Err(_) => {}
        }
    }

    fn sync_workflows(&mut self) {
        self.sync_background_tasks_footer_state();
        if let Some(view) = self.bottom_pane.tasks_view_mut() {
            view.apply_workflows(self.workflows.values().cloned().collect());
        }
        self.request_redraw();
    }

    pub(crate) fn workflow_read(&mut self, request: Uuid, result: Result<WorkflowDetail, String>) {
        if let Some(view) = self.bottom_pane.tasks_view_mut() {
            view.apply_workflow_read(request, result);
            self.request_redraw();
        }
    }

    pub(crate) fn workflow_controlled(
        &mut self,
        id: &str,
        action: WorkflowAction,
        result: Result<String, String>,
    ) {
        if let Some(view) = self.bottom_pane.tasks_view_mut() {
            view.apply_workflow_control(id, action, result);
            self.request_redraw();
        } else {
            match result {
                Ok(message) => self.add_info_message(message, /*hint*/ None),
                Err(err) => self.add_error_message(err),
            }
        }
    }
}
