use super::*;
use pretty_assertions::assert_eq;
use serde_json::json;

#[tokio::test]
async fn interrupted_history_restores_only_contiguous_successes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let step = json!({
        "request":{"prompt":"check","label":"inspect","phase":"review"},
        "value":{"ok":true}
    });
    let history: History = serde_json::from_value(json!({
        "detail":{
            "task":{"id":"wf-demo","name":"demo","description":"review","status":"running",
                "startedAt":1,"endedAt":null,"finished":2,"total":3,"message":"busy"},
            "script":"export const meta = {name:'demo',description:'review'}",
            "phases":["review"],"agents":[],"logs":[],"result":null
        },
        "name":null,"args":null,"call_id":"demo","cache":[step,null,step]
    }))?;
    history.persist(dir.path()).await?;
    let mut saved = restore(dir.path()).await;
    let loaded = saved
        .pop()
        .ok_or_else(|| anyhow::anyhow!("missing history"))?;
    assert_eq!(loaded.detail.task.status, WorkflowStatus::Paused);
    assert_eq!(loaded.args, Some(Value::Null));
    assert_eq!(
        loaded
            .prefix()
            .into_iter()
            .map(|step| step.value)
            .collect::<Vec<_>>(),
        vec![json!({"ok":true})]
    );
    Ok(())
}
