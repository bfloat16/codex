use codex_exec_server::GetMetadataOptions;
use codex_exec_server::ReadFileOptions;
use codex_protocol::models::FunctionCallOutputBody;
use codex_protocol::models::FunctionCallOutputContentItem;
use codex_protocol::models::FunctionCallOutputPayload;
use codex_protocol::models::MAX_PROMPT_AUDIO_INPUT_BYTES;
use codex_protocol::models::ResponseInputItem;
use codex_protocol::openai_models::InputModality;
use codex_utils_audio::audio_mime_for_path;
use codex_utils_audio::validate_and_encode_audio_data_url;
use serde::Deserialize;
use std::path::Path;

use crate::function_tool::FunctionCallError;
use crate::tools::context::ToolInvocation;
use crate::tools::context::ToolOutput;
use crate::tools::context::ToolPayload;
use crate::tools::context::boxed_tool_output;
use crate::tools::handlers::parse_arguments;
use crate::tools::handlers::resolve_tool_environment;
use crate::tools::handlers::view_audio_spec::VIEW_AUDIO_TOOL_NAME;
use crate::tools::handlers::view_audio_spec::ViewAudioToolOptions;
use crate::tools::handlers::view_audio_spec::create_view_audio_tool;
use crate::tools::registry::CoreToolRuntime;
use crate::tools::registry::ToolExecutor;
use codex_tools::ToolName;
use codex_tools::ToolSpec;

pub struct ViewAudioHandler {
    options: ViewAudioToolOptions,
}

impl Default for ViewAudioHandler {
    fn default() -> Self {
        Self {
            options: ViewAudioToolOptions {
                include_environment_id: false,
            },
        }
    }
}

impl ViewAudioHandler {
    pub(crate) fn new(options: ViewAudioToolOptions) -> Self {
        Self { options }
    }
}

const VIEW_AUDIO_UNSUPPORTED_MESSAGE: &str =
    "view_audio is not allowed because you do not support audio inputs";

#[derive(Deserialize)]
struct ViewAudioArgs {
    path: String,
    #[serde(default)]
    environment_id: Option<String>,
}

impl ToolExecutor<ToolInvocation> for ViewAudioHandler {
    fn tool_name(&self) -> ToolName {
        ToolName::plain(VIEW_AUDIO_TOOL_NAME)
    }

    fn spec(&self) -> ToolSpec {
        create_view_audio_tool(self.options)
    }

    fn supports_parallel_tool_calls(&self) -> bool {
        true
    }

    fn handle<'a>(&'a self, invocation: ToolInvocation) -> codex_tools::ToolExecutorFuture<'a>
    where
        ToolInvocation: 'a,
    {
        Box::pin(self.handle_call(invocation))
    }
}

impl ViewAudioHandler {
    async fn handle_call(
        &self,
        invocation: ToolInvocation,
    ) -> Result<Box<dyn ToolOutput>, FunctionCallError> {
        if !invocation
            .turn
            .model_info()
            .input_modalities
            .contains(&InputModality::Audio)
        {
            return Err(FunctionCallError::RespondToModel(
                VIEW_AUDIO_UNSUPPORTED_MESSAGE.to_string(),
            ));
        }

        let ToolInvocation {
            step_context,
            payload,
            ..
        } = invocation;

        let arguments = match payload {
            ToolPayload::Function { arguments } => arguments,
            _ => {
                return Err(FunctionCallError::RespondToModel(
                    "view_audio handler received unsupported payload".to_string(),
                ));
            }
        };

        let ViewAudioArgs {
            path,
            environment_id,
        } = parse_arguments(&arguments)?;

        let Some(turn_environment) =
            resolve_tool_environment(&step_context.environments, environment_id.as_deref())?
        else {
            return Err(FunctionCallError::RespondToModel(
                "view_audio is unavailable in this session".to_string(),
            ));
        };
        let path_uri = turn_environment.cwd().join(&path).map_err(|err| {
            FunctionCallError::RespondToModel(format!(
                "unable to resolve audio path `{path}` against environment cwd `{}`: {err}",
                turn_environment.cwd(),
            ))
        })?;
        let model_visible_path = path_uri.inferred_native_path_string();
        let Some(mime) = audio_mime_for_path(Path::new(&model_visible_path)) else {
            return Err(FunctionCallError::RespondToModel(format!(
                "unsupported audio format for `{model_visible_path}`; use wav, mp3, m4a, webm, or ogg"
            )));
        };

        let sandbox = turn_environment.sandbox_context(/*additional_permissions*/ None);
        let fs = turn_environment.environment.get_filesystem();

        let metadata = fs
            .get_metadata(&path_uri, GetMetadataOptions::default(), Some(&sandbox))
            .await
            .map_err(|error| {
                FunctionCallError::RespondToModel(format!(
                    "unable to locate audio at `{model_visible_path}`: {error}"
                ))
            })?;

        if !metadata.is_file {
            return Err(FunctionCallError::RespondToModel(format!(
                "audio path `{model_visible_path}` is not a file"
            )));
        }

        let file_bytes = fs
            .read_file(&path_uri, ReadFileOptions::default(), Some(&sandbox))
            .await
            .map_err(|error| {
                FunctionCallError::RespondToModel(format!(
                    "unable to read audio at `{model_visible_path}`: {error}"
                ))
            })?;
        if file_bytes.len() > MAX_PROMPT_AUDIO_INPUT_BYTES {
            return Err(FunctionCallError::RespondToModel(format!(
                "audio file `{model_visible_path}` is too large ({} bytes; max {MAX_PROMPT_AUDIO_INPUT_BYTES} bytes)",
                file_bytes.len()
            )));
        }

        let audio_url = validate_and_encode_audio_data_url(mime, &file_bytes).map_err(|error| {
            FunctionCallError::RespondToModel(format!(
                "unable to process audio `{model_visible_path}`: {error}"
            ))
        })?;

        Ok(boxed_tool_output(ViewAudioOutput { audio_url }))
    }
}

impl CoreToolRuntime for ViewAudioHandler {
    fn is_builtin_control_tool(&self) -> bool {
        true
    }
}

pub struct ViewAudioOutput {
    audio_url: String,
}

impl ToolOutput for ViewAudioOutput {
    fn log_output(&self) -> String {
        format!("<audio data URL omitted: {} bytes>", self.audio_url.len())
    }

    fn success_for_logging(&self) -> bool {
        true
    }

    fn to_response_item(&self, call_id: &str, _payload: &ToolPayload) -> ResponseInputItem {
        let body =
            FunctionCallOutputBody::ContentItems(vec![FunctionCallOutputContentItem::InputAudio {
                audio_url: self.audio_url.clone(),
            }]);
        let output = FunctionCallOutputPayload {
            body,
            success: Some(true),
        };

        ResponseInputItem::FunctionCallOutput {
            call_id: call_id.to_string(),
            output,
        }
    }
}

#[cfg(test)]
#[path = "../../../test/tools/handlers/view_audio_tests.rs"]
mod tests;
