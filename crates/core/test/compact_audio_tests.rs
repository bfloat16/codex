use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use codex_history::ResponseItemEnvelope;
use codex_protocol::models::ContentItem;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::FunctionCallOutputPayload;
use codex_protocol::models::ResponseItem;
use codex_protocol::models::local_audio_open_tag_text_with_path;
use pretty_assertions::assert_eq;
use std::path::Path;

use super::AUDIO_OMITTED_PLACEHOLDER;
use super::trim_excess_audio_envelopes;

fn wav_data_url_with_duration_secs(duration_secs: u32) -> String {
    let sample_rate = 8_000u32;
    let num_channels = 1u16;
    let bits_per_sample = 16u16;
    let num_samples = sample_rate * duration_secs;
    let data_bytes = num_samples * u32::from(num_channels) * u32::from(bits_per_sample / 8);
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&num_channels.to_le_bytes());
    wav.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * u32::from(num_channels) * u32::from(bits_per_sample / 8);
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    let block_align = num_channels * (bits_per_sample / 8);
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&bits_per_sample.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    wav.resize(44 + data_bytes as usize, 0);
    format!("data:audio/wav;base64,{}", BASE64_STANDARD.encode(&wav))
}

fn user_audio_envelope(label_number: usize, audio_url: String) -> ResponseItemEnvelope {
    let content = vec![
        ContentItem::InputText {
            text: local_audio_open_tag_text_with_path(label_number, Path::new("clip.wav")),
        },
        ContentItem::InputAudio { audio_url },
        ContentItem::InputText {
            text: "</audio>".to_string(),
        },
        ContentItem::InputText {
            text: format!("Question about [Audio #{label_number}]"),
        },
    ];
    ResponseItemEnvelope::new(ResponseItem::Message {
        id: None,
        role: "user".to_string(),
        content,
        phase: None,
        internal_chat_message_metadata_passthrough: None,
    })
}

fn tool_audio_envelope(call_id: &str, audio_url: String) -> ResponseItemEnvelope {
    ResponseItemEnvelope::new(ResponseItem::FunctionCallOutput {
        id: None,
        call_id: Some(call_id.to_string()),
        name: None,
        namespace: None,
        output: FunctionCallOutputPayload {
            body: FunctionCallOutputBody::ContentItems(vec![
                FunctionCallOutputContentItem::InputAudio { audio_url },
            ]),
            success: Some(true),
        },
        internal_chat_message_metadata_passthrough: None,
    })
}

#[test]
fn leaves_history_untouched_when_under_budget() {
    // 1 second at 24 kHz 16-bit PCM = 48_000 bytes.
    let clip = wav_data_url_with_duration_secs(1);
    let mut envelopes = vec![user_audio_envelope(/*label_number*/ 1, clip)];
    let original = envelopes.clone();

    assert!(!trim_excess_audio_envelopes(&mut envelopes, 100_000));
    assert_eq!(envelopes, original);
}

#[test]
fn evicts_oldest_audio_first_and_preserves_current_turn_audio() {
    // Each 2-second clip hydrates to 96_000 bytes at 24 kHz 16-bit PCM.
    let clip1 = wav_data_url_with_duration_secs(2);
    let clip2 = wav_data_url_with_duration_secs(2);
    let clip3 = wav_data_url_with_duration_secs(2);

    let mut envelopes = vec![
        user_audio_envelope(/*label_number*/ 1, clip1),
        tool_audio_envelope("call-1", clip2.clone()),
        user_audio_envelope(/*label_number*/ 2, clip3.clone()),
    ];

    // Budget fits 2 clips (192_000 bytes): current turn (clip3) + newest older (clip2) survive,
    // oldest (clip1) is evicted and its <local_audio> wrapper tags are stripped.
    assert!(trim_excess_audio_envelopes(&mut envelopes, 200_000));

    assert_eq!(
        envelopes[0].item,
        ResponseItem::Message {
            id: None,
            role: "user".to_string(),
            content: vec![
                ContentItem::InputText {
                    text: AUDIO_OMITTED_PLACEHOLDER.to_string(),
                },
                ContentItem::InputText {
                    text: "Question about [Audio #1]".to_string(),
                },
            ],
            phase: None,
            internal_chat_message_metadata_passthrough: None,
        }
    );
    assert_eq!(envelopes[1].item, tool_audio_envelope("call-1", clip2).item);
    assert_eq!(
        envelopes[2].item,
        user_audio_envelope(/*label_number*/ 2, clip3).item
    );
}

#[test]
fn evicts_older_tool_audio_and_keeps_oversized_current_turn_audio() {
    let old_tool_clip = wav_data_url_with_duration_secs(2);
    let current_clip = wav_data_url_with_duration_secs(3);

    let mut envelopes = vec![
        user_audio_envelope(/*label_number*/ 1, wav_data_url_with_duration_secs(2)),
        tool_audio_envelope("call-old", old_tool_clip),
        user_audio_envelope(/*label_number*/ 2, current_clip.clone()),
    ];

    // Budget is smaller than the current-turn clip (144_000 bytes); current-turn audio is still
    // preserved while all older audio (both user and tool) is replaced with the placeholder.
    assert!(trim_excess_audio_envelopes(&mut envelopes, 50_000));

    assert_eq!(
        envelopes[1].item,
        ResponseItem::FunctionCallOutput {
            id: None,
            call_id: Some("call-old".to_string()),
            name: None,
            namespace: None,
            output: FunctionCallOutputPayload {
                body: FunctionCallOutputBody::ContentItems(vec![
                    FunctionCallOutputContentItem::InputText {
                        text: AUDIO_OMITTED_PLACEHOLDER.to_string(),
                    },
                ]),
                success: Some(true),
            },
            internal_chat_message_metadata_passthrough: None,
        }
    );
    assert_eq!(
        envelopes[2].item,
        user_audio_envelope(/*label_number*/ 2, current_clip).item
    );
}
