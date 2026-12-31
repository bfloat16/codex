//! Compact startup diagnostics with full details retained in the transcript.
//! Opt-in notices are separate from diagnostics. Sign-in servers are a subset of MCP servers.

use super::*;
use codex_app_server_protocol::McpServerStartupFailureReason;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default)]
pub(crate) struct StartupWarningsCell {
    pub(crate) messages: Vec<String>,
    notices: BTreeSet<&'static str>,
    other_sources: BTreeSet<String>,
    mcp_servers: BTreeSet<String>,
    sign_in_servers: BTreeSet<String>,
    pub(crate) pending_header: bool,
    pub(crate) transcript_hint: Option<String>,
}

impl StartupWarningsCell {
    pub(crate) fn new(messages: Vec<String>) -> Self {
        Self {
            other_sources: messages.iter().cloned().collect(),
            messages,
            ..Self::default()
        }
    }

    pub(crate) fn notice(message: String, summary: &'static str) -> Self {
        Self {
            messages: vec![message],
            notices: BTreeSet::from([summary]),
            ..Self::default()
        }
    }

    pub(crate) fn mcp(
        messages: Vec<String>,
        servers: impl IntoIterator<Item = String>,
        failure_reason: Option<McpServerStartupFailureReason>,
    ) -> Self {
        let mcp_servers: BTreeSet<_> = servers.into_iter().collect();
        let sign_in_servers = match failure_reason {
            Some(McpServerStartupFailureReason::ReauthenticationRequired) => mcp_servers.clone(),
            None => BTreeSet::new(),
        };
        Self {
            messages,
            mcp_servers,
            sign_in_servers,
            ..Self::default()
        }
    }

    pub(crate) fn merge(&mut self, incoming: &Self) {
        for message in &incoming.messages {
            if !self.messages.contains(message) {
                self.messages.push(message.clone());
            }
        }
        self.notices.extend(&incoming.notices);
        self.other_sources
            .extend(incoming.other_sources.iter().cloned());
        self.mcp_servers
            .extend(incoming.mcp_servers.iter().cloned());
        // The final MCP summary must retain the individual diagnostics' sign-in subset.
        self.sign_in_servers
            .extend(incoming.sign_in_servers.iter().cloned());
    }
}

impl HistoryCell for StartupWarningsCell {
    #[allow(clippy::disallowed_methods)]
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        if self.pending_header || self.messages.is_empty() || width == 0 {
            return Vec::new();
        }
        let mut summaries: Vec<_> = self
            .notices
            .iter()
            .map(|notice| format!("⚠ {notice}"))
            .collect();
        let count = self.other_sources.len();
        if count > 0 {
            let plural = if count == 1 { "" } else { "s" };
            summaries.push(format!("⚠ {count} startup warning{plural}"));
        }
        let mcp_count = self.mcp_servers.len();
        if mcp_count > 0 {
            let plural = if mcp_count == 1 { "" } else { "s" };
            let mut summary = format!("⚠ {mcp_count} MCP startup issue{plural}");
            let sign_in_count = self.sign_in_servers.len();
            if sign_in_count > 0 {
                let verb = if sign_in_count == 1 { "needs" } else { "need" };
                summary.push_str(&format!(" ({sign_in_count} {verb} sign-in)"));
            }
            summaries.push(summary);
        }
        if let (Some(summary), Some(hint)) = (summaries.last_mut(), &self.transcript_hint) {
            summary.push_str(&format!(" · {hint} for details"));
        }
        summaries
            .into_iter()
            .map(|summary| {
                crate::line_truncation::truncate_line_with_ellipsis_if_overflow(
                    Line::from(summary.yellow().dim()),
                    width as usize,
                )
            })
            .collect()
    }

    fn transcript_lines(&self, width: u16) -> Vec<Line<'static>> {
        self.messages
            .iter()
            .flat_map(|message| new_warning_event(message.clone()).transcript_lines(width))
            .collect()
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        self.messages
            .iter()
            .flat_map(|message| raw_lines_from_source(message))
            .collect()
    }
}
