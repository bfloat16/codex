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
use image::ImageBuffer;
use image::ImageFormat;
use image::Rgba;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::io::Cursor;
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
    turn.environments.environments[0] = TurnEnvironmentState::Ready(TurnEnvironment::new(
        selection,
        current.config_origin,
        current.environment,
        current.shell,
    ));
}

fn tiny_png() -> Vec<u8> {
    let image = ImageBuffer::from_pixel(
        /*width*/ 1,
        /*height*/ 1,
        Rgba([255u8, 0, 0, 255]),
    );
    let mut bytes = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
        .expect("encode test image");
    bytes
}

#[test]
fn log_preview_omits_image_data() {
    let output = ViewImageOutput {
        image_url: "data:image/png;base64,AAA".to_string(),
        image_detail: DEFAULT_IMAGE_DETAIL,
    };

    assert_eq!(output.log_output(), "<image data URL omitted: 25 bytes>");
}

#[tokio::test]
async fn handle_passes_sandbox_context_for_local_filesystem_reads() {
    let (session, mut turn) = make_session_and_context().await;
    let image_dir = tempfile::tempdir().expect("create image temp dir");
    let image_cwd = image_dir.abs();

    replace_primary_environment_cwd(&mut turn, image_cwd.clone());
    let image_path = image_cwd.join("image.png");
    std::fs::write(image_path.as_path(), tiny_png()).expect("write test image");
    Arc::make_mut(&mut turn.config)
        .permissions
        .set_permission_profile(PermissionProfile::Disabled)
        .expect("set thread permission profile");
    let TurnEnvironmentState::Ready(environment) = &mut turn.environments.environments[0] else {
        panic!("primary environment should be ready");
    };
    environment.config_mut().permission_profile =
        PermissionProfileSnapshot::legacy(PermissionProfile::read_only());
    let turn = Arc::new(turn);

    let result = ViewImageHandler::default()
        .handle(ToolInvocation {
            session: Arc::new(session),
            step_context: StepContext::for_test(Arc::clone(&turn)),
            turn,
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
            call_id: "call-view-image".to_string(),
            tool_name: codex_tools::ToolName::plain("view_image"),
            source: ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: json!({ "path": "image.png" }).to_string(),
            },
        })
        .await;

    let Err(FunctionCallError::RespondToModel(message)) = result else {
        panic!("expected sandboxed filesystem error");
    };
    assert!(
        message.contains("sandboxed filesystem operations require configured runtime paths"),
        "{message}"
    );
}

#[tokio::test]
async fn handle_rejects_unsupported_detail() {
    let (session, turn) = make_session_and_context().await;
    let turn = Arc::new(turn);

    let result = ViewImageHandler::default()
        .handle(ToolInvocation {
            session: Arc::new(session),
            step_context: StepContext::for_test(Arc::clone(&turn)),
            turn,
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
            call_id: "call-view-image".to_string(),
            tool_name: codex_tools::ToolName::plain("view_image"),
            source: ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: json!({ "path": "image.png", "detail": "low" }).to_string(),
            },
        })
        .await;

    let Err(FunctionCallError::RespondToModel(message)) = result else {
        panic!("expected unsupported detail error");
    };
    assert_eq!(
        message,
        "view_image.detail only supports `high` or `original`; omit `detail` for default high resized behavior, got `low`"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn handle_accepts_explicit_high_detail() {
    let (session, mut turn) = make_session_and_context().await;
    let image_dir = tempfile::tempdir().expect("create image temp dir");
    let image_cwd = image_dir.abs();

    replace_primary_environment_cwd(&mut turn, image_cwd.clone());
    let image_path = image_cwd.join("image.png");
    std::fs::write(image_path.as_path(), tiny_png()).expect("write test image");
    let TurnEnvironmentState::Ready(environment) = &mut turn.environments.environments[0] else {
        panic!("primary environment should be ready");
    };
    environment.config_mut().permission_profile =
        PermissionProfileSnapshot::legacy(PermissionProfile::Disabled);
    let turn = Arc::new(turn);

    let result = ViewImageHandler::default()
        .handle(ToolInvocation {
            session: Arc::new(session),
            step_context: StepContext::for_test(Arc::clone(&turn)),
            turn,
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
            call_id: "call-view-image".to_string(),
            tool_name: codex_tools::ToolName::plain("view_image"),
            source: ToolCallSource::Direct,
            payload: ToolPayload::Function {
                arguments: json!({ "path": "image.png", "detail": "high" }).to_string(),
            },
        })
        .await;

    result.expect("explicit high detail should be accepted");
}

#[tokio::test(flavor = "multi_thread")]
async fn handle_rejects_invalid_image_before_returning_output_to_code_mode() {
    let (session, mut turn) = make_session_and_context().await;
    let image_dir = tempfile::tempdir().expect("create image temp dir");
    let image_cwd = image_dir.abs();

    replace_primary_environment_cwd(&mut turn, image_cwd.clone());
    let image_path = image_cwd.join("not-an-image.txt");
    std::fs::write(image_path.as_path(), b"arbitrary file contents").expect("write invalid image");
    let TurnEnvironmentState::Ready(environment) = &mut turn.environments.environments[0] else {
        panic!("primary environment should be ready");
    };
    environment.config_mut().permission_profile =
        PermissionProfileSnapshot::legacy(PermissionProfile::Disabled);
    let turn = Arc::new(turn);

    let result = ViewImageHandler::default()
        .handle(ToolInvocation {
            session: Arc::new(session),
            step_context: StepContext::for_test(Arc::clone(&turn)),
            turn,
            cancellation_token: tokio_util::sync::CancellationToken::new(),
            tracker: Arc::new(Mutex::new(TurnDiffTracker::new())),
            call_id: "call-view-image".to_string(),
            tool_name: codex_tools::ToolName::plain("view_image"),
            source: ToolCallSource::CodeMode {
                cell_id: "cell-1".to_string(),
                runtime_tool_call_id: "tool-1".to_string(),
            },
            payload: ToolPayload::Function {
                arguments: json!({ "path": "not-an-image.txt" }).to_string(),
            },
        })
        .await;

    let Err(FunctionCallError::RespondToModel(message)) = result else {
        panic!("expected invalid image error");
    };
    assert_eq!(message, VIEW_IMAGE_INVALID_MESSAGE);
}
