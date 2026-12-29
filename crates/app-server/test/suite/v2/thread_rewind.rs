//! End-to-end tests for unified `thread/rewind` and `thread/rewind/preview` RPCs.

use std::time::Duration;

use anyhow::Result;
use app_test_support::MockResponsesConfig;
use app_test_support::TestAppServer;
use app_test_support::create_apply_patch_sse_response;
use app_test_support::create_final_assistant_message_sse_response;
use app_test_support::create_request_user_input_sse_response;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::CompactionMode;
use codex_app_server_protocol::RequestId;
use codex_app_server_protocol::ThreadCompactStartParams;
use codex_app_server_protocol::ThreadCompactStartResponse;
use codex_app_server_protocol::ThreadHistoryMode;
use codex_app_server_protocol::ThreadResumeParams;
use codex_app_server_protocol::ThreadResumeResponse;
use codex_app_server_protocol::ThreadRewindFileChangeKind;
use codex_app_server_protocol::ThreadRewindMode;
use codex_app_server_protocol::ThreadRewindParams;
use codex_app_server_protocol::ThreadRewindPreviewParams;
use codex_app_server_protocol::ThreadRewindPreviewResponse;
use codex_app_server_protocol::ThreadRewindResponse;
use codex_app_server_protocol::ThreadRewoundNotification;
use codex_app_server_protocol::ThreadStartParams;
use codex_app_server_protocol::ThreadStartResponse;
use codex_app_server_protocol::TurnCompletedNotification;
use codex_app_server_protocol::TurnStartParams;
use codex_app_server_protocol::TurnStartResponse;
use codex_app_server_protocol::TurnStatus;
use codex_app_server_protocol::UserInput;
use core_test_support::responses;
use pretty_assertions::assert_eq;
use serde_json::Value;
use tempfile::TempDir;
use tokio::time::timeout;

const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(15);

fn prompt_input(text: &str) -> Vec<UserInput> {
    vec![UserInput::Text {
        text: text.to_string(),
        text_elements: Vec::new(),
    }]
}

async fn send_prompt(mcp: &mut TestAppServer, thread_id: &str, text: &str) -> Result<String> {
    let completed = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.start_turn_and_wait_for_completion(TurnStartParams {
            thread_id: thread_id.to_string(),
            input: prompt_input(text),
            ..Default::default()
        }),
    )
    .await??;
    assert_eq!(completed.turn.status, TurnStatus::Completed);
    Ok(completed.turn.id)
}

async fn rewind(
    mcp: &mut TestAppServer,
    thread_id: &str,
    before_turn_id: &str,
    mode: ThreadRewindMode,
    feedback: Option<String>,
) -> Result<ThreadRewindResponse> {
    let response: ThreadRewindResponse = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.request(|request_id| ClientRequest::ThreadRewind {
            request_id,
            params: ThreadRewindParams {
                thread_id: thread_id.to_string(),
                before_turn_id: before_turn_id.to_string(),
                mode,
                feedback,
            },
        }),
    )
    .await??;
    if response.conversation_rewound {
        let notification: ThreadRewoundNotification = timeout(
            DEFAULT_READ_TIMEOUT,
            mcp.read_notification("thread/rewound"),
        )
        .await??;
        assert_eq!(notification.thread_id, thread_id);
        assert_eq!(notification.before_turn_id, before_turn_id);
        assert_eq!(notification.mode, mode);
    }
    Ok(response)
}

async fn restart_and_resume(
    mcp: &mut TestAppServer,
    home: &TempDir,
    thread_id: &str,
) -> Result<codex_app_server_protocol::Thread> {
    *mcp = TestAppServer::builder()
        .with_codex_home(home.path())
        .build()
        .await?;
    mcp.initialize().await?;
    let response: ThreadResumeResponse = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.request(|request_id| ClientRequest::ThreadResume {
            request_id,
            params: ThreadResumeParams {
                thread_id: thread_id.to_string(),
                ..Default::default()
            },
        }),
    )
    .await??;
    Ok(response.thread)
}

fn conversation_texts(input: &[Value]) -> Vec<String> {
    input
        .iter()
        .filter(|item| item["type"] == "message")
        .filter(|item| matches!(item["role"].as_str(), Some("user" | "assistant")))
        .filter_map(|item| {
            let texts = item["content"]
                .as_array()?
                .iter()
                .filter_map(|part| part["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n");
            if texts.contains("<environment_context>")
                || texts.contains("<permissions instructions>")
                || texts.contains("# AGENTS.md")
            {
                return None;
            }
            Some(format!("{}:{texts}", item["role"].as_str().unwrap_or("")))
        })
        .collect()
}

#[tokio::test]
async fn rewind_across_compactions_matches_cold_resume_context_without_restarting_session()
-> Result<()> {
    let home = TempDir::new()?;
    let server = responses::start_mock_server().await;
    MockResponsesConfig::new(&server.uri())
        .with_root_config("model_auto_compact_token_limit = 1000000")
        .write(home.path())?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(home.path())
        .build()
        .await?;
    mcp.initialize().await?;

    let ThreadStartResponse { thread, .. } = mcp
        .start_thread(ThreadStartParams {
            history_mode: Some(ThreadHistoryMode::Paginated),
            config: Some(std::collections::HashMap::from([(
                "features.default_mode_request_user_input".to_string(),
                serde_json::json!(true),
            )])),
            ..Default::default()
        })
        .await?;

    // Turn 1 -> Compact 1 -> Turn 2 -> Compact 2 -> Turn 3 (interrupted mid-tool)
    responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response("RW_REPLY_1")?,
    )
    .await;
    let turn_1 = send_prompt(&mut mcp, &thread.id, "RW_FIRST").await?;

    server.reset().await;
    responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response("RW_SUMMARY_1")?,
    )
    .await;
    let compact_1 = mcp
        .send_thread_compact_start_request(ThreadCompactStartParams {
            thread_id: thread.id.clone(),
            mode: Some(CompactionMode::Local),
        })
        .await?;
    let _: ThreadCompactStartResponse = mcp.read_response(compact_1).await?;
    let completed: TurnCompletedNotification = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_notification("turn/completed"),
    )
    .await??;
    assert_eq!(completed.turn.status, TurnStatus::Completed);

    server.reset().await;
    responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response("RW_REPLY_2")?,
    )
    .await;
    let turn_2 = send_prompt(&mut mcp, &thread.id, "RW_SECOND").await?;

    server.reset().await;
    responses::mount_sse_once(
        &server,
        create_request_user_input_sse_response("RW_PENDING_CALL")?,
    )
    .await;
    let TurnStartResponse { turn: pending } = mcp
        .request(|request_id| ClientRequest::TurnStart {
            request_id,
            params: TurnStartParams {
                thread_id: thread.id.clone(),
                input: prompt_input("RW_ACTIVE_PROMPT"),
                ..Default::default()
            },
        })
        .await?;
    timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_request_message(),
    )
    .await??;

    // Rewind directly while `pending` is still active (must cancel cleanly without error!).
    // Post-compaction turns remain rewindable both warm and after cold resume.
    for (target, expected_markers, forbidden_markers) in [
        (
            pending.id.clone(),
            vec!["RW_SUMMARY_1", "RW_SECOND", "RW_REPLY_2"],
            vec!["RW_ACTIVE_PROMPT", "RW_PENDING_CALL"],
        ),
        (
            turn_2.clone(),
            vec!["RW_SUMMARY_1"],
            vec!["RW_SECOND", "RW_REPLY_2", "RW_ACTIVE_PROMPT"],
        ),
    ] {
        rewind(
            &mut mcp,
            &thread.id,
            &target,
            ThreadRewindMode::Conversation,
            /*feedback*/ None,
        )
        .await?;

        server.reset().await;
        let warm_mock = responses::mount_sse_once(
            &server,
            create_final_assistant_message_sse_response("RW_PROBE_REPLY")?,
        )
        .await;
        let probe = send_prompt(&mut mcp, &thread.id, "RW_PROBE").await?;
        let warm_input = warm_mock.single_request().input();
        let warm_json = serde_json::to_string(&warm_input)?;
        for marker in &expected_markers {
            assert!(warm_json.contains(marker), "warm context missing {marker}");
        }
        for marker in &forbidden_markers {
            assert!(!warm_json.contains(marker), "warm context leaked {marker}");
        }

        // Rewind the probe, cold restart & resume, and verify cold context matches warm!
        rewind(
            &mut mcp,
            &thread.id,
            &probe,
            ThreadRewindMode::Conversation,
            /*feedback*/ None,
        )
        .await?;
        restart_and_resume(&mut mcp, &home, &thread.id).await?;

        server.reset().await;
        let cold_mock = responses::mount_sse_once(
            &server,
            create_final_assistant_message_sse_response("RW_PROBE_REPLY")?,
        )
        .await;
        let probe_cold = send_prompt(&mut mcp, &thread.id, "RW_PROBE").await?;
        let cold_input = cold_mock.single_request().input();
        assert_eq!(
            conversation_texts(&cold_input),
            conversation_texts(&warm_input)
        );
        rewind(
            &mut mcp,
            &thread.id,
            &probe_cold,
            ThreadRewindMode::Conversation,
            /*feedback*/ None,
        )
        .await?;
    }

    // Rewinding to a turn BEFORE the latest compaction boundary must also succeed (both live
    // and after cold resume), restoring pre-compaction context cleanly.
    rewind(
        &mut mcp,
        &thread.id,
        &turn_1,
        ThreadRewindMode::Conversation,
        /*feedback*/ None,
    )
    .await?;

    server.reset().await;
    let warm_pre_compact_mock = responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response("RW_PRE_COMPACT_REPLY")?,
    )
    .await;
    let probe_pre_compact = send_prompt(&mut mcp, &thread.id, "RW_PRE_COMPACT_PROBE").await?;
    let warm_pre_compact_input = warm_pre_compact_mock.single_request().input();
    let warm_pre_compact_json = serde_json::to_string(&warm_pre_compact_input)?;
    assert!(!warm_pre_compact_json.contains("RW_SUMMARY_1"));
    assert!(!warm_pre_compact_json.contains("RW_FIRST"));

    rewind(
        &mut mcp,
        &thread.id,
        &probe_pre_compact,
        ThreadRewindMode::Conversation,
        /*feedback*/ None,
    )
    .await?;
    restart_and_resume(&mut mcp, &home, &thread.id).await?;

    server.reset().await;
    let cold_pre_compact_mock = responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response("RW_PRE_COMPACT_REPLY")?,
    )
    .await;
    let _probe_cold = send_prompt(&mut mcp, &thread.id, "RW_PRE_COMPACT_PROBE").await?;
    let cold_pre_compact_input = cold_pre_compact_mock.single_request().input();
    assert_eq!(
        conversation_texts(&cold_pre_compact_input),
        conversation_texts(&warm_pre_compact_input)
    );

    Ok(())
}

#[tokio::test]
async fn rewind_code_only_and_code_and_conversation_preserve_immutable_snapshots() -> Result<()> {
    let home = TempDir::new()?;
    let server = responses::start_mock_server().await;
    MockResponsesConfig::new(&server.uri())
        .with_sandbox_mode("danger-full-access")
        .with_approval_policy("never")
        .write(home.path())?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(home.path())
        .build()
        .await?;
    mcp.initialize().await?;

    let ThreadStartResponse { thread, .. } = mcp
        .start_thread(ThreadStartParams {
            history_mode: Some(ThreadHistoryMode::Paginated),
            ..Default::default()
        })
        .await?;

    let workspace_dir = std::path::PathBuf::from(
        thread
            .environments
            .as_deref()
            .and_then(|envs| envs.first())
            .expect("auto env")
            .cwd
            .as_str(),
    );
    let tracked_file = workspace_dir.join("notes.txt");
    let created_file = workspace_dir.join("added.txt");
    std::fs::write(&tracked_file, "v0\n")?;

    // Turn 1: update notes.txt to v1
    let patch_1 = "*** Begin Patch\n*** Update File: notes.txt\n@@\n-v0\n+v1\n*** End Patch\n";
    responses::mount_sse_sequence(
        &server,
        vec![
            create_apply_patch_sse_response(patch_1, "patch-1")?,
            create_final_assistant_message_sse_response("done 1")?,
        ],
    )
    .await;
    let turn_1 = send_prompt(&mut mcp, &thread.id, "edit notes").await?;
    assert_eq!(std::fs::read_to_string(&tracked_file)?, "v1\n");

    // Turn 2: add added.txt and update notes.txt to v2
    server.reset().await;
    let patch_2 = "*** Begin Patch\n*** Add File: added.txt\n+hello\n*** Update File: notes.txt\n@@\n-v1\n+v2\n*** End Patch\n";
    responses::mount_sse_sequence(
        &server,
        vec![
            create_apply_patch_sse_response(patch_2, "patch-2")?,
            create_final_assistant_message_sse_response("done 2")?,
        ],
    )
    .await;
    let turn_2 = send_prompt(&mut mcp, &thread.id, "add file").await?;
    assert_eq!(std::fs::read_to_string(&tracked_file)?, "v2\n");
    assert_eq!(std::fs::read_to_string(&created_file)?, "hello\n");

    // Preview before turn_2
    let preview: ThreadRewindPreviewResponse = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.request(|request_id| ClientRequest::ThreadRewindPreview {
            request_id,
            params: ThreadRewindPreviewParams {
                thread_id: thread.id.clone(),
                before_turn_id: Some(turn_2.clone()),
                checkpoint_ids: Some(vec![turn_1.clone(), turn_2.clone()]),
            },
        }),
    )
    .await??;
    assert!(preview.can_restore_code);
    let diff = preview.diff_stats.expect("diff stats");
    assert_eq!(diff.files.len(), 2);
    assert!(
        diff.files
            .iter()
            .any(|f| f.change_kind == ThreadRewindFileChangeKind::Delete)
    );
    assert_eq!(preview.checkpoints.len(), 2);

    // Code-only rewind to turn_2: must NOT destroy snapshots so rewinding to turn_1 still works!
    let code_only = rewind(
        &mut mcp,
        &thread.id,
        &turn_2,
        ThreadRewindMode::Code,
        /*feedback*/ None,
    )
    .await?;
    assert!(!code_only.conversation_rewound);
    assert_eq!(code_only.failed_files, Vec::new());
    assert!(!created_file.exists());
    assert_eq!(std::fs::read_to_string(&tracked_file)?, "v1\n");

    // Now rewind code AND conversation all the way to turn_1
    let both = rewind(
        &mut mcp,
        &thread.id,
        &turn_1,
        ThreadRewindMode::CodeAndConversation,
        /*feedback*/ None,
    )
    .await?;
    assert!(both.conversation_rewound);
    assert_eq!(both.failed_files, Vec::new());
    assert_eq!(std::fs::read_to_string(&tracked_file)?, "v0\n");

    Ok(())
}

#[tokio::test]
async fn summarize_from_here_preserves_prefix_and_summarizes_tail() -> Result<()> {
    let home = TempDir::new()?;
    let server = responses::start_mock_server().await;
    MockResponsesConfig::new(&server.uri()).write(home.path())?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(home.path())
        .build()
        .await?;
    mcp.initialize().await?;

    let ThreadStartResponse { thread, .. } = mcp
        .start_thread(ThreadStartParams {
            history_mode: Some(ThreadHistoryMode::Paginated),
            config: Some(std::collections::HashMap::from([(
                "features.default_mode_request_user_input".to_string(),
                serde_json::json!(true),
            )])),
            ..Default::default()
        })
        .await?;

    responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response("PREFIX_REPLY")?,
    )
    .await;
    let _turn_1 = send_prompt(&mut mcp, &thread.id, "PREFIX_KEEP_ME").await?;

    server.reset().await;
    responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response("TAIL_REPLY")?,
    )
    .await;
    let turn_2 = send_prompt(&mut mcp, &thread.id, "TAIL_TO_SUMMARIZE").await?;

    server.reset().await;
    let compact_mock = responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response(
            "<analysis>INTERNAL_SCRATCHPAD</analysis>\n<summary>PARTIAL_TAIL_SUMMARY</summary>",
        )?,
    )
    .await;
    let resp = rewind(
        &mut mcp,
        &thread.id,
        &turn_2,
        ThreadRewindMode::SummarizeFromHere,
        Some("focus on API decisions".to_string()),
    )
    .await?;
    assert!(resp.conversation_rewound);
    assert_eq!(
        resp.summary.as_deref(),
        Some("Summary:\nPARTIAL_TAIL_SUMMARY")
    );
    let compact_req_json = serde_json::to_string(&compact_mock.single_request().input())?;
    assert!(compact_req_json.contains("CRITICAL: Respond with TEXT ONLY"));
    assert!(compact_req_json.contains("Boundary anchor"));
    assert!(compact_req_json.contains("User context: focus on API decisions"));

    // Next turn must see PREFIX_KEEP_ME verbatim + PARTIAL_TAIL_SUMMARY (without <analysis> or raw TAIL_TO_SUMMARIZE)!
    server.reset().await;
    let next_mock = responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response("AFTER_SUMMARY")?,
    )
    .await;
    send_prompt(&mut mcp, &thread.id, "FOLLOW_UP").await?;
    let next_json = serde_json::to_string(&next_mock.single_request().input())?;
    assert!(next_json.contains("PREFIX_KEEP_ME"));
    assert!(next_json.contains("PREFIX_REPLY"));
    assert!(next_json.contains("PARTIAL_TAIL_SUMMARY"));
    assert!(next_json.contains("Earlier messages above are preserved verbatim."));
    assert!(!next_json.contains("INTERNAL_SCRATCHPAD"));
    assert!(!next_json.contains("TAIL_TO_SUMMARIZE"));

    // Cold restart & resume must preserve the exact same prefix + partial summary!
    restart_and_resume(&mut mcp, &home, &thread.id).await?;
    server.reset().await;
    let resumed_mock = responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response("AFTER_RESUME")?,
    )
    .await;
    send_prompt(&mut mcp, &thread.id, "FOLLOW_UP_2").await?;
    let resumed_json = serde_json::to_string(&resumed_mock.single_request().input())?;
    assert!(resumed_json.contains("PREFIX_KEEP_ME"));
    assert!(resumed_json.contains("PARTIAL_TAIL_SUMMARY"));
    assert!(!resumed_json.contains("TAIL_TO_SUMMARIZE"));

    Ok(())
}

#[tokio::test]
async fn rewind_steered_prompt_restores_context_before_steered_input() -> Result<()> {
    let home = TempDir::new()?;
    let server = responses::start_mock_server().await;
    MockResponsesConfig::new(&server.uri())
        .with_sandbox_mode("danger-full-access")
        .with_approval_policy("never")
        .write(home.path())?;
    let mut mcp = TestAppServer::builder()
        .with_codex_home(home.path())
        .build()
        .await?;
    mcp.initialize().await?;

    let ThreadStartResponse { thread, .. } = mcp
        .request(|request_id| ClientRequest::ThreadStart {
            request_id,
            params: ThreadStartParams {
                model: Some("gpt-5.4".to_string()),
                history_mode: Some(ThreadHistoryMode::Paginated),
                ..Default::default()
            },
        })
        .await?;

    // Turn 1 starts with a tool call that pauses for user input, allowing us to steer a second
    // prompt into the same turn before answering the tool call.
    responses::mount_sse_sequence(
        &server,
        vec![
            create_request_user_input_sse_response("STEER_CALL_1")?,
            create_final_assistant_message_sse_response("STEER_FINAL_REPLY")?,
        ],
    )
    .await;

    let TurnStartResponse { turn: active_turn } = mcp
        .request(|request_id| ClientRequest::TurnStart {
            request_id,
            params: TurnStartParams {
                thread_id: thread.id.clone(),
                input: prompt_input("INITIAL_TURN_PROMPT"),
                ..Default::default()
            },
        })
        .await?;

    let tool_req = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_request_message(),
    )
    .await??;

    // Steer a mid-turn prompt into the active turn.
    let steer_req_id = mcp
        .send_turn_steer_request(codex_app_server_protocol::TurnSteerParams {
            thread_id: thread.id.clone(),
            client_user_message_id: None,
            expected_turn_id: active_turn.id.clone(),
            input: prompt_input("MID_TURN_STEERED_PROMPT"),
            responsesapi_client_metadata: None,
            additional_context: None,
        })
        .await?;
    timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_stream_until_response_message(RequestId::Integer(steer_req_id)),
    )
    .await??;

    // Answer the pending user-input tool call so the turn drains the steered prompt and completes.
    let request_id = match tool_req {
        codex_app_server_protocol::ServerRequest::ToolRequestUserInput { request_id, .. } => {
            request_id
        }
        other => anyhow::bail!("expected ToolRequestUserInput, got {other:?}"),
    };
    mcp.send_response(request_id, serde_json::json!({ "answers": {} }))
        .await?;

    let completed: TurnCompletedNotification = timeout(
        DEFAULT_READ_TIMEOUT,
        mcp.read_notification("turn/completed"),
    )
    .await??;
    assert_eq!(completed.turn.status, TurnStatus::Completed);

    // Read the thread via resume to find the steered UserMessage item's ID.
    let resumed = restart_and_resume(&mut mcp, &home, &thread.id).await?;
    let steered_item_id = resumed
        .turns
        .iter()
        .flat_map(|t| t.items.iter())
        .find_map(|item| match item {
            codex_app_server_protocol::ThreadItem::UserMessage { id, content, .. }
                if content.iter().any(|c| {
                    matches!(
                        c,
                        UserInput::Text { text, .. } if text == "MID_TURN_STEERED_PROMPT"
                    )
                }) =>
            {
                Some(id.clone())
            }
            _ => None,
        })
        .expect("steered prompt should appear in resumed turn items");

    // Rewind directly to the steered prompt's checkpoint ID.
    rewind(
        &mut mcp,
        &thread.id,
        &steered_item_id,
        ThreadRewindMode::Conversation,
        /*feedback*/ None,
    )
    .await?;

    // Verify warm context keeps INITIAL_TURN_PROMPT but removes MID_TURN_STEERED_PROMPT.
    server.reset().await;
    let warm_mock = responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response("AFTER_STEER_REWIND")?,
    )
    .await;
    let probe = send_prompt(&mut mcp, &thread.id, "AFTER_STEER_PROBE").await?;
    let warm_input = warm_mock.single_request().input();
    let warm_json = serde_json::to_string(&warm_input)?;
    assert!(warm_json.contains("INITIAL_TURN_PROMPT"));
    assert!(!warm_json.contains("MID_TURN_STEERED_PROMPT"));
    assert!(!warm_json.contains("STEER_FINAL_REPLY"));

    // Cold resume must match warm context and thread/resume must omit the rewound steered item.
    rewind(
        &mut mcp,
        &thread.id,
        &probe,
        ThreadRewindMode::Conversation,
        /*feedback*/ None,
    )
    .await?;
    let cold_resumed = restart_and_resume(&mut mcp, &home, &thread.id).await?;
    let cold_user_texts: Vec<String> = cold_resumed
        .turns
        .iter()
        .flat_map(|t| t.items.iter())
        .filter_map(|item| match item {
            codex_app_server_protocol::ThreadItem::UserMessage { content, .. } => {
                content.iter().find_map(|c| match c {
                    UserInput::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
            }
            _ => None,
        })
        .collect();
    assert_eq!(cold_user_texts, vec!["INITIAL_TURN_PROMPT".to_string()]);

    server.reset().await;
    let cold_mock = responses::mount_sse_once(
        &server,
        create_final_assistant_message_sse_response("AFTER_STEER_REWIND")?,
    )
    .await;
    send_prompt(&mut mcp, &thread.id, "AFTER_STEER_PROBE").await?;
    assert_eq!(
        conversation_texts(&cold_mock.single_request().input()),
        conversation_texts(&warm_input)
    );

    Ok(())
}
