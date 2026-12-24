use super::*;
use codex_protocol::protocol::TurnContextItem;
use codex_rollout::RolloutLine;
use core_test_support::responses::start_mock_server;
use core_test_support::test_codex::test_codex;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn doctor_uses_loaded_feedback_thread_cwd() -> anyhow::Result<()> {
    let server = start_mock_server().await;
    let test = test_codex().build_with_auto_env(&server).await?;
    let daemon_workspace = tempfile::tempdir()?;

    let cwd = feedback_cwd(
        &test.thread_manager,
        /*state_db*/ None,
        Some(test.session_configured.thread_id),
        daemon_workspace.path(),
    )
    .await;

    assert_eq!(cwd, test.cwd_path());
    Ok(())
}

#[test]
fn feedback_tags_drop_unverified_client_prompt_tags() {
    let mut upload_tags = BTreeMap::from([
        ("custom".to_string(), "preserved".to_string()),
        (
            "prompt_hash".to_string(),
            "unverified-client-hash".to_string(),
        ),
        ("prompt_version".to_string(), "client-prompt-v1".to_string()),
    ]);

    apply_feedback_turn_metadata(&mut upload_tags, /*turn_metadata*/ None);

    assert_eq!(
        upload_tags,
        BTreeMap::from([("custom".to_string(), "preserved".to_string())])
    );
}

#[test]
fn feedback_tags_drop_client_prompt_hash_when_rollout_has_no_hash() {
    let mut upload_tags = BTreeMap::from([(
        "prompt_hash".to_string(),
        "unverified-client-hash".to_string(),
    )]);

    apply_feedback_turn_metadata(
        &mut upload_tags,
        Some(FeedbackTurnMetadata {
            model: "reported-model".to_string(),
            effort: Some(ReasoningEffort::High),
            prompt_hash: None,
        }),
    );

    assert_eq!(
        upload_tags,
        BTreeMap::from([
            ("effort".to_string(), "Some(High)".to_string()),
            ("model".to_string(), "reported-model".to_string()),
        ])
    );
}

#[test]
fn feedback_tags_replace_client_prompt_hash_with_rollout_hash() {
    let mut upload_tags = BTreeMap::from([(
        "prompt_hash".to_string(),
        "unverified-client-hash".to_string(),
    )]);

    apply_feedback_turn_metadata(
        &mut upload_tags,
        Some(FeedbackTurnMetadata {
            model: "reported-model".to_string(),
            effort: Some(ReasoningEffort::High),
            prompt_hash: Some("rollout-prompt-hash".to_string()),
        }),
    );

    assert_eq!(
        upload_tags,
        BTreeMap::from([
            ("effort".to_string(), "Some(High)".to_string()),
            ("model".to_string(), "reported-model".to_string()),
            ("prompt_hash".to_string(), "rollout-prompt-hash".to_string(),),
        ])
    );
}

#[tokio::test]
async fn feedback_tags_do_not_trust_the_prompt_version_from_the_reported_rollout() {
    let (_tempdir, rollout_path) =
        feedback_rollout(&[("turn-1", "synthetic-model", Some(ReasoningEffort::High))]);
    let mut upload_tags = BTreeMap::from([(
        "prompt_version".to_string(),
        "unverified-client-prompt".to_string(),
    )]);

    let turn_metadata = feedback_turn_metadata_from_rollout(&rollout_path, Some("turn-1")).await;
    apply_feedback_turn_metadata(&mut upload_tags, turn_metadata);

    assert_eq!(
        upload_tags,
        BTreeMap::from([
            ("effort".to_string(), "Some(High)".to_string()),
            ("model".to_string(), "synthetic-model".to_string()),
            (
                "prompt_hash".to_string(),
                normalized_prompt_hash("actual developer prompt"),
            ),
        ])
    );
}

#[tokio::test]
async fn feedback_metadata_uses_the_reported_turn() {
    let (_tempdir, rollout_path) = feedback_rollout(&[
        ("turn-1", "reported-model", Some(ReasoningEffort::High)),
        ("turn-2", "newer-model", Some(ReasoningEffort::Ultra)),
    ]);

    assert_eq!(
        feedback_turn_metadata_from_rollout(&rollout_path, Some("turn-1")).await,
        Some(FeedbackTurnMetadata {
            model: "reported-model".to_string(),
            effort: Some(ReasoningEffort::High),
            prompt_hash: Some(normalized_prompt_hash("actual developer prompt")),
        })
    );
}

#[tokio::test]
async fn feedback_metadata_uses_the_latest_turn_when_no_turn_is_reported() {
    let (_tempdir, rollout_path) = feedback_rollout(&[
        ("turn-1", "older-model", Some(ReasoningEffort::High)),
        ("turn-2", "latest-model", Some(ReasoningEffort::Ultra)),
    ]);

    assert_eq!(
        feedback_turn_metadata_from_rollout(&rollout_path, /*turn_id*/ None).await,
        Some(FeedbackTurnMetadata {
            model: "latest-model".to_string(),
            effort: Some(ReasoningEffort::Ultra),
            prompt_hash: Some(normalized_prompt_hash("actual developer prompt")),
        })
    );
}

#[tokio::test]
async fn feedback_metadata_does_not_substitute_a_different_turn() {
    let (_tempdir, rollout_path) =
        feedback_rollout(&[("turn-1", "different-model", Some(ReasoningEffort::High))]);

    assert_eq!(
        feedback_turn_metadata_from_rollout(&rollout_path, Some("missing-turn")).await,
        None
    );
}

#[tokio::test]
async fn feedback_metadata_preserves_unspecified_effort_and_prompt_hash() {
    let (_tempdir, rollout_path) =
        feedback_rollout(&[("turn-1", "reported-model", /*effort*/ None)]);

    assert_eq!(
        feedback_turn_metadata_from_rollout(&rollout_path, Some("turn-1")).await,
        Some(FeedbackTurnMetadata {
            model: "reported-model".to_string(),
            effort: None,
            prompt_hash: Some(normalized_prompt_hash("actual developer prompt")),
        })
    );
}

#[tokio::test]
async fn feedback_hashes_the_actual_developer_prompt_from_session_metadata() {
    let (_tempdir, rollout_path) = feedback_rollout(&[("turn-1", "reported-model", None)]);

    assert_eq!(
        feedback_turn_metadata_from_rollout(&rollout_path, Some("turn-1"))
            .await
            .and_then(|metadata| metadata.prompt_hash),
        Some(normalized_prompt_hash("actual developer prompt")),
    );
}

#[test]
fn prompt_hash_normalizes_whitespace() {
    assert_eq!(
        normalized_prompt_hash("actual  developer\r\nprompt\t"),
        "9ae77301cc2a30e729c28661b7a0f9490c80a72e7d23277e7e74f0ac81779541"
    );
}

fn feedback_rollout(
    turns: &[(&str, &str, Option<ReasoningEffort>)],
) -> (tempfile::TempDir, PathBuf) {
    let tempdir = tempfile::tempdir().expect("create feedback rollout directory");
    let rollout_path = tempdir.path().join("feedback-rollout.jsonl");
    let mut lines = vec![RolloutLine {
        timestamp: "2026-07-24T00:00:00Z".to_string(),
        ordinal: None,
        item: RolloutItem::SessionMeta(SessionMetaLine {
            meta: codex_protocol::protocol::SessionMeta {
                cwd: tempdir.path().to_path_buf(),
                base_instructions: Some(codex_protocol::models::BaseInstructions {
                    text: "actual developer prompt".to_string(),
                    provenance: None,
                }),
                ..Default::default()
            },
            git: None,
        }),
    }];
    lines.extend(turns.iter().map(|(turn_id, model, effort)| {
        RolloutLine {
            timestamp: "2026-07-24T00:00:01Z".to_string(),
            ordinal: None,
            item: RolloutItem::TurnContext(TurnContextItem {
                turn_id: Some((*turn_id).to_string()),
                root_turn_id: None,
                cwd: AbsolutePathBuf::from_absolute_path(tempdir.path())
                    .expect("absolute feedback rollout directory"),
                workspace_roots: None,
                current_date: None,
                timezone: None,
                approval_policy: codex_protocol::protocol::AskForApproval::Never,
                approvals_reviewer: None,
                sandbox_policy: codex_protocol::protocol::SandboxPolicy::new_read_only_policy(),
                permission_profile: None,
                active_permission_profile: None,
                network: None,
                file_system_sandbox_policy: None,
                model: (*model).to_string(),
                comp_hash: None,
                personality: None,
                collaboration_mode: None,
                multi_agent_version: None,
                multi_agent_mode: None,
                realtime_active: None,
                cyber_access_program: None,
                effort: effort.clone(),
                summary: ReasoningSummary::Auto,
            }),
        }
    }));
    let contents = lines
        .iter()
        .map(serde_json::to_string)
        .collect::<Result<Vec<_>, _>>()
        .expect("serialize feedback rollout")
        .join("\n");
    std::fs::write(&rollout_path, format!("{contents}\n")).expect("write feedback rollout");

    (tempdir, rollout_path)
}

#[cfg(target_os = "windows")]
#[test]
fn windows_sandbox_log_attachment_uses_current_log() {
    let codex_home = tempfile::tempdir().expect("create tempdir");
    let sandbox_dir = codex_windows_sandbox::sandbox_dir(codex_home.path());
    std::fs::create_dir_all(&sandbox_dir).expect("create sandbox dir");
    let sandbox_log_path =
        codex_windows_sandbox::current_log_file_path_for_codex_home(codex_home.path());
    std::fs::write(&sandbox_log_path, "sandbox log").expect("write sandbox log");

    let attachment = windows_sandbox_log_attachment(codex_home.path())
        .map(|attachment| (attachment.path, attachment.attachment_filename_override));

    assert_eq!(
        attachment,
        Some((
            sandbox_log_path,
            Some(WINDOWS_SANDBOX_LOG_ATTACHMENT_FILENAME.to_string())
        ))
    );
}
