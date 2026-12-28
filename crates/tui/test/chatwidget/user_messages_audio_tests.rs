use std::path::PathBuf;

use codex_app_server_protocol::UserInput;
use codex_protocol::user_input::TextElement;
use pretty_assertions::assert_eq;
use tokio::sync::mpsc::unbounded_channel;

use super::ChatWidget;
use super::PendingSteerCompareKey;
use super::UserMessage;
use super::UserMessageDisplay;
use super::merge_user_messages;
use crate::app_event_sender::AppEventSender;
use crate::bottom_pane::ChatComposer;
use crate::bottom_pane::LocalAudioAttachment;
use crate::history_cell::HistoryCell;
use crate::history_cell::new_user_prompt_with_turn_id;

#[test]
fn user_message_display_and_steer_key_include_audio_inputs() {
    let local_path = PathBuf::from("/tmp/voice-note.wav");
    let remote_url = "data:audio/mp3;base64,SUQz".to_string();
    let items = vec![
        UserInput::LocalAudio {
            path: local_path.clone(),
        },
        UserInput::Audio {
            url: remote_url.clone(),
        },
        UserInput::Text {
            text: "Transcribe both clips".to_string(),
            text_elements: Vec::new(),
        },
    ];

    assert_eq!(
        ChatWidget::pending_steer_compare_key_from_items(&items),
        PendingSteerCompareKey {
            message: "Transcribe both clips".to_string(),
            image_count: 0,
            audio_count: 2,
        }
    );

    assert_eq!(
        ChatWidget::user_message_display_from_inputs(&items),
        UserMessageDisplay {
            message: "Transcribe both clips".to_string(),
            remote_image_urls: Vec::new(),
            local_images: Vec::new(),
            local_audio: vec![local_path],
            remote_audio_urls: vec![remote_url],
            text_elements: Vec::new(),
        }
    );
}

#[test]
fn merge_user_messages_renumbers_audio_placeholders() {
    let first = UserMessage {
        text: "Clip [Audio #1]".to_string(),
        local_images: Vec::new(),
        local_audio: vec![LocalAudioAttachment {
            placeholder: "[Audio #1]".to_string(),
            path: PathBuf::from("/tmp/first.wav"),
        }],
        remote_image_urls: Vec::new(),
        text_elements: vec![TextElement::new(
            (5..15).into(),
            Some("[Audio #1]".to_string()),
        )],
        mention_bindings: Vec::new(),
    };
    let second = UserMessage {
        text: "And [Audio #1]".to_string(),
        local_images: Vec::new(),
        local_audio: vec![LocalAudioAttachment {
            placeholder: "[Audio #1]".to_string(),
            path: PathBuf::from("/tmp/second.mp3"),
        }],
        remote_image_urls: Vec::new(),
        text_elements: vec![TextElement::new(
            (4..14).into(),
            Some("[Audio #1]".to_string()),
        )],
        mention_bindings: Vec::new(),
    };

    let merged = merge_user_messages(vec![first, second]);
    assert_eq!(merged.text, "Clip [Audio #1]\nAnd [Audio #2]");
    assert_eq!(
        merged.local_audio,
        vec![
            LocalAudioAttachment {
                placeholder: "[Audio #1]".to_string(),
                path: PathBuf::from("/tmp/first.wav"),
            },
            LocalAudioAttachment {
                placeholder: "[Audio #2]".to_string(),
                path: PathBuf::from("/tmp/second.mp3"),
            },
        ]
    );
}

#[test]
fn user_history_cell_renders_unreferenced_audio_badges_without_duplicating_inline_labels() {
    let cell_with_cli_audio = new_user_prompt_with_turn_id(
        "Summarize this recording".to_string(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![PathBuf::from("/tmp/meeting.wav")],
        Vec::new(),
        /*turn_id*/ None,
    );
    let cli_rendered = cell_with_cli_audio
        .display_lines(/*width*/ 60)
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!("user_history_cell_cli_audio", cli_rendered);

    let cell_with_inline_audio = new_user_prompt_with_turn_id(
        "[Audio #1] Summarize this recording".to_string(),
        vec![TextElement::new(
            (0..10).into(),
            Some("[Audio #1]".to_string()),
        )],
        Vec::new(),
        Vec::new(),
        vec![PathBuf::from("/tmp/meeting.wav")],
        Vec::new(),
        /*turn_id*/ None,
    );
    let inline_rendered = cell_with_inline_audio
        .display_lines(/*width*/ 60)
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(inline_rendered.matches("[Audio #1]").count(), 1);
}

#[test]
fn composer_paste_attaches_audio_path_only_when_enabled() {
    let dir = tempfile::tempdir().expect("tempdir");
    let audio_path = dir.path().join("sample.wav");
    std::fs::write(&audio_path, b"RIFF").expect("write audio stub");
    let pasted = audio_path.to_string_lossy().to_string();

    let (tx, _rx) = unbounded_channel();
    let mut composer = ChatComposer::new(
        /*has_input_focus*/ true,
        AppEventSender::new(tx),
        /*enhanced_keys_supported*/ false,
        "Ask anything".to_string(),
        /*disable_paste_burst*/ true,
    );
    composer.set_audio_paste_enabled(/*enabled*/ true);
    assert!(composer.handle_paste(pasted.clone()));
    assert_eq!(composer.current_text(), "[Audio #1] ");
    assert_eq!(
        composer.local_audio(),
        vec![LocalAudioAttachment {
            placeholder: "[Audio #1]".to_string(),
            path: audio_path,
        }]
    );

    let (tx2, _rx2) = unbounded_channel();
    let mut disabled_composer = ChatComposer::new(
        /*has_input_focus*/ true,
        AppEventSender::new(tx2),
        /*enhanced_keys_supported*/ false,
        "Ask anything".to_string(),
        /*disable_paste_burst*/ true,
    );
    disabled_composer.set_audio_paste_enabled(/*enabled*/ false);
    assert!(disabled_composer.handle_paste(pasted.clone()));
    assert_eq!(disabled_composer.current_text(), pasted);
    assert_eq!(disabled_composer.local_audio(), Vec::new());
}
