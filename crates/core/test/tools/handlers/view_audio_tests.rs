use super::*;
use crate::config::PermissionProfileSnapshot;
use crate::environment_selection::TurnEnvironmentState;
use crate::session::step_context::StepContext;
use crate::session::tests::make_session_and_context;
use crate::session::turn_context::TurnEnvironment;
use crate::tools::context::ToolCallSource;
use crate::tools::context::ToolInvocation;
use crate::turn_diff_tracker::TurnDiffTracker;
use codex_protocol::models::PermissionProfile;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use core_test_support::TempDirExt;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::Mutex;

fn replace_primary_environment_cwd(turn: &mut crate::TurnContext, cwd: AbsolutePathBuf) {
    let mut current = turn
        .environments
        .turn_environments()
        .next()
        .cloned()
        .expect("default local turn environment");
    current.config_mut().workspace_roots.clear();
    let mut selection = current.selection;
    selection.cwd = PathUri::from_abs_path(&cwd);
    selection.workspace_roots.clear();
    let mut env = TurnEnvironment::new(
        selection,
        current.config_origin,
        current.environment,
        current.shell,
    );
    env.config_mut().permission_profile =
        PermissionProfileSnapshot::legacy(PermissionProfile::Disabled);
    turn.environments.environments[0] = TurnEnvironmentState::Ready(env);
}

fn enable_audio_modality(turn: &mut crate::TurnContext) {
    let mut settings = (*turn.initial_settings).clone();
    let mut model_info = (*settings.model_info).clone();
    if !model_info.input_modalities.contains(&InputModality::Audio) {
        model_info.input_modalities.push(InputModality::Audio);
    }
    settings.model_info = Arc::new(model_info);
    turn.initial_settings = Arc::new(settings);
}

/// Builds a minimal valid 16-bit mono PCM WAV file (16 kHz, 0.1s).
fn tiny_wav() -> Vec<u8> {
    let sample_rate: u32 = 16_000;
    let num_samples: u32 = 1_600;
    let data_size: u32 = num_samples * 2;
    let mut wav = Vec::with_capacity(44 + data_size as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_size).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    wav.extend_from_slice(&(sample_rate * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_size.to_le_bytes());
    wav.resize(44 + data_size as usize, 0);
    wav
}

#[test]
fn log_preview_omits_audio_data() {
    let output = ViewAudioOutput {
        audio_url: "data:audio/wav;base64,AAA".to_string(),
    };

    assert_eq!(output.log_output(), "<audio data URL omitted: 25 bytes>");
}

#[tokio::test]
async fn view_audio_reads_valid_wav_and_emits_input_audio() {
    let (session, mut turn) = make_session_and_context().await;
    enable_audio_modality(&mut turn);
    let audio_dir = tempfile::tempdir().expect("create audio temp dir");
    let audio_cwd = audio_dir.abs();
    replace_primary_environment_cwd(&mut turn, audio_cwd.clone());
    std::fs::write(audio_cwd.join("clip.wav").as_path(), tiny_wav()).expect("write test wav");
    let turn = Arc::new(turn);

    let output = ViewAudioHandler::default()
        .handle(ToolInvocation {
            session: Arc::new(session),
            step_context: StepContext::for_test(Arc::clone(&turn)),
            turn,
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
            call_id: "call-view-audio".to_string(),
            tool_name: ToolName::plain(VIEW_AUDIO_TOOL_NAME),
            source: ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: json!({ "path": "clip.wav" }).to_string(),
            },
        })
        .await
        .expect("view_audio should succeed on valid wav");

    let ResponseInputItem::FunctionCallOutput {
        call_id,
        output: payload,
    } = output.to_response_item(
        "call-view-audio",
        &ToolPayload::Function {
            arguments: "{}".to_string(),
        },
    )
    else {
        panic!("expected FunctionCallOutput");
    };
    assert_eq!(call_id, "call-view-audio");
    assert_eq!(payload.success, Some(true));
    let FunctionCallOutputBody::ContentItems(items) = payload.body else {
        panic!("expected content items");
    };
    assert_eq!(items.len(), 1);
    let FunctionCallOutputContentItem::InputAudio { audio_url } = &items[0] else {
        panic!("expected InputAudio item");
    };
    assert!(audio_url.starts_with("data:audio/wav;base64,"));
}

#[tokio::test]
async fn view_audio_rejects_unsupported_model_and_invalid_audio_files() {
    let (session, mut turn) = make_session_and_context().await;
    let audio_dir = tempfile::tempdir().expect("create audio temp dir");
    let audio_cwd = audio_dir.abs();
    replace_primary_environment_cwd(&mut turn, audio_cwd.clone());
    std::fs::write(audio_cwd.join("fake.wav").as_path(), b"not audio bytes")
        .expect("write fake wav");
    std::fs::write(audio_cwd.join("notes.txt").as_path(), b"plain text").expect("write txt");

    // 1. Model without InputModality::Audio is rejected.
    let no_audio_turn = Arc::new(turn);
    let session = Arc::new(session);
    let err = ViewAudioHandler::default()
        .handle(ToolInvocation {
            session: Arc::clone(&session),
            step_context: StepContext::for_test(Arc::clone(&no_audio_turn)),
            turn: Arc::clone(&no_audio_turn),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
            call_id: "call-no-audio".to_string(),
            tool_name: ToolName::plain(VIEW_AUDIO_TOOL_NAME),
            source: ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: json!({ "path": "fake.wav" }).to_string(),
            },
        })
        .await
        .err()
        .expect("model without audio modality should be rejected");
    assert!(err.to_string().contains("do not support audio inputs"));

    // 2. Unsupported extension and corrupted audio bytes are rejected when audio is enabled.
    let (session2, mut audio_turn) = make_session_and_context().await;
    enable_audio_modality(&mut audio_turn);
    replace_primary_environment_cwd(&mut audio_turn, audio_cwd.clone());
    let audio_turn = Arc::new(audio_turn);
    let session2 = Arc::new(session2);

    let ext_err = ViewAudioHandler::default()
        .handle(ToolInvocation {
            session: Arc::clone(&session2),
            step_context: StepContext::for_test(Arc::clone(&audio_turn)),
            turn: Arc::clone(&audio_turn),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
            call_id: "call-bad-ext".to_string(),
            tool_name: ToolName::plain(VIEW_AUDIO_TOOL_NAME),
            source: ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: json!({ "path": "notes.txt" }).to_string(),
            },
        })
        .await
        .err()
        .expect("unsupported extension should fail");
    assert!(ext_err.to_string().contains("unsupported audio format"));

    let corrupt_err = ViewAudioHandler::default()
        .handle(ToolInvocation {
            session: Arc::clone(&session2),
            step_context: StepContext::for_test(Arc::clone(&audio_turn)),
            turn: Arc::clone(&audio_turn),
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
            call_id: "call-corrupt".to_string(),
            tool_name: ToolName::plain(VIEW_AUDIO_TOOL_NAME),
            source: ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: json!({ "path": "fake.wav" }).to_string(),
            },
        })
        .await
        .err()
        .expect("corrupted wav should fail");
    assert!(
        corrupt_err
            .to_string()
            .contains("invalid or corrupted audio")
    );
}
