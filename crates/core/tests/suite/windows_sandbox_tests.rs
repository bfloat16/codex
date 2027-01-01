use codex_core::config::Config;
use codex_core::windows_sandbox::WindowsSandboxLevelExt;
use codex_protocol::config_types::WindowsSandboxLevel;
use codex_protocol::models::PermissionProfile;
use codex_sandboxing::SandboxManager;
use codex_sandboxing::SandboxType;
use codex_sandboxing::SandboxablePreference;
use pretty_assertions::assert_eq;

#[tokio::test]
async fn windows_sandbox_selection_for_managed_profiles() -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let manager = SandboxManager::new();
    for overrides in [
        vec![("windows.sandbox".into(), "elevated".into())],
        vec![("features.experimental_windows_sandbox".into(), true.into())],
    ] {
        let config = Config::load_default_with_cli_overrides_for_codex_home(
            home.path().to_path_buf(),
            overrides,
        )
        .await?;
        let level = WindowsSandboxLevel::from_config(&config);
        for profile in [
            PermissionProfile::read_only(),
            PermissionProfile::workspace_write(),
        ] {
            let backend = manager.select_initial(
                &profile,
                SandboxablePreference::Auto,
                level,
                /*has_managed_network_requirements*/ false,
            );
            assert_eq!(
                (level, backend),
                (
                    WindowsSandboxLevel::Elevated,
                    SandboxType::WindowsRestrictedToken
                )
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn windows_shell_context_matches_exec_command_guidance() -> anyhow::Result<()> {
    use core_test_support::responses;
    use core_test_support::test_codex::test_codex;
    let server = responses::start_mock_server().await;
    for (executable, name, guidance) in [
        ("bash.exe", "bash", "Windows Git Bash guidance"),
        ("pwsh.exe", "pwsh", "Windows PowerShell 7 guidance"),
        (
            "powershell.exe",
            "powershell",
            "Windows PowerShell guidance",
        ),
        ("cmd.exe", "cmd", "Windows Command Prompt guidance"),
    ] {
        let shell = serde_json::from_value(serde_json::json!({
            "shell_type":codex_shell_command::shell_detect::detect_shell_type(executable),
            "shell_path":executable,
        }))?;
        let test = test_codex().with_user_shell(shell).build(&server).await?;
        let mock = responses::mount_sse_once(
            &server,
            responses::sse(vec![
                responses::ev_response_created(name),
                responses::ev_assistant_message("reply", "ok"),
                responses::ev_completed(name),
            ]),
        )
        .await;
        test.submit_text_turn("Show the current shell").await?;
        let request = mock.single_request();
        let context = request
            .message_input_texts("user")
            .into_iter()
            .find(|text| text.contains("<environment_context>"))
            .expect("environment context");
        assert!(
            context.contains(&format!("<shell>{name}</shell>")),
            "{context}"
        );
        assert_eq!(
            context.contains("<shell_flavor>git-bash</shell_flavor>"),
            name == "bash"
        );
        let body = request.body_json();
        let tools = body["tools"].as_array().expect("tools");
        let tool = tools
            .iter()
            .flat_map(|t| std::iter::once(t).chain(t["tools"].as_array().into_iter().flatten()))
            .find(|t| t["name"] == "exec_command")
            .expect("exec_command");
        let description = tool["description"].as_str().expect("tool description");
        assert!(description.contains(guidance), "{description}");
    }
    Ok(())
}
