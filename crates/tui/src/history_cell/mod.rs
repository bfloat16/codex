//! Transcript/history cells for the Codex TUI.
//!
//! A `HistoryCell` is the unit of display in the conversation UI, representing both committed
//! transcript entries and, transiently, an in-flight active cell that can mutate in place while
//! streaming.
//!
//! The expanded conversation (`Ctrl+T`) appends a cached live tail derived from the active cell, and
//! that cached tail is refreshed based on an active-cell cache key. Cells that change based on
//! elapsed time expose `transcript_animation_tick()`, and code that mutates the active cell in place
//! bumps the active-cell revision tracked by `ChatWidget`, so the cache key changes whenever the
//! rendered transcript output can change.

use crate::diff_model::FileChange;
use crate::diff_render::create_file_diff_summary;
use crate::diff_render::display_path_for;
use crate::exec_cell::CommandOutput;
use crate::exec_cell::OutputLinesParams;
use crate::exec_cell::TOOL_CALL_MAX_LINES;
use crate::exec_cell::output_lines;
use crate::exec_command::relativize_to_home;
use crate::exec_command::strip_bash_lc_and_escape;
use crate::legacy_core::config::Config;
use crate::live_wrap::take_prefix_by_width;
use crate::markdown::append_markdown;
use crate::motion::MotionMode;
use crate::motion::ReducedMotionIndicator;
use crate::motion::activity_indicator;
use crate::render::line_utils::line_to_static;
use crate::render::line_utils::prefix_lines;
use crate::render::line_utils::push_owned_lines;
use crate::render::renderable::Renderable;
use crate::session_state::ThreadSessionState;
use crate::style::proposed_plan_style;
use crate::style::user_message_style;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::terminal_hyperlinks::HyperlinkParagraph;
use crate::terminal_hyperlinks::plain_hyperlink_lines;
use crate::terminal_hyperlinks::prefix_hyperlink_lines;
use crate::terminal_hyperlinks::visible_lines;
use crate::text_formatting::format_and_truncate_tool_result;
use crate::text_formatting::truncate_text;
use crate::tooltips;
use crate::ui_consts::LIVE_PREFIX_COLS;
use crate::wrapping::RtOptions;
use crate::wrapping::adaptive_wrap_line;
use crate::wrapping::adaptive_wrap_lines;
use codex_app_server_protocol::AskForApproval;
use codex_app_server_protocol::McpAuthStatus;
use codex_app_server_protocol::McpServerStatus;
use codex_app_server_protocol::McpServerStatusDetail;
use codex_app_server_protocol::ToolRequestUserInputAnswer;
use codex_app_server_protocol::ToolRequestUserInputQuestion;
use codex_app_server_protocol::WebSearchAction;
use codex_otel::RuntimeMetricsSummary;
use codex_protocol::account::PlanType;
use codex_protocol::approvals::ExecPolicyAmendment;
use codex_protocol::approvals::NetworkPolicyAmendment;
use codex_protocol::models::ManagedFileSystemPermissions;
use codex_protocol::models::PermissionProfile;
use codex_protocol::models::local_image_label_text;
use codex_protocol::openai_models::ReasoningEffort as ReasoningEffortConfig;
use codex_protocol::permissions::NetworkSandboxPolicy;
use codex_protocol::plan_tool::PlanItemArg;
use codex_protocol::plan_tool::StepStatus;
use codex_protocol::plan_tool::UpdatePlanArgs;
use codex_protocol::user_input::TextElement;
use codex_utils_absolute_path::AbsolutePathBuf;
use ratatui::prelude::*;
use ratatui::style::Color;
use ratatui::style::Modifier;
use ratatui::style::Style;
use ratatui::style::Styled;
use ratatui::style::Stylize;
use ratatui::widgets::Clear;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Wrap;
use std::any::Any;
use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use unicode_segmentation::UnicodeSegmentation;
use url::Url;

const RAW_DIFF_SUMMARY_WIDTH: usize = 10_000;
const RAW_TOOL_OUTPUT_WIDTH: usize = 10_000;

mod approvals;
mod base;
mod hook_cell;
mod image;
mod live_tool;
mod markdown_render_cache;
mod mcp;
mod messages;
mod notices;
mod patches;
mod plans;
mod reasoning;
mod request_user_input;
mod search;
mod separators;
mod session;
mod startup_warnings;
mod subagent;

pub(crate) use approvals::*;
pub(crate) use base::*;
pub(crate) use hook_cell::HookCell;
pub(crate) use hook_cell::new_active_hook_cell;
pub(crate) use hook_cell::new_completed_hook_cell;
pub(crate) use image::*;
pub(crate) use live_tool::LiveToolCell;
pub(crate) use live_tool::TOOL_COMPLETION_RETENTION;
pub(crate) use live_tool::ToolPreview;
pub(crate) use live_tool::ToolRenderState;
pub(crate) use mcp::*;
pub(crate) use messages::*;
pub(crate) use notices::*;
pub(crate) use patches::*;
pub(crate) use plans::*;
pub(crate) use reasoning::ReasoningCell;
pub(crate) use request_user_input::*;
pub(crate) use search::*;
pub(crate) use separators::*;
pub(crate) use session::*;
pub(crate) use startup_warnings::StartupWarningsCell;
pub(crate) use subagent::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum HistoryRenderMode {
    Rich,
    Raw,
    Transcript,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct ToolActivity {
    pub(crate) thought: bool,
    /// Kept separate from presence: older recordings may lack timing metadata.
    pub(crate) thought_duration: Option<Duration>,
    pub(crate) call_count: usize,
    pub(crate) read_files: usize,
    pub(crate) searches: usize,
    pub(crate) web_searches: usize,
    pub(crate) viewed_images: usize,
    pub(crate) generated_images: usize,
    pub(crate) listed_directories: usize,
    pub(crate) shell_commands: usize,
    pub(crate) mcp_calls: usize,
    pub(crate) subagents: usize,
    pub(crate) failed: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FileChangeDisplayLines {
    pub(crate) lines: Arc<[HyperlinkLine]>,
    pub(crate) heading_rows: usize,
}

impl ToolActivity {
    pub(crate) fn merge(&mut self, other: Self) {
        self.thought |= other.thought;
        if let Some(elapsed) = other.thought_duration {
            self.thought_duration = Some(
                self.thought_duration
                    .unwrap_or_default()
                    .saturating_add(elapsed),
            );
        }
        self.call_count = self.call_count.saturating_add(other.call_count);
        self.read_files = self.read_files.saturating_add(other.read_files);
        self.searches = self.searches.saturating_add(other.searches);
        self.web_searches = self.web_searches.saturating_add(other.web_searches);
        self.viewed_images = self.viewed_images.saturating_add(other.viewed_images);
        self.generated_images = self.generated_images.saturating_add(other.generated_images);
        self.listed_directories = self
            .listed_directories
            .saturating_add(other.listed_directories);
        self.shell_commands = self.shell_commands.saturating_add(other.shell_commands);
        self.mcp_calls = self.mcp_calls.saturating_add(other.mcp_calls);
        self.subagents = self.subagents.saturating_add(other.subagents);
        self.failed = self.failed.saturating_add(other.failed);
    }
}

pub(crate) fn raw_lines_from_source(source: &str) -> Vec<Line<'static>> {
    if source.is_empty() {
        return Vec::new();
    }

    let mut parts = source.split('\n').collect::<Vec<_>>();
    if source.ends_with('\n') {
        parts.pop();
    }

    parts
        .into_iter()
        .map(|line| Line::from(line.to_string()))
        .collect()
}

pub(crate) fn plain_lines(lines: impl IntoIterator<Item = Line<'static>>) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .map(|line| {
            let text = line
                .spans
                .into_iter()
                .map(|span| span.content.into_owned())
                .collect::<String>();
            Line::from(text)
        })
        .collect()
}

/// A single renderable unit of conversation history.
///
/// Each cell produces logical `Line`s and reports how many viewport
/// rows those lines occupy at a given terminal width. The default
/// height implementations use `Paragraph::wrap` to account for lines
/// that overflow the viewport width (e.g. long URLs that are kept
/// intact by adaptive wrapping). Concrete types only need to override
/// heights when they apply additional layout logic beyond what
/// `Paragraph::line_count` captures.
pub(crate) trait HistoryCell: std::fmt::Debug + Send + Sync + Any {
    /// Returns the logical lines for the main chat viewport.
    fn display_lines(&self, width: u16) -> Vec<Line<'static>>;

    /// Returns a base style that rich application-owned renderers apply across the full cell.
    ///
    /// Cells with block backgrounds use this to fill blank padding and the unused width after
    /// their content. Raw renderers intentionally ignore this style.
    fn rich_block_style(&self) -> Option<Style> {
        None
    }

    /// Returns copy-friendly plain logical lines for raw scrollback mode.
    fn raw_lines(&self) -> Vec<Line<'static>>;

    /// Returns aggregateable tool activity for the owned full-screen transcript.
    fn tool_activity(&self) -> Option<ToolActivity> {
        None
    }

    /// Returns concise activity rows for an active collapsed tool group.
    ///
    /// These rows describe actions rather than output; `tool_group_previews` attaches the
    /// per-command state used to select live and recently completed rows.
    fn tool_group_preview_lines(&self) -> Vec<Line<'static>> {
        self.raw_lines().into_iter().take(1).collect()
    }

    /// Per-command state for collapsed previews; historical completions have no live deadline.
    fn tool_group_previews(&self) -> Vec<ToolPreview> {
        self.tool_group_preview_lines()
            .into_iter()
            .map(|line| ToolPreview {
                line,
                running: self.tool_group_preview_is_active(),
                completed_at: None,
            })
            .collect()
    }

    /// Returns whether this entry contains any running work.
    fn tool_group_preview_is_active(&self) -> bool {
        false
    }

    /// Returns invalidation metadata without constructing any rendered tool output.
    fn tool_render_state(&self, _now: Instant) -> ToolRenderState {
        ToolRenderState {
            running: self.tool_group_preview_is_active(),
            ..ToolRenderState::default()
        }
    }

    /// Returns cached, physically wrapped rows for an interactive file-change cell.
    fn file_change_display_lines(&self, _width: u16) -> Option<FileChangeDisplayLines> {
        None
    }

    fn is_file_change(&self) -> bool {
        false
    }

    /// Returns the detailed representation used when an owned-screen tool group is expanded.
    fn tool_group_detail_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        self.transcript_hyperlink_lines(width)
    }

    /// Returns rich visible lines plus terminal hyperlink metadata.
    fn display_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        plain_hyperlink_lines(self.display_lines(width))
    }

    fn display_lines_for_mode(&self, width: u16, mode: HistoryRenderMode) -> Vec<Line<'static>> {
        match mode {
            HistoryRenderMode::Rich => visible_lines(self.display_hyperlink_lines(width)),
            HistoryRenderMode::Raw => self.raw_lines(),
            HistoryRenderMode::Transcript => visible_lines(self.transcript_hyperlink_lines(width)),
        }
    }

    fn display_hyperlink_lines_for_mode(
        &self,
        width: u16,
        mode: HistoryRenderMode,
    ) -> Vec<HyperlinkLine> {
        match mode {
            HistoryRenderMode::Rich => self.display_hyperlink_lines(width),
            HistoryRenderMode::Raw => plain_hyperlink_lines(self.raw_lines()),
            HistoryRenderMode::Transcript => self.transcript_hyperlink_lines(width),
        }
    }

    /// Returns the number of viewport rows needed to render this cell.
    ///
    /// The default delegates to `Paragraph::line_count` with
    /// `Wrap { trim: false }`, which measures the actual row count after
    /// ratatui's viewport-level character wrapping. This is critical
    /// for lines containing URL-like tokens that are wider than the
    /// terminal — the logical line count would undercount.
    fn desired_height(&self, width: u16) -> u16 {
        self.desired_height_for_mode(width, HistoryRenderMode::Rich)
    }

    fn desired_height_for_mode(&self, width: u16, mode: HistoryRenderMode) -> u16 {
        Paragraph::new(Text::from(self.display_lines_for_mode(width, mode)))
            .wrap(Wrap { trim: false })
            .line_count(width)
            .try_into()
            .unwrap_or(0)
    }

    /// Returns lines for the expanded conversation (`Ctrl+T`).
    ///
    /// Defaults to `display_lines`. Override when the transcript
    /// representation differs (e.g. `ExecCell` shows all calls with
    /// `$`-prefixed commands and exit status).
    fn transcript_lines(&self, width: u16) -> Vec<Line<'static>> {
        self.display_lines(width)
    }

    /// Returns expanded conversation lines plus terminal hyperlink metadata.
    ///
    /// Defaults to the plain transcript representation because some cells render different
    /// display and transcript content. Rich cells whose transcript mirrors their display should
    /// delegate to `display_hyperlink_lines`.
    fn transcript_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        plain_hyperlink_lines(self.transcript_lines(width))
    }

    /// Whether the transcript height remains valid across later overlay renders.
    ///
    /// Cells backed by external state should return `false` so the pager remeasures them before
    /// rendering instead of reusing a height that may now clip their content.
    fn has_stable_transcript_height(&self) -> bool {
        true
    }

    fn is_stream_continuation(&self) -> bool {
        false
    }

    /// Returns a coarse "animation tick" when transcript output is time-dependent.
    ///
    /// The expanded conversation caches the rendered output of the in-flight active cell, so cells
    /// that include time-based UI (spinner, shimmer, etc.) should return a tick that changes over
    /// time to signal that the cached tail should be recomputed. Returning `None` means the
    /// transcript lines are stable, while returning `Some(tick)` during an in-flight animation
    /// allows the overlay to keep up with the main viewport.
    ///
    /// If a cell uses time-based visuals but always returns `None`, `Ctrl+T` can appear "frozen" on
    /// the first rendered frame even though the main viewport is animating.
    fn transcript_animation_tick(&self) -> Option<u64> {
        None
    }
}

impl Renderable for Box<dyn HistoryCell> {
    fn render(&self, area: Rect, buf: &mut Buffer) {
        let hyperlink_lines = self.display_hyperlink_lines(area.width);
        let paragraph = HyperlinkParagraph::new(&hyperlink_lines, Style::default());
        let y = if area.height == 0 {
            0
        } else {
            let overflow = paragraph
                .line_count(area.width)
                .saturating_sub(usize::from(area.height));
            u16::try_from(overflow).unwrap_or(u16::MAX)
        };
        // Active-cell content can reflow dramatically during resize/stream updates. Clear the
        // entire draw area first so stale glyphs from previous frames never linger.
        Clear.render(area, buf);
        paragraph.scroll(y).render(area, buf);
    }
    fn desired_height(&self, width: u16) -> u16 {
        HistoryCell::desired_height(self.as_ref(), width)
    }
}

impl dyn HistoryCell {
    pub(crate) fn as_any(&self) -> &dyn Any {
        self
    }

    pub(crate) fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}
