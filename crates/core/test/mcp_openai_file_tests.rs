use super::*;
use crate::environment_selection::TurnEnvironmentState;
use crate::session::tests::make_session_and_context;
use crate::session::turn_context::TurnContext;
use codex_utils_absolute_path::AbsolutePathBuf;
use codex_utils_path_uri::PathUri;
use pretty_assertions::assert_eq;
use std::path::Path;
use std::sync::Arc;
use tempfile::tempdir;

fn set_primary_environment_cwd(turn_context: &mut TurnContext, cwd: &Path) {
    let cwd = AbsolutePathBuf::try_from(cwd).expect("absolute path");
    let TurnEnvironmentState::Ready(primary) = &mut turn_context.environments.environments[0]
    else {
        panic!("expected ready primary environment");
    };
    primary.selection.cwd = PathUri::from_abs_path(&cwd);
    primary.selection.workspace_roots.clear();
    primary.config_mut().workspace_roots.clear();
}

#[tokio::test]
async fn openai_file_argument_rewrite_requires_declared_file_params() {
    let (session, turn_context) = make_session_and_context().await;
    let step_context = StepContext::for_test(Arc::new(turn_context));
    let arguments = Some(serde_json::json!({
        "file": "/tmp/codex-smoke-file.txt"
    }));

    let rewritten = rewrite_mcp_tool_arguments_for_openai_files(
        &session,
        &step_context,
        arguments.clone(),
        /*openai_file_input_optional_fields*/ None,
        /*hosted_upload*/ None,
    )
    .await
    .expect("rewrite should succeed");

    assert_eq!(rewritten, arguments);
}

#[tokio::test]
async fn build_uploaded_argument_value_uses_environment_that_becomes_ready_during_turn() {
    use wiremock::Mock;
    use wiremock::MockServer;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::body_json;
    use wiremock::matchers::header;
    use wiremock::matchers::method;
    use wiremock::matchers::path;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files"))
        .and(header("chatgpt-account-id", "account_id"))
        .and(body_json(serde_json::json!({
            "file_name": "file_report.csv",
            "file_size": 5,
            "use_case": "codex",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "file_id": "file_123",
            "upload_url": format!("{}/upload/file_123", server.uri()),
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/file_123"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files/file_123/uploaded"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": "success",
            "download_url": format!("{}/download/file_123", server.uri()),
            "file_name": "file_report.csv",
            "mime_type": "text/csv",
            "file_size_bytes": 5,
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (session, mut turn_context) = make_session_and_context().await;
    let auth = CodexAuth::create_dummy_chatgpt_auth_for_testing();
    let dir = tempdir().expect("temp dir");
    let local_path = dir.path().join("file_report.csv");
    tokio::fs::write(&local_path, b"hello")
        .await
        .expect("write local file");
    set_primary_environment_cwd(&mut turn_context, dir.path());
    let environment = turn_context
        .environments
        .primary()
        .expect("ready primary environment");
    let selection = environment.selection();
    let environment_config = environment.config().clone();
    let environments = crate::environment_selection::ThreadEnvironments::new(
        session.services.turn_environments.environment_manager(),
        crate::shell::default_user_shell(),
        environment_config.clone(),
        crate::shell_snapshot::ShellSnapshot::disabled(),
        Default::default(),
        /*non_blocking_snapshots*/ true,
    );
    environments.update_selections(std::slice::from_ref(&selection), &environment_config);
    turn_context.environments = environments.snapshot().await;
    turn_context
        .environments
        .starting()
        .next()
        .expect("environment should initially be starting")
        .wait_until_ready()
        .await
        .expect("environment should become ready");
    let step_environments = turn_context.environments.refresh_readiness();

    let mut config = (*turn_context.config).clone();
    config.chatgpt_base_url = format!("{}/backend-api", server.uri());
    turn_context.config = Arc::new(config);
    let mut step_context = StepContext::for_test(Arc::new(turn_context));
    Arc::get_mut(&mut step_context)
        .expect("step context should be uniquely owned")
        .environments = step_environments;

    let rewritten = build_uploaded_argument_value(
        &session,
        &step_context,
        Some(&auth),
        FileArgumentLocation {
            field_name: "file",
            index: None,
        },
        &["mime_type".to_string(), "file_name".to_string()],
        "file_report.csv",
        /*hosted_upload*/ None,
    )
    .await
    .expect("rewrite should upload the local file");

    assert_eq!(
        rewritten,
        serde_json::json!({
            "download_url": format!("{}/download/file_123", server.uri()),
            "file_id": "file_123",
            "mime_type": "text/csv",
            "file_name": "file_report.csv",
        })
    );
}

#[tokio::test]
async fn build_uploaded_argument_value_rejects_oversized_file_before_reading() {
    let (session, mut turn_context) = make_session_and_context().await;
    let auth = CodexAuth::create_dummy_chatgpt_auth_for_testing();
    let dir = tempdir().expect("temp dir");
    let file_path = dir.path().join("oversized.bin");
    let file = std::fs::File::create(&file_path).expect("create sparse file");
    file.set_len(OPENAI_FILE_UPLOAD_LIMIT_BYTES + 1)
        .expect("size sparse file");
    set_primary_environment_cwd(&mut turn_context, dir.path());
    let step_context = StepContext::for_test(Arc::new(turn_context));

    let error = build_uploaded_argument_value(
        &session,
        &step_context,
        Some(&auth),
        FileArgumentLocation {
            field_name: "file",
            index: None,
        },
        &[],
        "oversized.bin",
        /*hosted_upload*/ None,
    )
    .await
    .expect_err("oversized file should be rejected");

    assert!(error.contains("is too large"));
    assert!(error.contains(&(OPENAI_FILE_UPLOAD_LIMIT_BYTES + 1).to_string()));
}

#[tokio::test]
async fn rewrite_argument_value_for_openai_files_omits_undeclared_optional_fields() {
    use wiremock::Mock;
    use wiremock::MockServer;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::body_json;
    use wiremock::matchers::header;
    use wiremock::matchers::method;
    use wiremock::matchers::path;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files"))
        .and(header("chatgpt-account-id", "account_id"))
        .and(body_json(serde_json::json!({
            "file_name": "file_report.csv",
            "file_size": 5,
            "use_case": "codex",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "file_id": "file_123",
            "upload_url": format!("{}/upload/file_123", server.uri()),
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/file_123"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files/file_123/uploaded"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": "success",
            "download_url": format!("{}/download/file_123", server.uri()),
            "file_name": "file_report.csv",
            "mime_type": "text/csv",
            "file_size_bytes": 5,
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (session, mut turn_context) = make_session_and_context().await;
    let auth = CodexAuth::create_dummy_chatgpt_auth_for_testing();
    let dir = tempdir().expect("temp dir");
    let local_path = dir.path().join("file_report.csv");
    tokio::fs::write(&local_path, b"hello")
        .await
        .expect("write local file");
    set_primary_environment_cwd(&mut turn_context, dir.path());

    let mut config = (*turn_context.config).clone();
    config.chatgpt_base_url = format!("{}/backend-api", server.uri());
    turn_context.config = Arc::new(config);
    let step_context = StepContext::for_test(Arc::new(turn_context));
    let rewritten = rewrite_argument_value_for_openai_files(
        &session,
        &step_context,
        Some(&auth),
        "file",
        &[],
        &serde_json::json!("file_report.csv"),
        /*hosted_upload*/ None,
    )
    .await
    .expect("rewrite should succeed");

    assert_eq!(
        rewritten,
        Some(serde_json::json!({
            "download_url": format!("{}/download/file_123", server.uri()),
            "file_id": "file_123",
        }))
    );
}

#[tokio::test]
async fn rewrite_argument_value_for_openai_files_rewrites_array_paths() {
    use wiremock::Mock;
    use wiremock::MockServer;
    use wiremock::ResponseTemplate;
    use wiremock::matchers::body_json;
    use wiremock::matchers::header;
    use wiremock::matchers::method;
    use wiremock::matchers::path;

    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files"))
        .and(header("chatgpt-account-id", "account_id"))
        .and(body_json(serde_json::json!({
            "file_name": "one.csv",
            "file_size": 3,
            "use_case": "codex",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "file_id": "file_1",
            "upload_url": format!("{}/upload/file_1", server.uri()),
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files"))
        .and(header("chatgpt-account-id", "account_id"))
        .and(body_json(serde_json::json!({
            "file_name": "two.csv",
            "file_size": 3,
            "use_case": "codex",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "file_id": "file_2",
            "upload_url": format!("{}/upload/file_2", server.uri()),
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/file_1"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/file_2"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files/file_1/uploaded"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": "success",
            "download_url": format!("{}/download/file_1", server.uri()),
            "file_name": "one.csv",
            "mime_type": "text/csv",
            "file_size_bytes": 3,
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/backend-api/files/file_2/uploaded"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "status": "success",
            "download_url": format!("{}/download/file_2", server.uri()),
            "file_name": "two.csv",
            "mime_type": "text/csv",
            "file_size_bytes": 3,
        })))
        .expect(1)
        .mount(&server)
        .await;

    let (session, mut turn_context) = make_session_and_context().await;
    let auth = CodexAuth::create_dummy_chatgpt_auth_for_testing();
    let dir = tempdir().expect("temp dir");
    tokio::fs::write(dir.path().join("one.csv"), b"one")
        .await
        .expect("write first local file");
    tokio::fs::write(dir.path().join("two.csv"), b"two")
        .await
        .expect("write second local file");
    set_primary_environment_cwd(&mut turn_context, dir.path());

    let mut config = (*turn_context.config).clone();
    config.chatgpt_base_url = format!("{}/backend-api", server.uri());
    turn_context.config = Arc::new(config);
    let step_context = StepContext::for_test(Arc::new(turn_context));
    let rewritten = rewrite_argument_value_for_openai_files(
        &session,
        &step_context,
        Some(&auth),
        "files",
        &[],
        &serde_json::json!(["one.csv", "two.csv"]),
        /*hosted_upload*/ None,
    )
    .await
    .expect("rewrite should succeed");

    assert_eq!(
        rewritten,
        Some(serde_json::json!([
            {
                "download_url": format!("{}/download/file_1", server.uri()),
                "file_id": "file_1",
            },
            {
                "download_url": format!("{}/download/file_2", server.uri()),
                "file_id": "file_2",
            }
        ]))
    );
}

#[tokio::test]
async fn rewrite_mcp_tool_arguments_for_openai_files_surfaces_upload_failures() {
    let (mut session, turn_context) = make_session_and_context().await;
    session.services.auth_manager = crate::test_support::auth_manager_from_auth(
        CodexAuth::create_dummy_chatgpt_auth_for_testing(),
    );
    let step_context = StepContext::for_test(Arc::new(turn_context));
    let error = rewrite_mcp_tool_arguments_for_openai_files(
        &session,
        &step_context,
        Some(serde_json::json!({
            "file": "/definitely/missing/file.csv",
        })),
        Some(&HashMap::from([("file".to_string(), Vec::new())])),
        /*hosted_upload*/ None,
    )
    .await
    .expect_err("missing file should fail");

    assert!(error.contains("failed to upload"));
    assert!(error.contains("file"));
}
