use super::*;
use crate::session::tests::make_session_and_context_with_dynamic_tools_and_rx;
use crate::turn_diff_tracker::TurnDiffTracker;
use codex_exec_server::LOCAL_FS;
use codex_protocol::error::CodexErr;
use codex_protocol::error::SandboxErr;
use codex_protocol::exec_output::ExecToolCallOutput;
use codex_protocol::items::TurnItem;
use codex_protocol::protocol::PatchApplyStatus;
use codex_utils_path_uri::PathUri;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::sync::Mutex;

async fn assert_failed_apply_patch_tracks_committed_delta(
    out: Result<ExecToolCallOutput, ToolError>,
    expected_status: PatchApplyStatus,
) {
    let (session, turn, rx_event) =
        make_session_and_context_with_dynamic_tools_and_rx(Vec::new()).await;
    let tracker = Arc::new(Mutex::new(TurnDiffTracker::new()));
    let dir = tempdir().expect("tempdir");
    let cwd = PathUri::from_host_native_path(dir.path()).expect("absolute cwd");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let delta = codex_apply_patch::apply_patch(
        "*** Begin Patch\n*** Add File: out/dest.txt\n+after\n*** End Patch",
        &cwd,
        &mut stdout,
        &mut stderr,
        LOCAL_FS.as_ref(),
        /*sandbox*/ None,
    )
    .await
    .expect("apply patch");

    ToolEmitter::ApplyPatch {
        changes: HashMap::new(),
        auto_approved: false,
        environment_id: None,
    }
    .finish(
        ToolEventCtx::new(session.as_ref(), turn.as_ref(), "call-id", Some(&tracker)),
        out,
        Some(&delta),
    )
    .await
    .expect_err("failed patch");

    let completed = rx_event.recv().await.expect("item completed event");
    assert!(matches!(
        completed.msg,
        EventMsg::ItemCompleted(event)
            if matches!(
                &event.item,
                TurnItem::FileChange(FileChangeItem {
                    status: Some(status),
                    ..
                }) if status == &expected_status
            )
    ));

    let unified_diff = loop {
        let event = tokio::time::timeout(Duration::from_secs(1), rx_event.recv())
            .await
            .expect("turn diff event")
            .expect("channel open");
        if let EventMsg::TurnDiff(TurnDiffEvent { unified_diff }) = event.msg {
            break unified_diff;
        }
    };
    assert!(unified_diff.contains("out/dest.txt"));
    assert!(unified_diff.contains("+after"));
}

#[tokio::test]
async fn denied_apply_patch_tracks_committed_delta() {
    let output = ExecToolCallOutput {
        exit_code: 1,
        ..Default::default()
    };
    assert_failed_apply_patch_tracks_committed_delta(
        Err(ToolError::Codex(CodexErr::Sandbox(SandboxErr::Denied {
            output: Box::new(output),
            network_policy_decision: None,
        }))),
        PatchApplyStatus::Failed,
    )
    .await;
}

#[tokio::test]
async fn rejected_apply_patch_tracks_committed_delta() {
    assert_failed_apply_patch_tracks_committed_delta(
        Err(ToolError::Rejected("rejected by user".to_string())),
        PatchApplyStatus::Declined,
    )
    .await;
}

#[tokio::test]
async fn net_zero_patch_emits_empty_turn_diff() {
    let (session, turn, rx_event) =
        make_session_and_context_with_dynamic_tools_and_rx(Vec::new()).await;
    let tracker = Arc::new(Mutex::new(TurnDiffTracker::new()));
    let dir = tempdir().expect("tempdir");
    let cwd = PathUri::from_host_native_path(dir.path()).expect("absolute cwd");

    for patch in [
        "*** Begin Patch\n*** Add File: a.txt\n+one\n*** End Patch",
        "*** Begin Patch\n*** Delete File: a.txt\n*** End Patch",
    ] {
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let delta = codex_apply_patch::apply_patch(
            patch,
            &cwd,
            &mut stdout,
            &mut stderr,
            LOCAL_FS.as_ref(),
            /*sandbox*/ None,
        )
        .await
        .expect("apply patch");

        emit_patch_end(
            ToolEventCtx::new(session.as_ref(), turn.as_ref(), "call-id", Some(&tracker)),
            HashMap::new(),
            String::new(),
            String::new(),
            PatchApplyStatus::Completed,
            TurnDiffTrackerUpdate::Track {
                environment_id: None,
                delta: &delta,
            },
        )
        .await;

        rx_event.recv().await.expect("item completed event");
        let unified_diff = loop {
            let event = rx_event.recv().await.expect("turn diff event");
            if let EventMsg::TurnDiff(TurnDiffEvent { unified_diff }) = event.msg {
                break unified_diff;
            }
        };
        if patch.contains("Delete File") {
            assert_eq!(unified_diff, "");
        } else {
            assert!(unified_diff.contains("+one"));
        }
    }
}

#[tokio::test]
async fn invalidation_emits_empty_turn_diff() {
    let (session, turn, rx_event) =
        make_session_and_context_with_dynamic_tools_and_rx(Vec::new()).await;
    let tracker = Arc::new(Mutex::new(TurnDiffTracker::new()));
    let dir = tempdir().expect("tempdir");
    let cwd = PathUri::from_host_native_path(dir.path()).expect("absolute cwd");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let delta = codex_apply_patch::apply_patch(
        "*** Begin Patch\n*** Add File: a.txt\n+one\n*** End Patch",
        &cwd,
        &mut stdout,
        &mut stderr,
        LOCAL_FS.as_ref(),
        /*sandbox*/ None,
    )
    .await
    .expect("apply patch");
    tracker.lock().await.track_delta("", &delta);

    emit_patch_end(
        ToolEventCtx::new(session.as_ref(), turn.as_ref(), "call-id", Some(&tracker)),
        HashMap::new(),
        String::new(),
        String::new(),
        PatchApplyStatus::Completed,
        TurnDiffTrackerUpdate::Invalidate,
    )
    .await;

    rx_event.recv().await.expect("item completed event");
    loop {
        let event = rx_event.recv().await.expect("turn diff event");
        if let EventMsg::TurnDiff(TurnDiffEvent { unified_diff }) = event.msg {
            assert_eq!(unified_diff, "");
            break;
        }
    }
}
