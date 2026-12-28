use codex_tools::JsonSchema;
use codex_tools::ResponsesApiTool;
use codex_tools::ToolSpec;
use serde_json::Value;
use serde_json::json;
use std::collections::BTreeMap;

pub const VIEW_AUDIO_TOOL_NAME: &str = "view_audio";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewAudioToolOptions {
    pub include_environment_id: bool,
}

pub fn create_view_audio_tool(options: ViewAudioToolOptions) -> ToolSpec {
    let mut properties = BTreeMap::from([(
        "path".to_string(),
        JsonSchema::string(Some(
            "Local filesystem path to an audio file (wav, mp3, m4a, webm, or ogg).".to_string(),
        )),
    )]);
    if options.include_environment_id {
        properties.insert(
            "environment_id".to_string(),
            JsonSchema::string(Some(
                "Environment id from <environment_context>. Omit to use the primary environment."
                    .to_string(),
            )),
        );
    }

    ToolSpec::Function(ResponsesApiTool {
        name: VIEW_AUDIO_TOOL_NAME.to_string(),
        description: "Listen to a local audio file from the filesystem (wav, mp3, m4a, webm, or ogg) when audio inspection or transcription is needed. Use this for audio files already available on disk."
            .to_string(),
        strict: false,
        defer_loading: None,
        parameters: JsonSchema::object(
            properties,
            Some(vec!["path".to_string()]),
            Some(false.into()),
        ),
        output_schema: Some(view_audio_output_schema()),
    })
}

fn view_audio_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "audio_url": {
                "type": "string",
                "description": "Data URL for the loaded audio."
            }
        },
        "required": ["audio_url"],
        "additionalProperties": false
    })
}
