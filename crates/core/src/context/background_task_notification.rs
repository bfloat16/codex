//! Model-visible `<task-notification>` fragment for background command and subagent events.
//!
//! All fields are bounded so injected notifications stay small and never bloat
//! conversation history; full logs/transcripts stay in `<output-file>`.

use codex_protocol::models::ContentItemKind;
use codex_utils_string::truncate_middle_chars;
use serde::Deserialize;
use serde::Serialize;

use super::ContextualUserFragment;

const MAX_COMMAND_CHARS: usize = 200;
const MAX_SUMMARY_CHARS: usize = 300;
pub(crate) const MAX_TAIL_PREVIEW_CHARS: usize = 512;
const MAX_SUBAGENT_RESULT_CHARS: usize = 8_000;

/// Terminal status for a background task notification.
///
/// Omitted (`None`) for non-terminal warnings such as interactive-prompt stalls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BackgroundTaskNotificationStatus {
    Completed,
    Failed,
    Killed,
}

impl BackgroundTaskNotificationStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Killed => "killed",
        }
    }
}

/// Usage metrics reported in a background subagent `<task-notification>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SubagentNotificationUsage {
    pub(crate) total_tokens: u64,
    pub(crate) tool_uses: u32,
    pub(crate) duration_ms: u64,
}

/// Retained worktree info reported in a background subagent `<task-notification>`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SubagentNotificationWorktree {
    pub(crate) path: String,
    pub(crate) branch: Option<String>,
}

/// Compact XML notification injected into model context when a background
/// command or subagent finishes, fails, is stopped, or stalls on an interactive prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BackgroundTaskNotification {
    pub(crate) task_id: String,
    pub(crate) call_id: String,
    pub(crate) command: String,
    pub(crate) output_file: Option<String>,
    pub(crate) status: Option<BackgroundTaskNotificationStatus>,
    pub(crate) exit_code: Option<i32>,
    pub(crate) summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) monitor_event: Option<String>,
    pub(crate) tail_preview: Option<String>,
    pub(crate) action_hint: Option<String>,
    pub(crate) result: Option<String>,
    pub(crate) usage: Option<SubagentNotificationUsage>,
    pub(crate) worktree: Option<SubagentNotificationWorktree>,
}

impl BackgroundTaskNotification {
    pub(crate) fn terminal(
        process_id: i32,
        call_id: String,
        command: &str,
        output_file: Option<String>,
        status: BackgroundTaskNotificationStatus,
        exit_code: Option<i32>,
    ) -> Self {
        let bounded_command = truncate_middle_chars(command.trim(), MAX_COMMAND_CHARS);
        let summary = match status {
            BackgroundTaskNotificationStatus::Completed => match exit_code {
                Some(code) => {
                    format!("Background command \"{bounded_command}\" completed (exit code {code})")
                }
                None => format!("Background command \"{bounded_command}\" completed"),
            },
            BackgroundTaskNotificationStatus::Failed => match exit_code {
                Some(code) => {
                    format!("Background command \"{bounded_command}\" failed with exit code {code}")
                }
                None => format!("Background command \"{bounded_command}\" failed"),
            },
            BackgroundTaskNotificationStatus::Killed => {
                format!("Background command \"{bounded_command}\" was stopped")
            }
        };
        Self {
            task_id: process_id.to_string(),
            call_id,
            command: bounded_command,
            output_file,
            status: Some(status),
            exit_code,
            summary: truncate_middle_chars(&summary, MAX_SUMMARY_CHARS),
            monitor_event: None,
            tail_preview: None,
            action_hint: None,
            result: None,
            usage: None,
            worktree: None,
        }
    }

    pub(crate) fn monitor_event(
        task_id: &str,
        call_id: &str,
        description: &str,
        line: &str,
        omitted: usize,
    ) -> Self {
        let command = truncate_middle_chars(description, MAX_COMMAND_CHARS);
        let mut summary = format!("Monitor event from {command}");
        if omitted > 0 {
            summary = format!("{summary} ({omitted} events omitted)");
        }
        let mut event = truncate_middle_chars(line, MAX_TAIL_PREVIEW_CHARS);
        event.retain(|ch| !ch.is_control() || ch == '\t');
        Self {
            task_id: truncate_middle_chars(task_id, 128),
            call_id: truncate_middle_chars(call_id, 128),
            command,
            output_file: None,
            status: None,
            exit_code: None,
            summary,
            monitor_event: Some(event),
            tail_preview: None,
            action_hint: None,
            result: None,
            usage: None,
            worktree: None,
        }
    }

    pub(crate) fn stalled_on_prompt(
        process_id: i32,
        call_id: String,
        command: &str,
        output_file: Option<String>,
        tail: &str,
        tty: bool,
    ) -> Self {
        let bounded_command = truncate_middle_chars(command.trim(), MAX_COMMAND_CHARS);
        let summary = format!(
            "Background command \"{bounded_command}\" appears to be waiting for interactive input"
        );
        let action_hint = if tty {
            "The command is likely blocked on an interactive prompt. Respond using `write_stdin` with the session ID, or interrupt it and re-run non-interactively."
        } else {
            "The command is likely blocked on an interactive prompt without a TTY. Interrupt it via `write_stdin` with Ctrl+C (\\u0003) and re-run with piped input or a non-interactive flag."
        };
        Self {
            task_id: process_id.to_string(),
            call_id,
            command: bounded_command,
            output_file,
            status: None,
            exit_code: None,
            summary: truncate_middle_chars(&summary, MAX_SUMMARY_CHARS),
            monitor_event: None,
            tail_preview: Some(truncate_middle_chars(
                tail.trim_end(),
                MAX_TAIL_PREVIEW_CHARS,
            )),
            action_hint: Some(action_hint.to_string()),
            result: None,
            usage: None,
            worktree: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn subagent(
        agent_id: String,
        call_id: String,
        description: &str,
        output_file: Option<String>,
        status: BackgroundTaskNotificationStatus,
        error: Option<&str>,
        final_message: Option<&str>,
        usage: Option<SubagentNotificationUsage>,
        worktree: Option<SubagentNotificationWorktree>,
    ) -> Self {
        let bounded_desc = truncate_middle_chars(description.trim(), MAX_COMMAND_CHARS);
        let summary = match status {
            BackgroundTaskNotificationStatus::Completed => {
                format!("Agent \"{bounded_desc}\" completed")
            }
            BackgroundTaskNotificationStatus::Failed => {
                let err = error
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Unknown error");
                format!("Agent \"{bounded_desc}\" failed: {err}")
            }
            BackgroundTaskNotificationStatus::Killed => {
                format!("Agent \"{bounded_desc}\" was stopped")
            }
        };
        let result = final_message
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|text| truncate_middle_chars(text, MAX_SUBAGENT_RESULT_CHARS));
        Self {
            task_id: agent_id,
            call_id,
            command: bounded_desc,
            output_file,
            status: Some(status),
            exit_code: None,
            summary: truncate_middle_chars(&summary, MAX_SUMMARY_CHARS),
            monitor_event: None,
            tail_preview: None,
            action_hint: None,
            result,
            usage,
            worktree,
        }
    }

    pub(crate) fn mcp_task(
        task_id: String,
        server: &str,
        tool: &str,
        output_file: Option<String>,
        status: BackgroundTaskNotificationStatus,
        error: Option<&str>,
        result_text: Option<&str>,
    ) -> Self {
        let label = format!("{server}/{tool}");
        let bounded_label = truncate_middle_chars(&label, MAX_COMMAND_CHARS);
        let summary = match status {
            BackgroundTaskNotificationStatus::Completed => {
                format!("Background MCP tool \"{bounded_label}\" completed")
            }
            BackgroundTaskNotificationStatus::Failed => {
                let err = error
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Unknown error");
                format!("Background MCP tool \"{bounded_label}\" failed: {err}")
            }
            BackgroundTaskNotificationStatus::Killed => {
                format!("Background MCP tool \"{bounded_label}\" was stopped")
            }
        };
        let result = result_text
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|text| truncate_middle_chars(text, MAX_SUBAGENT_RESULT_CHARS));
        Self {
            task_id: task_id.clone(),
            call_id: task_id,
            command: bounded_label,
            output_file,
            status: Some(status),
            exit_code: None,
            summary: truncate_middle_chars(&summary, MAX_SUMMARY_CHARS),
            monitor_event: None,
            tail_preview: None,
            action_hint: None,
            result,
            usage: None,
            worktree: None,
        }
    }
}

impl ContextualUserFragment for BackgroundTaskNotification {
    fn content_kind(&self) -> ContentItemKind {
        ContentItemKind("exec.background_task_notification".to_string())
    }

    fn role(&self) -> &'static str {
        "user"
    }

    fn markers(&self) -> (&'static str, &'static str) {
        Self::type_markers()
    }

    fn type_markers() -> (&'static str, &'static str) {
        ("<task-notification>", "</task-notification>")
    }

    fn body(&self) -> String {
        let mut lines = vec![
            "[SYSTEM NOTIFICATION - NOT USER INPUT]".to_string(),
            format!("<task-id>{}</task-id>", escape_xml(&self.task_id)),
            format!("<tool-use-id>{}</tool-use-id>", escape_xml(&self.call_id)),
        ];
        if let Some(output_file) = &self.output_file {
            lines.push(format!(
                "<output-file>{}</output-file>",
                escape_xml(output_file)
            ));
        }
        if let Some(status) = self.status {
            lines.push(format!("<status>{}</status>", status.as_str()));
        }
        if let Some(exit_code) = self.exit_code {
            lines.push(format!("<exit-code>{exit_code}</exit-code>"));
        }
        lines.push(format!("<summary>{}</summary>", escape_xml(&self.summary)));
        if let Some(event) = &self.monitor_event {
            lines.push(format!(
                "<monitor-event>{}</monitor-event>",
                escape_xml(event)
            ));
        }
        if let Some(result) = &self.result
            && !result.is_empty()
        {
            lines.push(format!("<result>{}</result>", escape_xml(result)));
        }
        if let Some(usage) = &self.usage {
            lines.push(format!(
                "<usage><total_tokens>{}</total_tokens><tool_uses>{}</tool_uses><duration_ms>{}</duration_ms></usage>",
                usage.total_tokens, usage.tool_uses, usage.duration_ms
            ));
        }
        if let Some(worktree) = &self.worktree {
            let branch_xml = worktree
                .branch
                .as_deref()
                .map(|branch| format!("<worktree_branch>{}</worktree_branch>", escape_xml(branch)))
                .unwrap_or_default();
            lines.push(format!(
                "<worktree><worktree_path>{}</worktree_path>{branch_xml}</worktree>",
                escape_xml(&worktree.path)
            ));
        }
        if let Some(tail) = &self.tail_preview
            && !tail.is_empty()
        {
            lines.push(format!(
                "<last-output>\n{}\n</last-output>",
                escape_xml(tail)
            ));
        }
        if let Some(hint) = &self.action_hint {
            lines.push(format!("<hint>{}</hint>", escape_xml(hint)));
        }
        format!("\n{}\n", lines.join("\n"))
    }
}

fn escape_xml(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
#[path = "../../test/context/background_task_notification_tests.rs"]
mod tests;
