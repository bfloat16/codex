mod bel;
mod native;
mod osc9;

use std::io;

use bel::BelBackend;
use codex_config::types::NotificationMethod;
use codex_config::types::Notifications;
use codex_config::types::TuiNotificationSettings;
use codex_terminal_detection::TerminalInfo;
use codex_terminal_detection::TerminalName;
use codex_terminal_detection::terminal_info;
use osc9::Osc9Backend;
use std::time::Instant;

pub(crate) fn is_workflow_approval(
    request: &codex_app_server_protocol::ToolRequestUserInputParams,
) -> bool {
    matches!(request.questions.as_slice(), [question] if question.header == "Workflow" && question.id == request.item_id)
}

#[derive(Debug)]
pub(crate) enum ApprovalAlert {
    Command,
    Files,
    Permissions,
    Mcp,
    Workflow,
    Deletion(Instant, tokio::sync::oneshot::Receiver<()>),
}

impl ApprovalAlert {
    pub(crate) fn post(self, tui: &mut crate::tui::Tui, settings: &TuiNotificationSettings) {
        let focused = tui.is_terminal_focused();
        let (bell, desktop) = approval_channels(settings, focused);
        let message = match &self {
            Self::Command => "A command needs your approval.",
            Self::Files => "File changes need your approval.",
            Self::Permissions => "A permission request needs your approval.",
            Self::Mcp => "An MCP server needs your approval.",
            Self::Workflow => "A workflow needs your approval.",
            Self::Deletion(..) => "A deletion needs your approval.",
        };
        if bell && let Err(error) = BelBackend.notify(message) {
            tracing::warn!(%error,"Could not ring the terminal bell");
        }
        if bell && !desktop && settings.method == NotificationMethod::Osc9 {
            tui.notify(message);
        }
        if desktop {
            let deadline = match self {
                Self::Deletion(deadline, cancelled) => Some((deadline, cancelled)),
                Self::Command | Self::Files | Self::Permissions | Self::Mcp | Self::Workflow => {
                    None
                }
            };
            native::post(message, deadline);
        }
    }
}

fn approval_channels(settings: &TuiNotificationSettings, focused: bool) -> (bool, bool) {
    let enabled = match &settings.notifications {
        Notifications::Enabled(enabled) => *enabled,
        Notifications::Custom(types) => types.iter().any(|kind| kind == "approval-requested"),
    };
    (
        enabled && settings.approval_bell,
        enabled && settings.approval_native_notifications && !focused,
    )
}

#[cfg(test)]
#[path = "approval_tests.rs"]
mod approval_tests;

#[derive(Debug)]
pub enum DesktopNotificationBackend {
    Osc9(Osc9Backend),
    Bel(BelBackend),
}

impl DesktopNotificationBackend {
    pub fn for_method(method: NotificationMethod) -> Self {
        match method {
            NotificationMethod::Auto => {
                if supports_osc9(&terminal_info()) {
                    Self::Osc9(Osc9Backend::new())
                } else {
                    Self::Bel(BelBackend)
                }
            }
            NotificationMethod::Osc9 => Self::Osc9(Osc9Backend::new()),
            NotificationMethod::Bel => Self::Bel(BelBackend),
        }
    }

    pub fn method(&self) -> NotificationMethod {
        match self {
            DesktopNotificationBackend::Osc9(_) => NotificationMethod::Osc9,
            DesktopNotificationBackend::Bel(_) => NotificationMethod::Bel,
        }
    }

    pub fn notify(&mut self, message: &str) -> io::Result<()> {
        match self {
            DesktopNotificationBackend::Osc9(backend) => backend.notify(message),
            DesktopNotificationBackend::Bel(backend) => backend.notify(message),
        }
    }
}

pub fn detect_backend(method: NotificationMethod) -> DesktopNotificationBackend {
    DesktopNotificationBackend::for_method(method)
}

fn supports_osc9(terminal: &TerminalInfo) -> bool {
    matches!(
        terminal.name,
        TerminalName::Ghostty
            | TerminalName::Iterm2
            | TerminalName::Kitty
            | TerminalName::WarpTerminal
            | TerminalName::WezTerm
    )
}
