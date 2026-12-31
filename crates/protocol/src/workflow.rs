use schemars::JsonSchema;
use serde::Deserialize;
use serde::Serialize;
use ts_rs::TS;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct WorkflowSnapshot {
    pub id: String,
    pub name: String,
    pub description: String,
    pub status: WorkflowStatus,
    /// Unix timestamp in seconds.
    pub started_at: i64,
    /// Unix timestamp in seconds, if the workflow has ended.
    pub ended_at: Option<i64>,
    pub finished: u32,
    pub total: u32,
    pub message: String,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase", export_to = "v2/")]
pub enum WorkflowStatus {
    Running,
    Paused,
    Completed,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct WorkflowDetail {
    pub task: WorkflowSnapshot,
    pub phases: Vec<String>,
    pub agents: Vec<WorkflowAgent>,
    pub logs: Vec<String>,
    pub script: String,
    pub result: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export_to = "v2/")]
pub struct WorkflowAgent {
    pub index: u32,
    pub phase: String,
    pub label: String,
    pub prompt: String,
    pub status: WorkflowAgentStatus,
    pub thread_id: Option<String>,
    pub tokens: u64,
    pub elapsed_ms: u64,
    pub activity: Vec<String>,
    pub result: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase", export_to = "v2/")]
pub enum WorkflowAgentStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(tag = "type", rename_all = "camelCase", export_to = "v2/")]
pub enum WorkflowAction {
    Pause,
    Resume,
    Stop,
    Skip {
        index: u32,
    },
    Restart {
        index: u32,
    },
    Save {
        name: String,
        project: bool,
        overwrite: bool,
    },
}
