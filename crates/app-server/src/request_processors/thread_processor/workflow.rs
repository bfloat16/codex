use super::THREAD_LIST_DEFAULT_LIMIT;
use super::THREAD_LIST_MAX_LIMIT;
use super::ThreadRequestProcessor;
use crate::error_code::invalid_request;
use codex_app_server_protocol::ClientResponsePayload;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::ThreadWorkflowControlParams;
use codex_app_server_protocol::ThreadWorkflowControlResponse;
use codex_app_server_protocol::ThreadWorkflowListParams;
use codex_app_server_protocol::ThreadWorkflowListResponse;
use codex_app_server_protocol::ThreadWorkflowReadParams;
use codex_app_server_protocol::ThreadWorkflowReadResponse;
use codex_protocol::workflow::WorkflowSnapshot;

impl ThreadRequestProcessor {
    pub(crate) async fn thread_workflow_list(
        &self,
        params: ThreadWorkflowListParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let (_, thread) = self.load_thread(&params.thread_id).await?;
        let page = paginate_workflows(thread.list_workflows().await, params.cursor, params.limit)?;
        Ok(Some(page.into()))
    }

    pub(crate) async fn thread_workflow_read(
        &self,
        params: ThreadWorkflowReadParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let ThreadWorkflowReadParams { thread_id, id } = params;
        let (_, thread) = self.load_thread(&thread_id).await?;
        let detail = thread
            .read_workflow(&id)
            .await
            .ok_or_else(|| invalid_request(format!("workflow not found: {id}")))?;
        Ok(Some(ThreadWorkflowReadResponse { detail }.into()))
    }

    pub(crate) async fn thread_workflow_control(
        &self,
        params: ThreadWorkflowControlParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let (_, thread) = self.load_thread(&params.thread_id).await?;
        let message = thread
            .control_workflow(&params.id, params.action)
            .await
            .map_err(invalid_request)?;
        Ok(Some(ThreadWorkflowControlResponse { message }.into()))
    }
}

fn paginate_workflows(
    workflows: Vec<WorkflowSnapshot>,
    cursor: Option<String>,
    limit: Option<u32>,
) -> Result<ThreadWorkflowListResponse, JSONRPCErrorError> {
    // Consume through the previous page's last workflow, even if newer tasks were prepended.
    let mut workflows = workflows.into_iter();
    if let Some(cursor) = cursor
        && !workflows.any(|task| task.id == cursor)
    {
        return Err(invalid_request("invalid workflow cursor"));
    }
    let limit = limit
        .map(|limit| limit as usize)
        .unwrap_or(THREAD_LIST_DEFAULT_LIMIT)
        .clamp(1, THREAD_LIST_MAX_LIMIT);
    let has_more = workflows.len() > limit;
    let data: Vec<_> = workflows.take(limit).collect();
    let next_cursor = data.last().filter(|_| has_more).map(|task| task.id.clone());
    Ok(ThreadWorkflowListResponse { data, next_cursor })
}

#[cfg(test)]
#[path = "../../../test/request_processors/workflow_tests.rs"]
mod tests;
