//! Collapsible adjacent-tool projection for the owned full-screen transcript.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::style::Style;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Clear;
use ratatui::widgets::Widget;

use super::ConversationViewport;
use crate::chatwidget::ActiveToolDisplay;
use crate::chatwidget::ActiveToolGroupState;
use crate::history_cell::HistoryCell;
use crate::history_cell::HistoryRenderMode;
use crate::history_cell::ToolActivity;
use crate::line_truncation::truncate_line_with_ellipsis_if_overflow;
use crate::motion::MotionMode;
use crate::motion::ReducedMotionIndicator;
use crate::motion::activity_indicator;
use crate::render::renderable::Renderable;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::terminal_hyperlinks::HyperlinkParagraph;
use crate::terminal_hyperlinks::plain_hyperlink_lines;
use crate::terminal_hyperlinks::remap_wrapped_line;
use crate::wrapping::RtOptions;
use crate::wrapping::adaptive_wrap_lines;
use crate::wrapping::word_wrap_line;

const MIN_GROUPED_TOOL_CALLS: usize = 1;
const SUMMARY_TEXT_ALPHA: f32 = 0.68;
const HOVERED_SUMMARY_TEXT_ALPHA: f32 = 0.86;

#[derive(Clone, Copy, Default)]
struct ToolGroupTail<'a> {
    tool: Option<&'a ActiveToolDisplay>,
    state: ActiveToolGroupState,
}

#[derive(Clone, Copy)]
struct CellRangeRenderState<'a> {
    hovered_tool_group: Option<usize>,
    expanded_tool_group: Option<usize>,
    hovered_file_change: Option<usize>,
    expanded_file_changes: &'a BTreeSet<usize>,
    tail: ToolGroupTail<'a>,
}

impl ConversationViewport {
    pub(super) fn tool_run_start(&self, end: usize) -> usize {
        let mut start = end;
        while self.render_mode == HistoryRenderMode::Rich
            && start > 0
            && self.cells[start - 1].tool_activity().is_some()
        {
            start -= 1;
        }
        start
    }

    pub(super) fn tool_run_end(&self, start: usize) -> usize {
        let mut end = start;
        while self.render_mode == HistoryRenderMode::Rich
            && end < self.cells.len()
            && self.cells[end].tool_activity().is_some()
        {
            end += 1;
        }
        end
    }

    pub(super) fn refresh_running_tool_groups(&mut self, width: u16) {
        let now = Instant::now();
        let mut groups = BTreeSet::new();
        let mut group_start = 0;
        let mut group_end = 0;
        for (index, cell) in self.cells.iter().enumerate() {
            let state = cell.tool_render_state(now);
            let changed = self.tool_render_states.get(index) != Some(&state);
            if index < self.tool_render_states.len() {
                self.tool_render_states[index] = state;
            } else {
                self.tool_render_states.push(state);
            }
            // Visit each affected group once, even if it has hundreds of shared entries.
            if index < group_end {
                if changed {
                    groups.insert(group_start);
                }
                continue;
            }
            if changed || state.running {
                if let Some(range) = self.tool_group_at(index) {
                    group_start = range.start;
                    group_end = range.end;
                    // Collapsed previews and the activity indicator need periodic refreshes.
                    // Expanded details only need rebuilding when a cell changes.
                    if self.expanded_tool_group != Some(range.start) || changed {
                        groups.insert(range.start);
                    }
                } else {
                    self.content.replace_range(
                        index,
                        /*remove_count*/ 1,
                        vec![Self::cell_renderable(
                            cell.clone(),
                            self.render_mode,
                            Self::has_prior_cells(&self.cells[..index], self.render_mode),
                            /*hovered_file_change*/ false,
                            /*expanded_file_change*/ false,
                        )],
                        width,
                    );
                }
            }
        }
        let live_expiry = self
            .live_display
            .iter()
            .filter_map(|display| display.tool.as_ref())
            .flat_map(|tool| &tool.previews)
            .filter_map(|preview| preview.completed_at)
            .map(|at| at + crate::history_cell::TOOL_COMPLETION_RETENTION)
            .filter(|at| *at > now)
            .min();
        if self.live_preview_expiry != live_expiry {
            self.live_preview_expiry = live_expiry;
            if let Some(index) = self.synthetic_live_tool_group_index() {
                groups.insert(index);
            } else if self.trailing_cells_form_tool_group() {
                groups.insert(self.cells.len() - 1);
            }
        }
        self.refresh_tool_groups(groups, width);
    }

    pub(crate) fn tool_refresh_delay(&self) -> Option<Duration> {
        let now = Instant::now();
        let running = self.tool_render_states.iter().any(|state| state.running)
            || self
                .live_display
                .iter()
                .filter_map(|display| display.tool.as_ref())
                .any(|tool| tool.previews.iter().any(|preview| preview.running));
        if running {
            return Some(Duration::from_millis(/*millis*/ 50));
        }
        self.tool_render_states
            .iter()
            .filter_map(|state| state.next_expiry)
            .chain(self.live_preview_expiry)
            .chain(
                self.live_display
                    .as_ref()
                    .and_then(|d| d.tool.as_ref())
                    .and_then(|tool| tool.reasoning.as_ref())
                    .map(|_| now + Duration::from_secs(/*secs*/ 1)),
            )
            .min()
            .map(|at| at.saturating_duration_since(now))
    }

    pub(super) fn render_cell_range(&self, range: Range<usize>) -> Vec<Box<dyn Renderable>> {
        let tail = (range.end == self.cells.len()).then_some(ToolGroupTail {
            tool: self
                .live_display
                .as_ref()
                .and_then(|display| display.tool.as_ref()),
            state: self.live_tool_group_state,
        });
        Self::render_cell_range_with_tail(
            &self.cells,
            self.render_mode,
            range,
            CellRangeRenderState {
                hovered_tool_group: self.hovered_tool_group,
                expanded_tool_group: self.expanded_tool_group,
                hovered_file_change: self.hovered_file_change,
                expanded_file_changes: &self.expanded_file_changes,
                tail: tail.unwrap_or_default(),
            },
        )
    }

    pub(super) fn render_cell_range_from(
        cells: &[Arc<dyn HistoryCell>],
        render_mode: HistoryRenderMode,
        range: Range<usize>,
        hovered_tool_group: Option<usize>,
        expanded_tool_group: Option<usize>,
        hovered_file_change: Option<usize>,
        expanded_file_changes: &BTreeSet<usize>,
    ) -> Vec<Box<dyn Renderable>> {
        Self::render_cell_range_with_tail(
            cells,
            render_mode,
            range,
            CellRangeRenderState {
                hovered_tool_group,
                expanded_tool_group,
                hovered_file_change,
                expanded_file_changes,
                tail: ToolGroupTail::default(),
            },
        )
    }

    fn render_cell_range_with_tail(
        cells: &[Arc<dyn HistoryCell>],
        render_mode: HistoryRenderMode,
        range: Range<usize>,
        state: CellRangeRenderState<'_>,
    ) -> Vec<Box<dyn Renderable>> {
        let mut renderables = Vec::with_capacity(range.len());
        let mut index = range.start;
        while index < range.end {
            if render_mode == HistoryRenderMode::Rich
                && let Some(activity) = cells[index].tool_activity()
            {
                let start = index;
                let mut merged = activity;
                index += 1;
                while index < range.end
                    && let Some(activity) = cells[index].tool_activity()
                {
                    merged.merge(activity);
                    index += 1;
                }
                let live_tool = (index == cells.len()).then_some(state.tail.tool).flatten();
                if let Some(live_tool) = live_tool {
                    merged.merge(live_tool.activity);
                }
                if merged.thought || merged.call_count >= MIN_GROUPED_TOOL_CALLS {
                    let running = cells[start..index]
                        .iter()
                        .any(|cell| cell.tool_group_preview_is_active())
                        || live_tool.is_some_and(|tool| {
                            tool.previews.iter().any(|preview| preview.running)
                        });
                    renderables.push(Box::new(ToolActivityGroupRenderable {
                        cells: cells[start..index].to_vec(),
                        live_tool: live_tool.cloned(),
                        activity: merged,
                        running,
                        show_previews: running
                            || (index == cells.len() && state.tail.state.accepting_content),
                        active_started_at: state.tail.state.started_at,
                        animations_enabled: state.tail.state.animations_enabled,
                        hovered: state.hovered_tool_group == Some(start),
                        expanded: state.expanded_tool_group == Some(start),
                        top_padding: Self::tool_group_top_padding(cells, start),
                        layout: RefCell::new(None),
                    }) as Box<dyn Renderable>);
                    renderables.extend(
                        std::iter::repeat_with(|| Box::new(()) as Box<dyn Renderable>)
                            .take(index.saturating_sub(start).saturating_sub(1)),
                    );
                    continue;
                }
                for (cell_index, cell) in cells.iter().enumerate().take(index).skip(start) {
                    renderables.push(Self::cell_renderable(
                        cell.clone(),
                        render_mode,
                        /*has_prior_cells*/ cell_index > 0,
                        /*hovered_file_change*/
                        state.hovered_file_change == Some(cell_index),
                        /*expanded_file_change*/
                        state.expanded_file_changes.contains(&cell_index),
                    ));
                }
                continue;
            }

            renderables.push(Self::cell_renderable(
                cells[index].clone(),
                render_mode,
                Self::has_prior_cells(&cells[..index], render_mode),
                /*hovered_file_change*/ state.hovered_file_change == Some(index),
                /*expanded_file_change*/ state.expanded_file_changes.contains(&index),
            ));
            index += 1;
        }
        renderables
    }

    pub(super) fn tool_group_at(&self, index: usize) -> Option<Range<usize>> {
        if self.render_mode != HistoryRenderMode::Rich
            || index >= self.cells.len()
            || self.cells[index].tool_activity().is_none()
        {
            return None;
        }
        let start = self.tool_run_start(index);
        let end = self.tool_run_end(index + 1);
        let mut activity = ToolActivity::default();
        for cell in &self.cells[start..end] {
            activity.merge(cell.tool_activity()?);
        }
        (activity.thought || activity.call_count >= MIN_GROUPED_TOOL_CALLS).then_some(start..end)
    }

    pub(super) fn trailing_cells_form_tool_group(&self) -> bool {
        self.render_mode == HistoryRenderMode::Rich
            && self
                .cells
                .last()
                .is_some_and(|cell| cell.tool_activity().is_some())
    }

    pub(super) fn synthetic_live_tool_group_index(&self) -> Option<usize> {
        (self.render_mode == HistoryRenderMode::Rich
            && self
                .live_display
                .as_ref()
                .and_then(|display| display.tool.as_ref())
                .is_some()
            && !self.trailing_cells_form_tool_group())
        .then_some(self.cells.len())
    }

    pub(super) fn synthetic_live_tool_group_top_padding(&self) -> u16 {
        u16::from(
            !self.cells.is_empty()
                && self
                    .live_display
                    .as_ref()
                    .and_then(|display| display.tool.as_ref())
                    .is_some_and(|tool| !tool.is_stream_continuation),
        )
    }

    pub(super) fn synthetic_live_tool_group_renderable(&self) -> Option<Box<dyn Renderable>> {
        let display = self.live_display.as_ref()?;
        let tool = display.tool.as_ref()?.clone();
        let start = self.cells.len();
        let running = tool.previews.iter().any(|preview| preview.running);
        Some(Box::new(ToolActivityGroupRenderable {
            cells: Vec::new(),
            activity: tool.activity,
            live_tool: Some(tool),
            running,
            show_previews: running || self.live_tool_group_state.accepting_content,
            active_started_at: self.live_tool_group_state.started_at,
            animations_enabled: self.live_tool_group_state.animations_enabled,
            hovered: self.hovered_tool_group == Some(start),
            expanded: self.expanded_tool_group == Some(start),
            top_padding: self.synthetic_live_tool_group_top_padding(),
            layout: RefCell::new(None),
        }))
    }

    /// Refresh the newest committed tool group even when a later non-tool cell ended it.
    pub(super) fn refresh_latest_tool_group(&mut self, width: u16) {
        let Some(last) = self
            .cells
            .iter()
            .rposition(|cell| cell.tool_activity().is_some())
        else {
            return;
        };
        let Some(range) = self.tool_group_at(last) else {
            return;
        };
        let renderables = self.render_cell_range(range.clone());
        self.content
            .replace_range(range.start, range.len(), renderables, width);
    }

    pub(super) fn tool_group_top_padding(cells: &[Arc<dyn HistoryCell>], start: usize) -> u16 {
        u16::from(start > 0 && !cells[start].is_stream_continuation())
    }

    pub(super) fn set_hovered_tool_group(&mut self, next: Option<usize>, width: u16) -> bool {
        if self.hovered_tool_group == next {
            return false;
        }
        let previous = self.hovered_tool_group;
        self.hovered_tool_group = next;
        self.refresh_tool_groups([previous, next].into_iter().flatten(), width);
        true
    }

    pub(super) fn refresh_tool_groups(
        &mut self,
        starts: impl IntoIterator<Item = usize>,
        width: u16,
    ) {
        let mut starts = starts.into_iter().collect::<Vec<_>>();
        starts.sort_unstable();
        starts.dedup();
        for start in starts.into_iter().rev() {
            if self.synthetic_live_tool_group_index() == Some(start) {
                if let Some(renderable) = self.synthetic_live_tool_group_renderable() {
                    self.content
                        .replace_range(start, 1, vec![renderable], width);
                }
                continue;
            }
            let Some(range) = self.tool_group_at(start) else {
                continue;
            };
            let renderables = self.render_cell_range(range.clone());
            self.content
                .replace_range(range.start, range.len(), renderables, width);
        }
    }

    pub(super) fn shift_tool_group_state(&mut self, index: usize, inserted_count: usize) {
        for group_start in [&mut self.hovered_tool_group, &mut self.expanded_tool_group] {
            if let Some(start) = group_start.as_mut()
                && *start >= index
            {
                *start = start.saturating_add(inserted_count);
            }
        }
    }

    pub(super) fn validate_tool_group_state(&mut self) {
        let synthetic = self.synthetic_live_tool_group_index();
        self.hovered_tool_group = self.hovered_tool_group.and_then(|index| {
            (synthetic == Some(index))
                .then_some(index)
                .or_else(|| self.tool_group_at(index).map(|range| range.start))
        });
        self.expanded_tool_group = self.expanded_tool_group.and_then(|index| {
            (synthetic == Some(index))
                .then_some(index)
                .or_else(|| self.tool_group_at(index).map(|range| range.start))
        });
    }
}

pub(super) struct ToolActivityGroupRenderable {
    cells: Vec<Arc<dyn HistoryCell>>,
    live_tool: Option<ActiveToolDisplay>,
    activity: ToolActivity,
    running: bool,
    show_previews: bool,
    active_started_at: Option<std::time::Instant>,
    animations_enabled: bool,
    hovered: bool,
    expanded: bool,
    top_padding: u16,
    layout: RefCell<Option<ToolGroupLayout>>,
}

struct ToolGroupLayout {
    width: u16,
    lines: Vec<HyperlinkLine>,
}

impl ToolActivityGroupRenderable {
    fn summary_lines(&self, width: u16) -> Vec<Line<'static>> {
        let mut spans = Vec::new();
        if self.activity.thought {
            let thinking = self
                .live_tool
                .as_ref()
                .is_some_and(|tool| tool.reasoning.is_some());
            spans.push(if thinking { "Thinking" } else { "Thought" }.into());
            if let Some(elapsed) = self.activity.thought_duration {
                let duration = crate::status_indicator_widget::format_banner_duration(
                    elapsed.max(Duration::from_secs(/*secs*/ 1)),
                );
                spans.extend([" for ".into(), duration.bold()]);
            }
        }
        let thought_end = spans.len();
        for (count, initial_verb, verb, singular, plural) in [
            (
                self.activity.searches,
                "Searched for",
                "searched for",
                "pattern",
                "patterns",
            ),
            (
                self.activity.web_searches,
                "Ran",
                "ran",
                "web search",
                "web searches",
            ),
            (self.activity.read_files, "Read", "read", "file", "files"),
            (
                self.activity.viewed_images,
                "Viewed",
                "viewed",
                "image",
                "images",
            ),
            (
                self.activity.generated_images,
                "Generated",
                "generated",
                "image",
                "images",
            ),
            (
                self.activity.listed_directories,
                "Listed",
                "listed",
                "directory",
                "directories",
            ),
            (
                self.activity.mcp_calls,
                "Called",
                "called",
                "MCP tool",
                "MCP tools",
            ),
            (
                self.activity.shell_commands,
                "Ran",
                "ran",
                "shell command",
                "shell commands",
            ),
            (self.activity.subagents, "Ran", "ran", "agent", "agents"),
        ] {
            if count > 0 {
                if !spans.is_empty() {
                    spans.push(", ".into());
                }
                let verb = if spans.is_empty() { initial_verb } else { verb };
                let noun = if count == 1 { singular } else { plural };
                spans.extend([
                    format!("{verb} ").into(),
                    count.to_string().bold(),
                    format!(" {noun}").into(),
                ]);
            }
        }
        let style = summary_text_style(self.hovered);
        let marker = if self.running {
            activity_indicator(
                self.active_started_at,
                MotionMode::from_animations_enabled(self.animations_enabled),
                ReducedMotionIndicator::StaticBullet,
            )
            .map(|indicator| ratatui::text::Span::styled("●", indicator.style))
            .unwrap_or_else(|| " ".into())
        } else {
            " ".into()
        };
        let mut line_spans = vec![marker, " ".into()];
        if thought_end > 0 && !self.hovered {
            let thought_style = crate::style::reasoning_style();
            line_spans.extend(
                spans
                    .drain(..thought_end)
                    .map(|span| span.patch_style(thought_style)),
            );
        }
        line_spans.extend(spans.into_iter().map(|span| span.patch_style(style)));
        if self.activity.failed > 0 {
            line_spans.push(ratatui::text::Span::styled(", ", style));
            line_spans.push(format!("{} failed", self.activity.failed).red());
        }
        let line = Line::from(line_spans);
        adaptive_wrap_lines(
            [line],
            RtOptions::new(usize::from(width.max(1))).subsequent_indent("  ".into()),
        )
    }

    fn preview_lines(&self, width: u16) -> Vec<Line<'static>> {
        if !self.show_previews {
            return Vec::new();
        }
        let previews = self
            .cells
            .iter()
            .filter(|cell| {
                let state = cell.tool_render_state(Instant::now());
                state.running || state.next_expiry.is_some()
            })
            .flat_map(|cell| cell.tool_group_previews())
            .chain(self.live_tool.iter().flat_map(|tool| tool.previews.clone()));
        let now = Instant::now();
        previews
            .filter(|preview| preview.visible_at(now))
            .map(|preview| {
                let mut line = preview.line;
                for span in &mut line.spans {
                    span.content = span.content.replace(['\n', '\r'], " ").into();
                    if !preview.running
                        && !matches!(span.style.fg, Some(Color::Red | Color::LightRed))
                    {
                        span.style = Style::default().dim();
                    }
                }
                line.spans.insert(0, "  └ ".dim());
                truncate_line_with_ellipsis_if_overflow(line, usize::from(width.max(1)))
            })
            .collect()
    }

    fn unwrapped_content_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        if !self.expanded {
            let mut lines = self.summary_lines(width);
            lines.extend(self.preview_lines(width));
            return plain_hyperlink_lines(lines);
        }
        let mut lines = Vec::new();
        for (index, cell) in self.cells.iter().enumerate() {
            if index > 0 && !cell.is_stream_continuation() {
                lines.push(HyperlinkLine::from(""));
            }
            lines.extend(cell.tool_group_detail_lines(width));
        }
        if let Some(live_tool) = &self.live_tool {
            if !lines.is_empty() && !live_tool.is_stream_continuation {
                lines.push(HyperlinkLine::from(""));
            }
            lines.extend(live_tool.detail_lines.clone());
            if let Some(reasoning) = &live_tool.reasoning {
                if !live_tool.detail_lines.is_empty() {
                    lines.push(HyperlinkLine::from(""));
                }
                lines.extend(reasoning.tool_group_detail_lines(width));
            }
        }
        // Detail renderers can supply their own outer blank lines. Normalize
        // only the edges, keeping separators and hyperlink metadata intact.
        let blank = |line: &HyperlinkLine| {
            line.line
                .spans
                .iter()
                .all(|span| span.content.trim().is_empty())
        };
        while lines.last().is_some_and(blank) {
            lines.pop();
        }
        if lines.is_empty() {
            lines = plain_hyperlink_lines(self.summary_lines(width));
        }
        let first = lines.iter().take_while(|line| blank(line)).count();
        lines.splice(..first, [HyperlinkLine::from("")]);
        lines.push(HyperlinkLine::from(""));
        lines
    }

    fn update_layout(&self, width: u16) {
        if self
            .layout
            .borrow()
            .as_ref()
            .is_some_and(|layout| layout.width == width)
        {
            return;
        }
        let lines = self
            .unwrapped_content_lines(width)
            .into_iter()
            .flat_map(|line| {
                let wrapped = word_wrap_line(&line.line, usize::from(width.max(1)))
                    .into_iter()
                    .map(|line| crate::render::line_utils::line_to_static(&line))
                    .collect();
                remap_wrapped_line(&line, wrapped)
            })
            .collect();
        *self.layout.borrow_mut() = Some(ToolGroupLayout { width, lines });
    }
}

impl Renderable for ToolActivityGroupRenderable {
    fn render(&self, area: Rect, buf: &mut Buffer) {
        self.render_scrolled(area, buf, /*scroll_offset*/ 0);
    }

    fn desired_height(&self, width: u16) -> u16 {
        self.update_layout(width);
        let line_count = self
            .layout
            .borrow()
            .as_ref()
            .map_or(/*default*/ 0, |layout| layout.lines.len());
        self.top_padding
            .saturating_add(u16::try_from(line_count).unwrap_or(/*default*/ u16::MAX))
    }

    fn render_scrolled(&self, area: Rect, buf: &mut Buffer, scroll_offset: u16) -> bool {
        Clear.render(area, buf);
        if scroll_offset >= self.desired_height(area.width) {
            return true;
        }
        let top_padding = self.top_padding;
        let visible_padding = top_padding.saturating_sub(scroll_offset);
        let content_scroll = scroll_offset.saturating_sub(top_padding);
        let style = if self.expanded {
            crate::style::user_message_style()
        } else {
            Default::default()
        };
        let layout = self.layout.borrow();
        let lines = layout
            .as_ref()
            .map(|layout| layout.lines.as_slice())
            .unwrap_or_default();
        let start = usize::from(content_scroll).min(lines.len());
        let end = start
            .saturating_add(usize::from(area.height.saturating_sub(visible_padding)))
            .min(lines.len());
        // Leave the gap between messages on the terminal background, even
        // when scrolling exposes only part of this group.
        let content_area = Rect::new(
            area.x,
            area.y.saturating_add(visible_padding),
            area.width,
            (end - start) as u16,
        );
        HyperlinkParagraph::new(&lines[start..end], style).render(content_area, buf);
        true
    }
}

pub(crate) fn summary_text_style(hovered: bool) -> Style {
    let alpha = if hovered {
        HOVERED_SUMMARY_TEXT_ALPHA
    } else {
        SUMMARY_TEXT_ALPHA
    };
    let color = crate::terminal_palette::default_fg()
        .zip(crate::terminal_palette::default_bg())
        .map(|(foreground, background)| {
            crate::terminal_palette::best_color(crate::color::blend(foreground, background, alpha))
        });
    match color {
        Some(color) if color != Color::Reset => Style::default().fg(color),
        _ if hovered => Style::default(),
        _ => Style::default().dim(),
    }
}
