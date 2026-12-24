use pretty_assertions::assert_eq;
use serde_json::json;

use super::*;

#[test]
fn thread_metadata_patch_round_trips_optional_clears() {
    let patch = ThreadMetadataPatch {
        name: Some(None),
        reasoning_effort: Some(None),
        thread_source: Some(None),
        agent_nickname: Some(None),
        agent_role: Some(None),
        agent_path: Some(None),
        ..Default::default()
    };

    let value = serde_json::to_value(&patch).expect("serialize patch");
    assert_eq!(value["name"], json!(null));
    assert_eq!(value["reasoning_effort"], json!(null));
    assert_eq!(value["thread_source"], json!(null));
    assert_eq!(value["agent_nickname"], json!(null));
    assert_eq!(value["agent_role"], json!(null));
    assert_eq!(value["agent_path"], json!(null));

    let decoded: ThreadMetadataPatch = serde_json::from_value(value).expect("deserialize patch");
    assert_eq!(decoded.name, Some(None));
    assert_eq!(decoded.reasoning_effort, Some(None));
    assert_eq!(decoded.thread_source, Some(None));
    assert_eq!(decoded.agent_nickname, Some(None));
    assert_eq!(decoded.agent_role, Some(None));
    assert_eq!(decoded.agent_path, Some(None));
}

#[test]
fn git_info_patch_round_trips_optional_clears() {
    let patch = ThreadMetadataPatch {
        git_info: Some(GitInfoPatch {
            sha: None,
            branch: Some(Some("main".to_string())),
            origin_url: Some(None),
        }),
        ..Default::default()
    };

    let value = serde_json::to_value(&patch).expect("serialize patch");
    assert_eq!(
        value["git_info"],
        json!({
            "branch": "main",
            "origin_url": null,
        })
    );

    let decoded: ThreadMetadataPatch = serde_json::from_value(value).expect("deserialize patch");
    assert_eq!(
        decoded.git_info,
        Some(GitInfoPatch {
            sha: None,
            branch: Some(Some("main".to_string())),
            origin_url: Some(None),
        })
    );
}

#[test]
fn thread_metadata_patch_accepts_missing_fields() {
    let decoded: ThreadMetadataPatch =
        serde_json::from_value(json!({})).expect("deserialize legacy patch");

    assert!(decoded.is_empty());
}

#[test]
fn canonical_history_mode_uses_first_session_meta() {
    assert_eq!(
        canonical_history_mode_from_rollout_items(&[
            session_meta(ThreadHistoryMode::Legacy),
            session_meta(ThreadHistoryMode::Paginated),
        ]),
        ThreadHistoryMode::Legacy
    );
}

#[test]
fn thread_metadata_patch_merge_uses_presence_semantics() {
    let mut current = ThreadMetadataPatch {
        name: Some(Some("old name".to_string())),
        preview: Some("old preview".to_string()),
        git_info: Some(GitInfoPatch {
            sha: Some(Some("abc123".to_string())),
            branch: Some(Some("main".to_string())),
            origin_url: None,
        }),
        ..Default::default()
    };

    current.merge(ThreadMetadataPatch {
        name: Some(None),
        preview: None,
        title: Some("new title".to_string()),
        git_info: Some(GitInfoPatch {
            sha: None,
            branch: Some(Some("feature".to_string())),
            origin_url: Some(None),
        }),
        ..Default::default()
    });

    assert_eq!(current.name, Some(None));
    assert_eq!(current.preview.as_deref(), Some("old preview"));
    assert_eq!(current.title.as_deref(), Some("new title"));
    assert_eq!(
        current.git_info,
        Some(GitInfoPatch {
            sha: Some(Some("abc123".to_string())),
            branch: Some(Some("feature".to_string())),
            origin_url: Some(None),
        })
    );
}

fn session_meta(history_mode: ThreadHistoryMode) -> RolloutItem {
    RolloutItem::SessionMeta(codex_protocol::protocol::SessionMetaLine {
        meta: codex_protocol::protocol::SessionMeta {
            history_mode,
            ..Default::default()
        },
        git: None,
    })
}
