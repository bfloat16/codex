use super::*;
use crate::legacy_core::config::ConfigBuilder;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_client::DEFAULT_IN_PROCESS_CHANNEL_CAPACITY;
use codex_app_server_client::InProcessAppServerClient;
use codex_app_server_client::InProcessClientStartArgs;
use codex_arg0::Arg0DispatchPaths;
use pretty_assertions::assert_eq;
use std::sync::Arc;
use tempfile::TempDir;

const PRODUCTION_LENGTH_AUTH_URL: &str = concat!(
    "https://auth.openai.com/oauth/authorize?",
    "response_type=code&",
    "client_id=app_EMoamEEZ73f0CkXaXp7hrann&",
    "redirect_uri=http%3A%2F%2Flocalhost%3A1455%2Fauth%2Fcallback&",
    "scope=openid%20profile%20email%20offline_access%20",
    "api.connectors.read%20api.connectors.invoke&",
    "code_challenge=1YM3Z8QbrLbdt9C3eX3j7UQ4GmFRmKz4OeVYwD6s5xA&",
    "code_challenge_method=S256&",
    "id_token_add_organizations=true&",
    "codex_cli_simplified_flow=true&",
    "state=8cHjQ4nVx2Yp7Lm9Rk3Wf6Ta1Bs5Du0Ei4Go7Nz2PqM&",
    "originator=codex_cli_rs"
);

async fn widget_forced_chatgpt() -> (AuthModeWidget, TempDir) {
    let codex_home = TempDir::new().unwrap();
    let codex_home_path = codex_home.path().to_path_buf();
    let config = ConfigBuilder::default()
        .codex_home(codex_home_path.clone())
        .build()
        .await
        .unwrap();
    let mut auth_config = config.auth_config();
    let client = InProcessAppServerClient::start(InProcessClientStartArgs {
        arg0_paths: Arg0DispatchPaths::default(),
        config: Arc::new(config),
        cli_overrides: Vec::new(),
        loader_overrides: Default::default(),
        strict_config: false,
        cloud_config_bundle: codex_config::CloudConfigBundleLoader::default(),
        feedback: codex_feedback::CodexFeedback::new(),
        log_db: None,
        state_db: None,
        environment_manager: Arc::new(
            codex_app_server_client::EnvironmentManager::default_for_tests(),
        ),
        config_warnings: Vec::new(),
        session_source: serde_json::from_value(serde_json::json!("cli"))
            .expect("cli session source should deserialize"),
        enable_codex_api_key_env: false,
        client_name: "test".to_string(),
        client_version: "test".to_string(),
        experimental_api: true,
        mcp_server_openai_form_elicitation: false,
        opt_out_notification_methods: Vec::new(),
        channel_capacity: DEFAULT_IN_PROCESS_CHANNEL_CAPACITY,
    })
    .await
    .unwrap();
    auth_config.forced_login_method = Some(ForcedLoginMethod::Chatgpt);
    let widget = AuthModeWidget {
        request_frame: FrameRequester::test_dummy(),
        highlighted_mode: SignInOption::ChatGpt,
        error: Arc::new(RwLock::new(None)),
        sign_in_state: Arc::new(RwLock::new(SignInState::PickMode)),
        login_status: LoginStatus::NotAuthenticated,
        app_server_request_handle: AppServerRequestHandle::InProcess(client.request_handle()),
        auth_config,
        animations_enabled: true,
        animations_suppressed: std::cell::Cell::new(false),
    };
    (widget, codex_home)
}

#[tokio::test]
async fn api_key_flow_disabled_when_chatgpt_forced() {
    let (mut widget, _tmp) = widget_forced_chatgpt().await;

    widget.start_api_key_entry();

    assert_eq!(
        widget.error_message().as_deref(),
        Some(API_KEY_DISABLED_MESSAGE)
    );
    assert!(matches!(
        &*widget.sign_in_state.read().unwrap(),
        SignInState::PickMode
    ));
}

#[tokio::test]
async fn saving_api_key_is_blocked_when_chatgpt_forced() {
    let (mut widget, _tmp) = widget_forced_chatgpt().await;

    widget.save_api_key("sk-test".to_string());

    assert_eq!(
        widget.error_message().as_deref(),
        Some(API_KEY_DISABLED_MESSAGE)
    );
    assert!(matches!(
        &*widget.sign_in_state.read().unwrap(),
        SignInState::PickMode
    ));
    assert_eq!(widget.login_status, LoginStatus::NotAuthenticated);
}

#[tokio::test]
async fn cancel_active_attempt_resets_browser_login_state() {
    let (widget, _tmp) = widget_forced_chatgpt().await;
    *widget.error.write().unwrap() = Some("still logging in".to_string());
    *widget.sign_in_state.write().unwrap() =
        SignInState::ChatGptContinueInBrowser(ContinueInBrowserState {
            login_id: "login-1".to_string(),
            auth_url: "https://auth.example.com".to_string(),
        });

    widget.cancel_active_attempt();

    assert_eq!(widget.error_message(), None);
    assert!(matches!(
        &*widget.sign_in_state.read().unwrap(),
        SignInState::PickMode
    ));
}

#[tokio::test]
async fn cancel_active_attempt_notifies_device_code_login() {
    let (widget, _tmp) = widget_forced_chatgpt().await;
    *widget.error.write().unwrap() = Some("still logging in".to_string());
    *widget.sign_in_state.write().unwrap() =
        SignInState::ChatGptDeviceCode(ContinueWithDeviceCodeState::ready(
            "request-1".to_string(),
            "login-1".to_string(),
            "https://chatgpt.com/device".to_string(),
            "ABCD-EFGH".to_string(),
        ));

    widget.cancel_active_attempt();

    assert_eq!(widget.error_message(), None);
    assert!(matches!(
        &*widget.sign_in_state.read().unwrap(),
        SignInState::PickMode
    ));
}

/// Collects all buffer cell symbols that contain the OSC 8 open sequence
/// for the given URL.  Returns the concatenated "inner" characters.
fn collect_osc8_chars(buf: &Buffer, area: Rect, url: &str) -> String {
    let open = format!("\x1B]8;;{url}\x07");
    let close = "\x1B]8;;\x07";
    let mut chars = String::new();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let sym = buf[(x, y)].symbol();
            if let Some(rest) = sym.strip_prefix(open.as_str())
                && let Some(ch) = rest.strip_suffix(close)
            {
                chars.push_str(ch);
            }
        }
    }
    chars
}

#[test]
fn continue_in_browser_preserves_long_link_and_footer_at_narrow_width() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (widget, _tmp) = runtime.block_on(widget_forced_chatgpt());
    widget.set_animations_suppressed(/*suppressed*/ true);
    *widget.sign_in_state.write().unwrap() =
        SignInState::ChatGptContinueInBrowser(ContinueInBrowserState {
            login_id: "login-1".to_string(),
            auth_url: PRODUCTION_LENGTH_AUTH_URL.to_string(),
        });

    let width = 44;
    let height = 30;
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    widget.render_continue_in_browser(area, &mut buf);

    let found = collect_osc8_chars(&buf, area, PRODUCTION_LENGTH_AUTH_URL);
    assert_eq!(
        found, PRODUCTION_LENGTH_AUTH_URL,
        "OSC 8 hyperlink should cover the full URL"
    );

    let mut terminal = crate::custom_terminal::Terminal::with_options(
        crate::test_backend::VT100Backend::new(width, height),
    )
    .expect("terminal");
    terminal.set_viewport_area(area);

    terminal
        .draw(|frame| widget.render_continue_in_browser(area, frame.buffer_mut()))
        .expect("draw");

    let contents = terminal.backend().to_string();
    insta::assert_snapshot!("continue_in_browser_narrow_long_url", contents);
    assert!(contents.contains("On a remote or headless machine?"));
    assert!(contents.contains("Press esc to cancel"));
}

#[test]
fn chatgpt_success_message_renders_osc8_hyperlinks() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (widget, _tmp) = runtime.block_on(widget_forced_chatgpt());
    let area = Rect::new(0, 0, 80, 14);
    let mut buf = Buffer::empty(area);

    widget.render_chatgpt_success_message(area, &mut buf);

    assert_eq!(
        collect_osc8_chars(&buf, area, "https://developers.openai.com/codex/security"),
        "Codex docs"
    );
    assert_eq!(
        collect_osc8_chars(&buf, area, "https://chatgpt.com/#settings"),
        "training data preferences"
    );
    assert_eq!(
        (0..37).map(|x| buf[(x, 5)].modifier).collect::<Vec<_>>(),
        [
            vec![Modifier::DIM; 27],
            vec![Modifier::DIM | Modifier::UNDERLINED; 10],
        ]
        .concat()
    );
    assert_eq!(
        (0..60).map(|x| buf[(x, 11)].modifier).collect::<Vec<_>>(),
        [
            vec![Modifier::DIM; 35],
            vec![Modifier::DIM | Modifier::UNDERLINED; 25],
        ]
        .concat()
    );

    let visible = (area.top()..area.bottom())
        .map(|y| {
            let row = (area.left()..area.right())
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>();
            crate::terminal_hyperlinks::strip_osc8(&row)
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!(visible, @r###"
    ✓ Signed in with your ChatGPT account

      Before you start:

      Decide how much autonomy you want to grant Codex
      For more details see the Codex docs

      Codex can make mistakes
      Review the code it writes and commands it runs

      Powered by your ChatGPT account
      Uses your plan's rate limits and training data preferences

      Press enter to continue
    "###);
}

#[test]
fn auth_widget_suppresses_animations_when_device_code_is_visible() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (widget, _tmp) = runtime.block_on(widget_forced_chatgpt());
    *widget.sign_in_state.write().unwrap() =
        SignInState::ChatGptDeviceCode(ContinueWithDeviceCodeState::ready(
            "request-1".to_string(),
            "login-1".to_string(),
            "https://chatgpt.com/device".to_string(),
            "ABCD-EFGH".to_string(),
        ));

    assert_eq!(widget.should_suppress_animations(), true);
}

#[test]
fn auth_widget_suppresses_animations_while_requesting_device_code() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (widget, _tmp) = runtime.block_on(widget_forced_chatgpt());
    *widget.sign_in_state.write().unwrap() = SignInState::ChatGptDeviceCode(
        ContinueWithDeviceCodeState::pending("request-1".to_string()),
    );

    assert_eq!(widget.should_suppress_animations(), true);
}

#[tokio::test]
async fn device_code_login_completion_advances_to_success_message() {
    let (mut widget, _tmp) = widget_forced_chatgpt().await;
    *widget.sign_in_state.write().unwrap() =
        SignInState::ChatGptDeviceCode(ContinueWithDeviceCodeState::ready(
            "request-1".to_string(),
            "login-1".to_string(),
            "https://chatgpt.com/device".to_string(),
            "ABCD-EFGH".to_string(),
        ));

    widget.on_account_login_completed(AccountLoginCompletedNotification {
        login_id: Some("login-1".to_string()),
        success: true,
        error: None,
        onboarding_entrypoint: None,
    });

    assert!(matches!(
        &*widget.sign_in_state.read().unwrap(),
        SignInState::ChatGptSuccessMessage
    ));
}

#[test]
fn mark_url_hyperlink_wraps_cyan_underlined_cells() {
    let url = "https://example.com";
    let area = Rect::new(0, 0, 20, 1);
    let mut buf = Buffer::empty(area);

    // Manually write some cyan+underlined characters to simulate a rendered URL.
    for (i, ch) in "example".chars().enumerate() {
        let cell = &mut buf[(i as u16, 0)];
        cell.set_symbol(&ch.to_string());
        cell.fg = Color::Cyan;
        cell.modifier = Modifier::UNDERLINED;
    }
    // Leave a plain cell that should NOT be marked.
    buf[(7, 0)].set_symbol("X");

    mark_url_hyperlink(&mut buf, area, url);

    // Each cyan+underlined cell should now carry the OSC 8 wrapper.
    let found = collect_osc8_chars(&buf, area, url);
    assert_eq!(found, "example");

    // The plain "X" cell should be untouched.
    assert_eq!(buf[(7, 0)].symbol(), "X");
}

#[test]
fn mark_url_hyperlink_sanitizes_control_chars() {
    let area = Rect::new(0, 0, 10, 1);
    let mut buf = Buffer::empty(area);

    // One cyan+underlined cell to mark.
    let cell = &mut buf[(0, 0)];
    cell.set_symbol("a");
    cell.fg = Color::Cyan;
    cell.modifier = Modifier::UNDERLINED;

    // URL contains ESC and BEL that could break the OSC 8 sequence.
    let malicious_url = "https://evil.com/\x1B]8;;\x07injected";
    mark_url_hyperlink(&mut buf, area, malicious_url);

    let sym = buf[(0, 0)].symbol().to_string();
    // The sanitized URL retains `]` (printable) but strips ESC and BEL.
    let sanitized = "https://evil.com/]8;;injected";
    assert!(
        sym.contains(sanitized),
        "symbol should contain sanitized URL, got: {sym:?}"
    );
    // The injected close-sequence must not survive: \x1B and \x07 are gone.
    assert!(
        !sym.contains("\x1B]8;;\x07injected"),
        "symbol must not contain raw control chars from URL"
    );
}
