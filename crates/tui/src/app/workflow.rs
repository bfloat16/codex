//! Keep workflow requests off the draw loop and route replies to their originating thread.
use super::App;
use super::AppEvent;
use super::AppServerSession;
use super::ThreadId;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ThreadWorkflowControlParams;
use codex_app_server_protocol::ThreadWorkflowControlResponse;
use codex_app_server_protocol::ThreadWorkflowListParams;
use codex_app_server_protocol::ThreadWorkflowListResponse;
use codex_app_server_protocol::ThreadWorkflowReadParams;
use codex_app_server_protocol::ThreadWorkflowReadResponse;
use std::time::Duration;
use uuid::Uuid;

async fn request<T: serde::de::DeserializeOwned>(
    handle: &AppServerRequestHandle,
    rpc: ClientRequest,
) -> Result<T, String> {
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), handle.request_typed(rpc))
        .await
        .map_err(|_| "Workflow request timed out".to_string())?
        .map_err(|err| err.to_string())
}

impl App {
    pub(super) fn list_workflows(&mut self, server: &AppServerSession, thread_id: ThreadId) {
        let handle = server.request_handle();
        let tx = self.app_event_tx.clone();
        let revision = self.chat_widget.begin_workflow_list();
        tokio::spawn(async move {
            let mut cursor = None;
            let mut tasks = Vec::new();
            let result = loop {
                let rpc = ClientRequest::ThreadWorkflowList {
                    request_id: RequestId::String(format!("workflows-{}", Uuid::new_v4())),
                    params: ThreadWorkflowListParams {
                        thread_id: thread_id.to_string(),
                        cursor: cursor.clone(),
                        limit: Some(100),
                    },
                };
                match request::<ThreadWorkflowListResponse>(&handle, rpc).await {
                    Err(err) => break Err(err),
                    Ok(page) => {
                        tasks.extend(page.data);
                        if page.next_cursor.is_none() || page.next_cursor == cursor {
                            break Ok(tasks);
                        }
                        cursor = page.next_cursor;
                    }
                }
            };
            tx.send(AppEvent::WorkflowsLoaded {
                thread_id,
                revision,
                result,
            });
        });
    }

    pub(super) fn handle_workflow_event(&mut self, server: &mut AppServerSession, event: AppEvent) {
        let current = self
            .current_displayed_thread_id()
            .or(self.primary_thread_id);
        match event {
            AppEvent::ReadWorkflow { id, request: token } => {
                let Some(thread_id) = current else {
                    self.chat_widget
                        .workflow_read(token, Err("No active session attached".into()));
                    return;
                };
                let handle = server.request_handle();
                let tx = self.app_event_tx.clone();
                let rpc = ClientRequest::ThreadWorkflowRead {
                    request_id: server.next_request_id(),
                    params: ThreadWorkflowReadParams {
                        thread_id: thread_id.to_string(),
                        id,
                    },
                };
                tokio::spawn(async move {
                    let result = request::<ThreadWorkflowReadResponse>(&handle, rpc)
                        .await
                        .map(|r| r.detail);
                    tx.send(AppEvent::WorkflowRead {
                        thread_id,
                        request: token,
                        result,
                    });
                });
            }
            AppEvent::ControlWorkflow { id, action } => {
                let Some(thread_id) = current else {
                    self.chat_widget.workflow_controlled(
                        &id,
                        action,
                        Err("No active session attached".into()),
                    );
                    return;
                };
                let handle = server.request_handle();
                let tx = self.app_event_tx.clone();
                let rpc = ClientRequest::ThreadWorkflowControl {
                    request_id: server.next_request_id(),
                    params: ThreadWorkflowControlParams {
                        thread_id: thread_id.to_string(),
                        id: id.clone(),
                        action: action.clone(),
                    },
                };
                tokio::spawn(async move {
                    let response = request::<ThreadWorkflowControlResponse>(&handle, rpc).await;
                    let result = response.map(|r| r.message);
                    tx.send(AppEvent::WorkflowControlled {
                        thread_id,
                        id,
                        action,
                        result,
                    });
                });
            }
            AppEvent::WorkflowsLoaded {
                thread_id,
                revision,
                result,
            } if current == Some(thread_id) => {
                self.chat_widget.workflows_loaded(revision, result);
            }
            AppEvent::WorkflowRead {
                thread_id,
                request,
                result,
            } if current == Some(thread_id) => {
                self.chat_widget.workflow_read(request, result);
            }
            AppEvent::WorkflowControlled {
                thread_id,
                id,
                action,
                result,
            } if current == Some(thread_id) => {
                if result.is_ok() {
                    self.list_workflows(server, thread_id);
                }
                self.chat_widget.workflow_controlled(&id, action, result);
            }
            _ => {}
        }
    }
}
