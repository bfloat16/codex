use codex_protocol::workflow::WorkflowDetail;
use codex_protocol::workflow::WorkflowStatus;
use codex_workflows::AgentRequest;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;
use tokio::fs;

const MAX_BYTES: usize = 16 * 1024 * 1024;

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Checkpoint {
    pub request: AgentRequest,
    pub value: Value,
}

#[derive(Serialize, Deserialize)]
pub(super) struct History {
    pub detail: WorkflowDetail,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "super::explicit_args"
    )]
    pub args: Option<Value>,
    pub name: Option<String>,
    pub call_id: String,
    pub cache: Vec<Option<Checkpoint>>,
}

impl History {
    pub(super) fn prefix(&self) -> Vec<Checkpoint> {
        self.cache
            .iter()
            .map_while(Option::as_ref)
            .cloned()
            .collect()
    }

    pub(super) async fn persist(&self, dir: &Path) -> anyhow::Result<()> {
        let id = &self.detail.task.id;
        let bytes = serde_json::to_vec(self)?;
        write(dir, id, bytes).await
    }
}

pub(super) async fn write(dir: &Path, id: &str, bytes: Vec<u8>) -> anyhow::Result<()> {
    anyhow::ensure!(bytes.len() <= MAX_BYTES, "Workflow history exceeds 16 MiB");
    let tmp = dir.join(format!("{id}.tmp"));
    fs::write(&tmp, bytes).await?;
    fs::rename(tmp, dir.join(format!("{id}.json"))).await?;
    Ok(())
}

pub(super) async fn restore(dir: &Path) -> Vec<History> {
    let mut histories = Vec::new();
    let Ok(mut files) = fs::read_dir(dir).await else {
        return histories;
    };
    let mut candidates = Vec::new();
    while let Ok(Some(file)) = files.next_entry().await {
        let path = file.path();
        if path.extension().is_some_and(|e| e == "json")
            && let Ok(metadata) = file.metadata().await
            && metadata.is_file()
            && metadata.len() <= MAX_BYTES as u64
        {
            candidates.push((metadata.modified().ok(), path));
        }
    }
    candidates.sort_unstable_by(|a, b| b.cmp(a));
    for (_, path) in candidates.into_iter().take(32) {
        if let Ok(raw) = fs::read(&path).await
            && let Ok(mut history) = serde_json::from_slice::<History>(&raw)
            && path.file_stem().and_then(|name| name.to_str()) == Some(&history.detail.task.id)
            && history.detail.task.id.starts_with("wf-")
        {
            if history.detail.task.status == WorkflowStatus::Running {
                history.detail.task.status = WorkflowStatus::Paused;
                history.detail.task.message = "Interrupted before completion".into();
            }
            histories.push(history);
        }
    }
    histories
}
