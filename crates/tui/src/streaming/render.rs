//! Incremental markdown rendering for in-flight transcript streams.
//!
//! Completed top-level blocks are retained while the final block stays mutable, avoiding repeated
//! rendering of the stable prefix as newline-bearing deltas arrive.

use super::code_fence::OpenCodeFence;
use crate::history_cell::HistoryRenderMode;
use crate::history_cell::raw_lines_from_source;
use crate::inline_visualization::InlineVisualizationContext;
use crate::inline_visualization::contains_inline_visualization;
use crate::markdown::render_markdown_agent_with_links_cwd_and_visualizations;
use crate::markdown::render_streaming_markdown_agent_with_links_and_cwd;
use crate::render::highlight::syntax_theme_revision;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::terminal_hyperlinks::plain_hyperlink_lines;
use ratatui::text::Line;
use std::path::Path;

pub(super) struct LivePreviewOptions<'a> {
    pub(super) start_index: usize,
    pub(super) full_source: &'a str,
    pub(super) uncommitted_source: &'a str,
    pub(super) width: Option<usize>,
    pub(super) cwd: &'a Path,
    pub(super) render_mode: HistoryRenderMode,
    pub(super) inline_visualization_context: Option<&'a InlineVisualizationContext>,
}

/// Incremental render state split at source and rendered-line boundaries.
///
/// The prefix before both boundaries is immutable; only the final top-level Markdown block is
/// re-rendered as committed source arrives.
pub(super) struct StreamingRender {
    pub(super) lines: Vec<HyperlinkLine>,
    /// Source prefix containing only completed top-level markdown blocks.
    stable_source_len: usize,
    /// Rendered-line boundary corresponding to `stable_source_len`.
    stable_rendered_len: usize,
    /// Reference-style link definitions can affect any earlier or later markdown block.
    has_reference_link_definition: bool,
    /// Inline visualization directives require source-wide rewriting once one is committed.
    has_inline_visualization_directive: bool,
    /// Parser state for a directly appendable, open top-level code fence.
    open_code_fence: Option<OpenCodeFence>,
}

impl StreamingRender {
    pub(super) fn new() -> Self {
        Self {
            lines: Vec::with_capacity(64),
            stable_source_len: 0,
            stable_rendered_len: 0,
            has_reference_link_definition: false,
            has_inline_visualization_directive: false,
            open_code_fence: None,
        }
    }

    pub(super) fn clear(&mut self) {
        self.lines.clear();
        self.stable_source_len = 0;
        self.stable_rendered_len = 0;
        self.has_reference_link_definition = false;
        self.has_inline_visualization_directive = false;
        self.open_code_fence = None;
    }

    /// Re-render the full source and reset both stable-prefix boundaries.
    ///
    /// This is used when width or render mode changes, and whenever source-wide rendering state
    /// makes retaining previously rendered blocks unsafe.
    pub(super) fn recompute(
        &mut self,
        source: &str,
        width: Option<usize>,
        cwd: &Path,
        render_mode: HistoryRenderMode,
        inline_visualization_context: Option<&InlineVisualizationContext>,
    ) {
        self.open_code_fence = None;
        self.has_inline_visualization_directive = contains_inline_visualization(source);
        self.lines = match (render_mode, inline_visualization_context) {
            (HistoryRenderMode::Rich, None) if !self.has_inline_visualization_directive => {
                let rendered =
                    render_streaming_markdown_agent_with_links_and_cwd(source, width, Some(cwd));
                self.has_reference_link_definition = rendered.has_reference_link_definition;
                rendered.lines
            }
            _ => {
                self.has_reference_link_definition = false;
                render_source(
                    source,
                    width,
                    cwd,
                    render_mode,
                    inline_visualization_context,
                )
            }
        };
        self.stable_source_len = 0;
        self.stable_rendered_len = 0;
    }

    /// Append newly committed source while retaining only the final markdown block as mutable.
    ///
    /// The final top-level block can still change meaning when another line arrives (for example,
    /// list tightness, a setext heading, a fenced block, or a table). Earlier top-level blocks are
    /// rendered once and retained. Reference-style link definitions and inline visualization
    /// rewriting fall back to a full render because they can affect source-wide rendering state.
    pub(super) fn append(
        &mut self,
        raw_source: &str,
        committed_source: &str,
        width: Option<usize>,
        cwd: &Path,
        render_mode: HistoryRenderMode,
        inline_visualization_context: Option<&InlineVisualizationContext>,
    ) {
        if render_mode == HistoryRenderMode::Raw {
            self.lines
                .extend(plain_hyperlink_lines(raw_lines_from_source(
                    committed_source,
                )));
            return;
        }

        self.has_inline_visualization_directive |= contains_inline_visualization(committed_source);
        if self.has_inline_visualization_directive {
            self.recompute(
                raw_source,
                width,
                cwd,
                render_mode,
                inline_visualization_context,
            );
            return;
        }

        if self.has_reference_link_definition {
            self.recompute(
                raw_source,
                width,
                cwd,
                render_mode,
                inline_visualization_context,
            );
            return;
        }

        if let Some(fence) = self.open_code_fence.take()
            && let Some((fence, lines)) = fence.append(raw_source, committed_source)
        {
            self.lines.extend(lines);
            self.open_code_fence = Some(fence);
            return;
        }

        let pending_source = &raw_source[self.stable_source_len..];
        let theme_revision = syntax_theme_revision();
        let pending =
            render_streaming_markdown_agent_with_links_and_cwd(pending_source, width, Some(cwd));
        if pending.has_reference_link_definition {
            self.has_reference_link_definition = true;
            self.recompute(
                raw_source,
                width,
                cwd,
                render_mode,
                inline_visualization_context,
            );
            return;
        }

        let final_block_start = pending.last_top_level_block_start.unwrap_or(/*default*/ 0);
        self.open_code_fence = OpenCodeFence::detect(
            &pending_source[final_block_start..],
            raw_source.len(),
            theme_revision,
        );

        let mut newly_stable_rendered_len = None;
        if let Some(boundary) = pending.last_top_level_block_start {
            let newly_stable_source = &pending_source[..boundary];
            let newly_stable = render_source(
                newly_stable_source,
                width,
                cwd,
                render_mode,
                inline_visualization_context,
            );
            self.stable_source_len += boundary;
            newly_stable_rendered_len = Some(newly_stable.len());
        }

        self.lines.truncate(self.stable_rendered_len);
        if !self.lines.is_empty()
            && (!pending.lines.is_empty() || !pending_source.trim().is_empty())
            && !pending.first_top_level_block_is_html
        {
            self.lines.push(HyperlinkLine::new(Line::default()));
        }
        let pending_render_start = self.lines.len();
        self.lines.extend(pending.lines);
        if let Some(newly_stable_rendered_len) = newly_stable_rendered_len {
            self.stable_rendered_len = pending_render_start + newly_stable_rendered_len;
        }
    }

    /// Render a live preview from `start_index` onward, including any trailing uncommitted line.
    ///
    /// Reuses the completed top-level block prefix (`stable_source_len` / `stable_rendered_len`)
    /// so token-by-token deltas only re-render the final mutable markdown block.
    pub(super) fn preview_lines_from(&self, opts: LivePreviewOptions<'_>) -> Vec<HyperlinkLine> {
        let LivePreviewOptions {
            start_index,
            full_source,
            uncommitted_source,
            width,
            cwd,
            render_mode,
            inline_visualization_context,
        } = opts;
        if uncommitted_source.is_empty() {
            return self.lines[start_index.min(self.lines.len())..].to_vec();
        }

        if render_mode == HistoryRenderMode::Raw {
            let mut out = self.lines[start_index.min(self.lines.len())..].to_vec();
            out.extend(plain_hyperlink_lines(raw_lines_from_source(
                uncommitted_source,
            )));
            return out;
        }

        if self.has_inline_visualization_directive
            || self.has_reference_link_definition
            || contains_inline_visualization(uncommitted_source)
        {
            let rendered = render_source(
                full_source,
                width,
                cwd,
                render_mode,
                inline_visualization_context,
            );
            return rendered[start_index.min(rendered.len())..].to_vec();
        }

        if let Some(fence) = &self.open_code_fence
            && let Some(line) = fence.preview_uncommitted_line(uncommitted_source)
        {
            let mut out = self.lines[start_index.min(self.lines.len())..].to_vec();
            out.push(line);
            return out;
        }

        let pending_source = &full_source[self.stable_source_len..];
        let pending =
            render_streaming_markdown_agent_with_links_and_cwd(pending_source, width, Some(cwd));
        if pending.has_reference_link_definition {
            let rendered = render_source(
                full_source,
                width,
                cwd,
                render_mode,
                inline_visualization_context,
            );
            return rendered[start_index.min(rendered.len())..].to_vec();
        }

        let mut full_preview: Vec<HyperlinkLine> = Vec::new();
        let stable_len = self.stable_rendered_len.min(self.lines.len());
        if start_index < stable_len {
            full_preview.extend_from_slice(&self.lines[start_index..stable_len]);
        }
        let mut cursor = stable_len;
        if stable_len > 0
            && (!pending.lines.is_empty() || !pending_source.trim().is_empty())
            && !pending.first_top_level_block_is_html
        {
            if cursor >= start_index {
                full_preview.push(HyperlinkLine::new(Line::default()));
            }
            cursor += 1;
        }
        let skip_pending = start_index.saturating_sub(cursor);
        if skip_pending < pending.lines.len() {
            full_preview.extend_from_slice(&pending.lines[skip_pending..]);
        }
        full_preview
    }
}

pub(super) fn render_source(
    source: &str,
    width: Option<usize>,
    cwd: &Path,
    render_mode: HistoryRenderMode,
    inline_visualization_context: Option<&InlineVisualizationContext>,
) -> Vec<HyperlinkLine> {
    match render_mode {
        HistoryRenderMode::Rich | HistoryRenderMode::Transcript => {
            render_markdown_agent_with_links_cwd_and_visualizations(
                source,
                width,
                Some(cwd),
                inline_visualization_context,
            )
        }
        HistoryRenderMode::Raw => plain_hyperlink_lines(raw_lines_from_source(source)),
    }
}
