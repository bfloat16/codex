//! Overlay UIs rendered in an alternate screen.
//!
//! This module implements the pager-style overlays used by the TUI, including the transcript
//! overlay (`Ctrl+T`) that renders a full history view separate from the main viewport.
//!
//! The transcript overlay renders committed transcript cells plus an optional render-only live tail
//! derived from the current in-flight active cell. Because rebuilding wrapped `Line`s on every draw
//! can be expensive, that live tail is cached and only recomputed when its cache key changes, which
//! is derived from the terminal width (wrapping), an active-cell revision (in-place mutations), the
//! stream-continuation flag (spacing), and an animation tick (time-based spinner/shimmer output).
//!
//! The transcript overlay live tail is kept in sync by `App` during draws: `App` supplies an
//! `ActiveCellRenderKey` and a function to compute the active cell transcript lines, and
//! `TranscriptOverlay::sync_live_tail` uses the key to decide when the cached tail must be
//! recomputed. `ChatWidget` is responsible for producing a key that changes when the active cell
//! mutates in place or when its transcript output is time-dependent.

mod scrolling;

use std::io::Result;
use std::sync::Arc;

use crate::chatwidget::ActiveCellRenderKey;
use crate::history_cell::HistoryCell;
use crate::history_cell::SessionInfoCell;
use crate::key_hint::KeyBinding;
use crate::key_hint::KeyBindingListExt;
use crate::key_hint::ShortcutHint;
use crate::keymap::PagerKeymap;
use crate::render::Insets;
use crate::render::renderable::InsetRenderable;
use crate::render::renderable::Renderable;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::tui;
use crate::tui::MouseScrollDirection;
use crate::tui::MouseScrollEvent;
use crate::tui::TuiEvent;
use crossterm::event::KeyEvent;
use ratatui::buffer::Buffer;
use ratatui::buffer::Cell;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::text::Span;
use ratatui::text::Text;
use ratatui::widgets::Clear;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;
use ratatui::widgets::Wrap;
use scrolling::CellRenderable;
use scrolling::HyperlinkLinesRenderable;
use scrolling::render_offset_content;

pub(crate) enum Overlay {
    Transcript(TranscriptOverlay),
    Static(StaticOverlay),
}

impl Overlay {
    pub(crate) fn new_transcript(cells: Vec<Arc<dyn HistoryCell>>, keymap: PagerKeymap) -> Self {
        Self::Transcript(TranscriptOverlay::new(cells, keymap))
    }

    pub(crate) fn new_static_with_lines(
        lines: Vec<Line<'static>>,
        title: String,
        keymap: PagerKeymap,
    ) -> Self {
        Self::Static(StaticOverlay::with_title(lines, title, keymap))
    }

    pub(crate) fn new_static_with_renderables(
        renderables: Vec<Box<dyn Renderable>>,
        title: String,
        keymap: PagerKeymap,
    ) -> Self {
        Self::Static(StaticOverlay::with_renderables(renderables, title, keymap))
    }

    pub(crate) fn handle_event(&mut self, tui: &mut tui::Tui, event: TuiEvent) -> Result<()> {
        match self {
            Overlay::Transcript(o) => o.handle_event(tui, event),
            Overlay::Static(o) => o.handle_event(tui, event),
        }
    }

    pub(crate) fn is_done(&self) -> bool {
        match self {
            Overlay::Transcript(o) => o.is_done(),
            Overlay::Static(o) => o.is_done(),
        }
    }
}

fn first_or_empty(
    keymap: &PagerKeymap,
    action: &'static str,
    bindings: &[KeyBinding],
) -> Vec<ShortcutHint> {
    keymap.primary_hint(action, bindings).into_iter().collect()
}

const MOUSE_SCROLL_ROWS: usize = 3;

// Render a single line of key hints from (key(s), description) pairs.
fn render_key_hints(area: Rect, buf: &mut Buffer, pairs: &[(Vec<ShortcutHint>, &str)]) {
    let mut spans: Vec<Span<'static>> = vec![" ".into()];
    let mut first = true;
    for (keys, desc) in pairs {
        if !first {
            spans.push("   ".into());
        }
        for (i, key) in keys.iter().enumerate() {
            if i > 0 {
                spans.push("/".into());
            }
            spans.push(Span::from(*key));
        }
        spans.push(" ".into());
        spans.push(Span::from(desc.to_string()));
        first = false;
    }
    Paragraph::new(vec![Line::from(spans).dim()]).render(area, buf);
}

fn render_navigation_hints(area: Rect, buf: &mut Buffer, keymap: &PagerKeymap) {
    let actions = [
        ("scroll_up", &keymap.scroll_up),
        ("scroll_down", &keymap.scroll_down),
        ("page_up", &keymap.page_up),
        ("page_down", &keymap.page_down),
        ("jump_top", &keymap.jump_top),
        ("jump_bottom", &keymap.jump_bottom),
    ];
    let hints = actions
        .as_chunks::<2>()
        .0
        .iter()
        .zip(["to scroll", "to page", "to jump"])
        .map(|(actions, description)| {
            (
                actions
                    .iter()
                    .filter_map(|(action, bindings)| keymap.primary_hint(action, bindings))
                    .collect(),
                description,
            )
        })
        .collect::<Vec<_>>();
    render_key_hints(area, buf, &hints);
}

/// Generic widget for rendering a pager view.
struct PagerView {
    renderables: Vec<Box<dyn Renderable>>,
    layout: RenderableLayout,
    scroll_offset: usize,
    /// Rows to move upward from the freshly measured bottom on the next render.
    pending_rows_from_bottom: usize,
    title: String,
    keymap: PagerKeymap,
    last_content_height: Option<usize>,
    last_rendered_height: Option<usize>,
    /// Percentages are meaningful only when the full scrollable history is known.
    scroll_percentage_visible: bool,
    /// If set, on next render ensure this chunk is visible.
    pending_scroll_chunk: Option<usize>,
}

/// Cached row offsets for retained renderables at one terminal width.
///
/// Offsets contain one entry per renderable boundary, beginning with zero. Appending content only
/// measures the new tail, while replacing content invalidates offsets from the changed index.
#[derive(Default)]
struct RenderableLayout {
    width: Option<u16>,
    offsets: Vec<usize>,
}

#[derive(Clone, Copy)]
enum ScrollAdjustment {
    KeepOffset,
    PreserveAnchor,
}

impl RenderableLayout {
    fn update(&mut self, renderables: &[Box<dyn Renderable>], width: u16) {
        if self.width != Some(width) {
            self.width = Some(width);
            self.offsets.clear();
        }
        if self.offsets.is_empty() {
            self.offsets.push(0);
        }
        self.offsets.truncate(renderables.len().saturating_add(1));
        let measured = self.offsets.len().saturating_sub(1);
        for renderable in &renderables[measured..] {
            let next = self
                .offsets
                .last()
                .copied()
                .unwrap_or_default()
                .saturating_add(usize::from(renderable.desired_height(width)));
            self.offsets.push(next);
        }
    }

    fn invalidate_from(&mut self, index: usize) {
        self.offsets.truncate(index.saturating_add(1));
    }

    fn content_height(&self) -> usize {
        self.offsets.last().copied().unwrap_or_default()
    }
}

impl PagerView {
    fn new(
        renderables: Vec<Box<dyn Renderable>>,
        title: String,
        scroll_offset: usize,
        keymap: PagerKeymap,
    ) -> Self {
        Self {
            renderables,
            layout: RenderableLayout::default(),
            scroll_offset,
            pending_rows_from_bottom: 0,
            title,
            keymap,
            last_content_height: None,
            last_rendered_height: None,
            scroll_percentage_visible: true,
            pending_scroll_chunk: None,
        }
    }

    fn content_height(&mut self, width: u16) -> usize {
        self.layout.update(&self.renderables, width);
        self.layout.content_height()
    }

    fn replace_renderables(&mut self, renderables: Vec<Box<dyn Renderable>>) {
        self.renderables = renderables;
        self.layout.invalidate_from(/*index*/ 0);
    }

    fn push_renderable(&mut self, renderable: Box<dyn Renderable>) {
        self.renderables.push(renderable);
    }

    fn splice_renderables(
        &mut self,
        index: usize,
        remove_count: usize,
        renderables: Vec<Box<dyn Renderable>>,
        width: u16,
        scroll_adjustment: ScrollAdjustment,
    ) {
        self.layout.update(&self.renderables, width);
        let index = index.min(self.renderables.len());
        let remove_count = remove_count.min(self.renderables.len().saturating_sub(index));
        let old_end = index.saturating_add(remove_count);
        let old_top = self.layout.offsets[index];
        let old_bottom = self.layout.offsets[old_end];
        let old_height = old_bottom.saturating_sub(old_top);
        let heights = renderables
            .iter()
            .map(|renderable| usize::from(renderable.desired_height(width)))
            .collect::<Vec<_>>();
        let new_height = heights.iter().copied().fold(0usize, usize::saturating_add);

        let mut offset = old_top;
        let new_offsets = heights.into_iter().map(|height| {
            offset = offset.saturating_add(height);
            offset
        });
        self.layout.offsets.splice(
            index.saturating_add(1)..old_end.saturating_add(1),
            new_offsets,
        );
        let trailing_start = index.saturating_add(renderables.len()).saturating_add(1);
        for trailing in &mut self.layout.offsets[trailing_start..] {
            if new_height >= old_height {
                *trailing = trailing.saturating_add(new_height - old_height);
            } else {
                *trailing = trailing.saturating_sub(old_height - new_height);
            }
        }
        self.renderables.splice(index..old_end, renderables);

        if matches!(scroll_adjustment, ScrollAdjustment::PreserveAnchor)
            && self.scroll_offset != usize::MAX
            && old_bottom <= self.scroll_offset
        {
            if new_height >= old_height {
                self.scroll_offset = self
                    .scroll_offset
                    .saturating_add(new_height.saturating_sub(old_height));
            } else {
                self.scroll_offset = self
                    .scroll_offset
                    .saturating_sub(old_height.saturating_sub(new_height));
            }
        }
        if let Some(last_rendered_height) = self.last_rendered_height.as_mut() {
            if new_height >= old_height {
                *last_rendered_height =
                    last_rendered_height.saturating_add(new_height - old_height);
            } else {
                *last_rendered_height =
                    last_rendered_height.saturating_sub(old_height - new_height);
            }
        }
    }

    fn replace_tail_renderables(&mut self, index: usize, renderables: Vec<Box<dyn Renderable>>) {
        let index = index.min(self.renderables.len());
        self.renderables.truncate(index);
        self.renderables.extend(renderables);
        self.layout.invalidate_from(index);
    }

    fn pop_renderable(&mut self) -> Option<Box<dyn Renderable>> {
        let index = self.renderables.len().checked_sub(1)?;
        self.layout.invalidate_from(index);
        self.renderables.pop()
    }

    fn render(&mut self, area: Rect, buf: &mut Buffer) {
        Clear.render(area, buf);
        self.render_header(area, buf);
        let content_area = self.content_area(area);
        self.update_last_content_height(content_area.height);
        let content_height = self.content_height(content_area.width);
        self.last_rendered_height = Some(content_height);
        // If there is a pending request to scroll a specific chunk into view,
        // satisfy it now that wrapping is up to date for this width.
        if let Some(idx) = self.pending_scroll_chunk.take() {
            self.ensure_chunk_visible(idx, content_area);
        }
        self.resolve_scroll_offset(content_height, content_area.height as usize);

        self.render_content(content_area, buf, /*empty_row_marker*/ Some('~'));

        self.render_bottom_bar(area, content_area, buf, content_height);
    }

    fn render_header(&self, area: Rect, buf: &mut Buffer) {
        Span::from("/ ".repeat(area.width as usize / 2))
            .dim()
            .render(area, buf);
        let header = format!("/ {}", self.title);
        header.dim().render(area, buf);
    }

    fn render_content(&self, area: Rect, buf: &mut Buffer, empty_row_marker: Option<char>) {
        let mut drawn_bottom = area.y;
        let viewport_top = self.scroll_offset;
        let viewport_bottom = viewport_top.saturating_add(usize::from(area.height));
        let first_visible = self
            .layout
            .offsets
            .get(1..)
            .unwrap_or_default()
            .partition_point(|bottom| *bottom <= viewport_top);
        for (index, renderable) in self.renderables.iter().enumerate().skip(first_visible) {
            let top = self.layout.offsets[index];
            let bottom = self.layout.offsets[index.saturating_add(1)];
            if bottom <= viewport_top {
                continue;
            }
            if top >= viewport_bottom {
                break;
            }
            if top < viewport_top {
                let scroll_offset = u16::try_from(viewport_top.saturating_sub(top))
                    .unwrap_or(/*default*/ u16::MAX);
                let drawn = render_offset_content(area, buf, &**renderable, scroll_offset);
                drawn_bottom = drawn_bottom.max(area.y + drawn);
            } else {
                let screen_top = u16::try_from(top.saturating_sub(viewport_top))
                    .unwrap_or(/*default*/ u16::MAX);
                let height =
                    u16::try_from(bottom.saturating_sub(top)).unwrap_or(/*default*/ u16::MAX);
                let draw_height = height.min(area.height.saturating_sub(screen_top));
                let draw_area = Rect::new(
                    area.x,
                    area.y.saturating_add(screen_top),
                    area.width,
                    draw_height,
                );
                renderable.render(draw_area, buf);
                drawn_bottom = drawn_bottom.max(draw_area.y.saturating_add(draw_area.height));
            }
        }

        let Some(empty_row_marker) = empty_row_marker else {
            return;
        };
        for y in drawn_bottom..area.bottom() {
            if area.width == 0 {
                break;
            }
            buf[(area.x, y)] = Cell::from(empty_row_marker);
            for x in area.x + 1..area.right() {
                buf[(x, y)] = Cell::from(' ');
            }
        }
    }

    fn render_bottom_bar(
        &self,
        full_area: Rect,
        content_area: Rect,
        buf: &mut Buffer,
        total_len: usize,
    ) {
        let sep_y = content_area.bottom();
        let sep_rect = Rect::new(full_area.x, sep_y, full_area.width, 1);

        Span::from("─".repeat(sep_rect.width as usize))
            .dim()
            .render(sep_rect, buf);
        if !self.scroll_percentage_visible {
            return;
        }
        let percent = if total_len == 0 {
            100
        } else {
            let max_scroll = total_len.saturating_sub(content_area.height as usize);
            if max_scroll == 0 {
                100
            } else {
                (((self.scroll_offset.min(max_scroll)) as f32 / max_scroll as f32) * 100.0).round()
                    as u8
            }
        };
        let pct_text = format!(" {percent}% ");
        let pct_w = pct_text.chars().count() as u16;
        let pct_x = sep_rect.x + sep_rect.width - pct_w - 1;
        Span::from(pct_text)
            .dim()
            .render(Rect::new(pct_x, sep_rect.y, pct_w, 1), buf);
    }

    fn handle_key_event(&mut self, tui: &mut tui::Tui, key_event: KeyEvent) -> Result<()> {
        if self.apply_key_event(tui.terminal.viewport_area, key_event) {
            tui.frame_requester()
                .schedule_frame_in(crate::tui::TARGET_FRAME_INTERVAL);
        }
        Ok(())
    }

    fn apply_key_event(&mut self, viewport_area: Rect, key_event: KeyEvent) -> bool {
        match key_event {
            e if self.keymap.scroll_up.is_pressed(e) => {
                self.scroll_up_rows(/*rows*/ 1);
            }
            e if self.keymap.scroll_down.is_pressed(e) => {
                self.scroll_down_rows(/*rows*/ 1);
            }
            e if self.keymap.page_up.is_pressed(e) => {
                let page_height = self.page_height(viewport_area);
                self.scroll_up_rows(page_height);
            }
            e if self.keymap.page_down.is_pressed(e) => {
                let page_height = self.page_height(viewport_area);
                self.scroll_down_rows(page_height);
            }
            e if self.keymap.half_page_down.is_pressed(e) => {
                let area = self.content_area(viewport_area);
                let half_page = (area.height as usize).saturating_add(1) / 2;
                self.scroll_down_rows(half_page);
            }
            e if self.keymap.half_page_up.is_pressed(e) => {
                let area = self.content_area(viewport_area);
                let half_page = (area.height as usize).saturating_add(1) / 2;
                self.scroll_up_rows(half_page);
            }
            e if self.keymap.jump_top.is_pressed(e) => {
                self.scroll_offset = 0;
                self.pending_rows_from_bottom = 0;
            }
            e if self.keymap.jump_bottom.is_pressed(e) => {
                self.scroll_to_bottom();
            }
            _ => {
                return false;
            }
        }
        true
    }

    fn handle_mouse_scroll(&mut self, tui: &mut tui::Tui, event: MouseScrollEvent) -> Result<()> {
        self.apply_mouse_scroll(event.direction);
        tui.frame_requester()
            .schedule_frame_in(crate::tui::TARGET_FRAME_INTERVAL);
        Ok(())
    }

    fn apply_mouse_scroll(&mut self, direction: MouseScrollDirection) {
        match direction {
            MouseScrollDirection::Up => self.scroll_up_rows(MOUSE_SCROLL_ROWS),
            MouseScrollDirection::Down => self.scroll_down_rows(MOUSE_SCROLL_ROWS),
        }
    }

    fn scroll_up_rows(&mut self, rows: usize) {
        if self.scroll_offset == usize::MAX {
            self.pending_rows_from_bottom = self.pending_rows_from_bottom.saturating_add(rows);
        } else {
            self.scroll_offset = self.scroll_offset.saturating_sub(rows);
        }
    }

    fn scroll_down_rows(&mut self, rows: usize) {
        if self.scroll_offset == usize::MAX {
            self.pending_rows_from_bottom = self.pending_rows_from_bottom.saturating_sub(rows);
        } else {
            self.scroll_offset = self.scroll_offset.saturating_add(rows);
        }
    }

    fn scroll_to_bottom(&mut self) {
        self.scroll_offset = usize::MAX;
        self.pending_rows_from_bottom = 0;
    }

    fn resolve_scroll_offset(&mut self, content_height: usize, viewport_height: usize) {
        let max_scroll = content_height.saturating_sub(viewport_height);
        if self.scroll_offset == usize::MAX {
            self.scroll_offset = max_scroll.saturating_sub(self.pending_rows_from_bottom);
            self.pending_rows_from_bottom = 0;
        } else {
            self.scroll_offset = self.scroll_offset.min(max_scroll);
        }
    }

    /// Returns the height of one page in content rows.
    ///
    /// Prefers the last rendered content height (excluding header/footer chrome);
    /// if no render has occurred yet, falls back to the content area height
    /// computed from the given viewport.
    fn page_height(&self, viewport_area: Rect) -> usize {
        self.last_content_height
            .unwrap_or_else(|| self.content_area(viewport_area).height as usize)
    }

    fn update_last_content_height(&mut self, height: u16) {
        self.last_content_height = Some(height as usize);
    }

    fn content_area(&self, area: Rect) -> Rect {
        let mut area = area;
        area.y = area.y.saturating_add(1);
        area.height = area.height.saturating_sub(2);
        area
    }

    /// Render only scrollable content, without pager header, footer, or empty-row markers.
    ///
    /// This is the shared rendering primitive for application-owned views that provide their own
    /// chrome. A view that was following the bottom stays pinned there when wrapping or the
    /// available height changes.
    fn render_content_only(&mut self, area: Rect, buf: &mut Buffer) {
        let follow_bottom = self.is_scrolled_to_bottom();
        Clear.render(area, buf);
        self.update_last_content_height(area.height);
        let content_height = self.content_height(area.width);
        self.last_rendered_height = Some(content_height);
        if let Some(idx) = self.pending_scroll_chunk.take() {
            self.ensure_chunk_visible(idx, area);
        } else if follow_bottom {
            self.scroll_to_bottom();
        }
        self.resolve_scroll_offset(content_height, area.height as usize);
        self.render_content(area, buf, /*empty_row_marker*/ None);
    }

    fn renderable_at_position(&mut self, area: Rect, position: Position) -> Option<(usize, u16)> {
        if !area.contains(position) || self.scroll_offset == usize::MAX {
            return None;
        }
        self.content_height(area.width);
        let content_row = self
            .scroll_offset
            .saturating_add(usize::from(position.y.saturating_sub(area.y)));
        let index = self
            .layout
            .offsets
            .get(1..)?
            .partition_point(|bottom| *bottom <= content_row);
        let top = *self.layout.offsets.get(index)?;
        let bottom = *self.layout.offsets.get(index.saturating_add(1))?;
        if content_row >= bottom {
            return None;
        }
        let row = u16::try_from(content_row.saturating_sub(top)).ok()?;
        Some((index, row))
    }
}

impl PagerView {
    fn is_scrolled_to_bottom(&self) -> bool {
        if self.scroll_offset == usize::MAX {
            return self.pending_rows_from_bottom == 0;
        }
        let Some(height) = self.last_content_height else {
            return false;
        };
        if self.renderables.is_empty() {
            return true;
        }
        let Some(total_height) = self.last_rendered_height else {
            return false;
        };
        if total_height <= height {
            return true;
        }
        let max_scroll = total_height.saturating_sub(height);
        self.scroll_offset >= max_scroll
    }

    /// Request that the given text chunk index be scrolled into view on next render.
    fn scroll_chunk_into_view(&mut self, chunk_index: usize) {
        self.pending_scroll_chunk = Some(chunk_index);
        self.pending_rows_from_bottom = 0;
    }

    fn ensure_chunk_visible(&mut self, idx: usize, area: Rect) {
        if area.height == 0 || idx >= self.renderables.len() {
            return;
        }
        self.content_height(area.width);
        let first = self.layout.offsets[idx];
        let last = self.layout.offsets[idx.saturating_add(1)];
        let current_top = self.scroll_offset;
        let current_bottom = current_top.saturating_add(area.height.saturating_sub(1) as usize);
        if first < current_top {
            self.scroll_offset = first;
        } else if last > current_bottom {
            self.scroll_offset = last.saturating_sub(area.height.saturating_sub(1) as usize);
        }
    }
}

/// Scrollable content state shared by full-frame views that provide their own chrome.
pub(crate) struct PagerContent {
    view: PagerView,
}

impl PagerContent {
    pub(crate) fn new(renderables: Vec<Box<dyn Renderable>>, keymap: PagerKeymap) -> Self {
        Self {
            view: PagerView::new(
                renderables,
                /*title*/ String::new(),
                /*scroll_offset*/ usize::MAX,
                keymap,
            ),
        }
    }

    pub(crate) fn render(&mut self, area: Rect, buf: &mut Buffer) {
        self.view.render_content_only(area, buf);
    }

    pub(crate) fn replace(&mut self, renderables: Vec<Box<dyn Renderable>>) {
        self.view.replace_renderables(renderables);
    }

    pub(crate) fn push(&mut self, renderable: Box<dyn Renderable>) {
        self.view.push_renderable(renderable);
    }

    pub(crate) fn splice_above_viewport(
        &mut self,
        index: usize,
        remove_count: usize,
        renderables: Vec<Box<dyn Renderable>>,
        width: u16,
    ) {
        self.view.splice_renderables(
            index,
            remove_count,
            renderables,
            width,
            ScrollAdjustment::PreserveAnchor,
        );
    }

    pub(crate) fn replace_range(
        &mut self,
        index: usize,
        remove_count: usize,
        renderables: Vec<Box<dyn Renderable>>,
        width: u16,
    ) {
        self.view.splice_renderables(
            index,
            remove_count,
            renderables,
            width,
            ScrollAdjustment::KeepOffset,
        );
    }

    pub(crate) fn replace_tail(&mut self, index: usize, renderables: Vec<Box<dyn Renderable>>) {
        self.view.replace_tail_renderables(index, renderables);
    }

    pub(crate) fn pop(&mut self) -> Option<Box<dyn Renderable>> {
        self.view.pop_renderable()
    }

    pub(crate) fn is_following_bottom(&self) -> bool {
        self.view.is_scrolled_to_bottom()
    }

    pub(crate) fn scroll_to_bottom(&mut self) {
        self.view.scroll_to_bottom();
    }

    pub(crate) fn handle_navigation_key(
        &mut self,
        viewport_area: Rect,
        key_event: KeyEvent,
    ) -> bool {
        self.view.apply_key_event(viewport_area, key_event)
    }

    pub(crate) fn scroll_rows(&mut self, direction: MouseScrollDirection, rows: usize) {
        match direction {
            MouseScrollDirection::Up => self.view.scroll_up_rows(rows),
            MouseScrollDirection::Down => self.view.scroll_down_rows(rows),
        }
    }

    pub(crate) fn renderable_at_position(
        &mut self,
        area: Rect,
        position: Position,
    ) -> Option<(usize, u16)> {
        self.view.renderable_at_position(area, position)
    }
}

/// A renderable that caches its desired height.
struct CachedRenderable {
    renderable: Box<dyn Renderable>,
    height: std::cell::Cell<Option<u16>>,
    last_width: std::cell::Cell<Option<u16>>,
}

impl CachedRenderable {
    fn new(renderable: impl Into<Box<dyn Renderable>>) -> Self {
        Self {
            renderable: renderable.into(),
            height: std::cell::Cell::new(None),
            last_width: std::cell::Cell::new(None),
        }
    }
}

impl Renderable for CachedRenderable {
    fn render(&self, area: Rect, buf: &mut Buffer) {
        self.renderable.render(area, buf);
    }

    fn render_scrolled(&self, area: Rect, buf: &mut Buffer, scroll_offset: u16) -> bool {
        self.renderable.render_scrolled(area, buf, scroll_offset)
    }

    fn desired_height(&self, width: u16) -> u16 {
        if self.last_width.get() != Some(width) {
            let height = self.renderable.desired_height(width);
            self.height.set(Some(height));
            self.last_width.set(Some(width));
        }
        self.height.get().unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum TranscriptHistoryState {
    #[default]
    Idle,
    LoadingOlder,
    LoadingBeginning,
    Partial,
    Failed,
    Complete,
}

impl TranscriptHistoryState {
    fn has_unloaded_history(self) -> bool {
        matches!(
            self,
            Self::LoadingOlder | Self::LoadingBeginning | Self::Partial | Self::Failed
        )
    }

    fn session_header_placeholder(self) -> Option<&'static str> {
        match self {
            Self::LoadingOlder | Self::LoadingBeginning => Some("Loading earlier messages..."),
            Self::Partial => Some("Earlier messages are available — scroll up to load them"),
            Self::Failed => Some("Earlier messages unavailable — scroll up to retry"),
            Self::Idle | Self::Complete => None,
        }
    }
}

pub(crate) struct TranscriptOverlay {
    /// Pager UI state and the renderables currently displayed.
    ///
    /// The invariant is that `view.renderables` is `render_cells(cells)` plus an optional trailing
    /// live-tail renderable appended after the committed cells.
    view: PagerView,
    /// Committed transcript cells (does not include the live tail).
    cells: Vec<Arc<dyn HistoryCell>>,
    highlight_cell: Option<usize>,
    /// Cache key for the render-only live tail appended after committed cells.
    live_tail_key: Option<LiveTailKey>,
    history_state: TranscriptHistoryState,
    is_done: bool,
}

/// Cache key for the active-cell "live tail" appended to the transcript overlay.
///
/// Changing any field implies a different rendered tail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LiveTailKey {
    /// Current terminal width, which affects wrapping.
    width: u16,
    /// Revision that changes on in-place active cell transcript updates.
    revision: u64,
    /// Whether the tail should be treated as a continuation for spacing.
    is_stream_continuation: bool,
    /// Optional animation tick to refresh spinners/progress indicators.
    animation_tick: Option<u64>,
}

impl TranscriptOverlay {
    /// Creates a transcript overlay for a fixed set of committed cells.
    ///
    /// This overlay does not own the "active cell"; callers may optionally append a live tail via
    /// `sync_live_tail` during draws to reflect in-flight activity.
    pub(crate) fn new(transcript_cells: Vec<Arc<dyn HistoryCell>>, keymap: PagerKeymap) -> Self {
        Self {
            view: PagerView::new(
                Self::render_cells(
                    &transcript_cells,
                    /*highlight_cell*/ None,
                    TranscriptHistoryState::Idle,
                ),
                "T R A N S C R I P T".to_string(),
                usize::MAX,
                keymap,
            ),
            cells: transcript_cells,
            highlight_cell: None,
            live_tail_key: None,
            history_state: TranscriptHistoryState::Idle,
            is_done: false,
        }
    }

    pub(crate) fn set_history_state(
        &mut self,
        state: TranscriptHistoryState,
    ) -> TranscriptHistoryState {
        let previous = self.history_state;
        if previous == state {
            return previous;
        }
        if previous == TranscriptHistoryState::LoadingBeginning
            && state == TranscriptHistoryState::Complete
        {
            self.view.scroll_offset = 0;
        }
        self.history_state = state;
        self.view.scroll_percentage_visible = !state.has_unloaded_history();
        if self
            .cells
            .iter()
            .any(|cell| cell.as_any().is::<SessionInfoCell>())
        {
            let live_tail = self.take_live_tail_renderable();
            self.rebuild_renderables(live_tail);
        }
        previous
    }

    fn render_cells(
        cells: &[Arc<dyn HistoryCell>],
        highlight_cell: Option<usize>,
        history_state: TranscriptHistoryState,
    ) -> Vec<Box<dyn Renderable>> {
        cells
            .iter()
            .enumerate()
            .map(|(i, cell)| Self::render_cell(cell, i, highlight_cell, history_state))
            .collect()
    }

    /// Build the renderable for a committed cell, caching its height when the cell is stable.
    fn render_cell(
        cell: &Arc<dyn HistoryCell>,
        index: usize,
        highlight_cell: Option<usize>,
        history_state: TranscriptHistoryState,
    ) -> Box<dyn Renderable> {
        if cell.as_any().is::<SessionInfoCell>()
            && let Some(placeholder) = history_state.session_header_placeholder()
        {
            return Box::new(Line::from(placeholder).dim());
        }
        let cell_renderable = CellRenderable {
            cell: cell.clone(),
            highlighted: highlight_cell == Some(index),
        };
        let mut cell_renderable: Box<dyn Renderable> = if cell.has_stable_transcript_height() {
            Box::new(CachedRenderable::new(cell_renderable))
        } else {
            Box::new(cell_renderable)
        };
        if !cell.is_stream_continuation() && index > 0 {
            cell_renderable = Box::new(InsetRenderable::new(
                cell_renderable,
                Insets::tlbr(
                    /*top*/ 1, /*left*/ 0, /*bottom*/ 0, /*right*/ 0,
                ),
            ));
        }
        cell_renderable
    }

    /// Insert a committed history cell while keeping any cached live tail.
    ///
    /// The live tail is temporarily removed, the new committed cell is appended,
    /// then the tail is reattached. If the tail previously had no leading
    /// spacing because it was the only renderable, we add the missing inset
    /// when the first committed cell arrives.
    ///
    /// This expects `cell` to be a committed transcript cell (not the in-flight active cell). If
    /// the overlay was scrolled to bottom before insertion, it remains pinned to bottom after the
    /// insertion to preserve the "follow along" behavior.
    pub(crate) fn insert_cell(&mut self, cell: Arc<dyn HistoryCell>) {
        let follow_bottom = self.view.is_scrolled_to_bottom();
        let had_prior_cells = !self.cells.is_empty();
        let tail_renderable = self.take_live_tail_renderable();
        let cell_renderable = Self::render_cell(
            &cell,
            self.cells.len(),
            self.highlight_cell,
            self.history_state,
        );
        self.cells.push(cell);
        self.view.push_renderable(cell_renderable);
        if let Some(tail) = tail_renderable {
            let tail = if !had_prior_cells
                && self
                    .live_tail_key
                    .is_some_and(|key| !key.is_stream_continuation)
            {
                // The tail was rendered as the only entry, so it lacks a top
                // inset; add one now that it follows a committed cell.
                Box::new(InsetRenderable::new(
                    tail,
                    Insets::tlbr(
                        /*top*/ 1, /*left*/ 0, /*bottom*/ 0, /*right*/ 0,
                    ),
                )) as Box<dyn Renderable>
            } else {
                tail
            };
            self.view.push_renderable(tail);
        }
        if follow_bottom {
            self.view.scroll_to_bottom();
        }
    }

    /// Returns whether an upward navigation is close enough to request older history.
    pub(crate) fn should_load_older(&self, key_event: KeyEvent) -> bool {
        self.should_load_from_start(key_event)
            || (self.view.scroll_offset
                <= self.view.last_content_height.unwrap_or(/*default*/ 0)
                && (self.view.keymap.scroll_up.is_pressed(key_event)
                    || self.view.keymap.page_up.is_pressed(key_event)
                    || self.view.keymap.half_page_up.is_pressed(key_event)))
    }

    pub(crate) fn should_load_from_start(&self, key_event: KeyEvent) -> bool {
        self.view.keymap.jump_top.is_pressed(key_event)
    }

    /// Prepends history without moving visible content and returns its insertion index.
    pub(crate) fn prepend(&mut self, cells: Vec<Arc<dyn HistoryCell>>, width: u16) -> usize {
        if cells.is_empty() {
            return 0;
        }
        let follow_bottom = self.view.is_scrolled_to_bottom();
        let previous_height = self.view.content_height(width);
        let live_tail = self.take_live_tail_renderable();
        let added_cells = cells.len();
        let insert_at = self
            .cells
            .iter()
            .rposition(|cell| cell.as_any().is::<SessionInfoCell>())
            .map_or(/*default*/ 0, |index| index.saturating_add(/*rhs*/ 1));
        self.cells.splice(insert_at..insert_at, cells);
        for index in [
            &mut self.highlight_cell,
            &mut self.view.pending_scroll_chunk,
        ] {
            if let Some(index) = index.as_mut()
                && *index >= insert_at
            {
                *index = index.saturating_add(added_cells);
            }
        }
        self.rebuild_renderables(live_tail);
        let content_height = self.view.content_height(width);
        self.view.scroll_offset = if follow_bottom {
            usize::MAX
        } else {
            self.view
                .scroll_offset
                .saturating_add(content_height.saturating_sub(previous_height))
        };
        self.view.last_rendered_height = Some(content_height);
        insert_at
    }

    /// Replace committed transcript cells while keeping any cached in-progress output that is
    /// currently shown at the end of the overlay.
    ///
    /// This is used when existing history is trimmed (for example after rollback) so the
    /// transcript overlay immediately reflects the same committed cells as the main transcript.
    pub(crate) fn replace_cells(&mut self, cells: Vec<Arc<dyn HistoryCell>>) {
        let follow_bottom = self.view.is_scrolled_to_bottom();
        let live_tail = self.take_live_tail_renderable();
        self.cells = cells;
        if self
            .highlight_cell
            .is_some_and(|idx| idx >= self.cells.len())
        {
            self.highlight_cell = None;
        }
        self.rebuild_renderables(live_tail);
        if follow_bottom {
            self.view.scroll_to_bottom();
        }
    }

    /// Replace a range of committed cells with a single consolidated cell.
    ///
    /// Mirrors the splice performed on `App::transcript_cells` during
    /// `ConsolidateAgentMessage` so the Ctrl+T overlay stays in sync with the
    /// main transcript. The range is clamped defensively: cells may have been
    /// inserted after the overlay opened, leaving it with fewer entries than
    /// the main transcript.
    pub(crate) fn consolidate_cells(
        &mut self,
        range: std::ops::Range<usize>,
        consolidated: Arc<dyn HistoryCell>,
    ) {
        let follow_bottom = self.view.is_scrolled_to_bottom();
        // Clamp the range to the overlay's cell count to avoid panic if the overlay has fewer
        // cells than the main transcript (e.g. cells were inserted after the overlay has opened).
        let clamped_end = range.end.min(self.cells.len());
        let clamped_start = range.start.min(clamped_end);
        if clamped_start < clamped_end {
            let live_tail = self.take_live_tail_renderable();
            let removed = clamped_end - clamped_start;
            if let Some(highlight_cell) = self.highlight_cell.as_mut()
                && *highlight_cell >= clamped_start
            {
                if *highlight_cell < clamped_end {
                    *highlight_cell = clamped_start;
                } else {
                    *highlight_cell = highlight_cell.saturating_sub(removed.saturating_sub(1));
                }
            }
            self.cells
                .splice(clamped_start..clamped_end, std::iter::once(consolidated));
            if self
                .highlight_cell
                .is_some_and(|highlight_cell| highlight_cell >= self.cells.len())
            {
                self.highlight_cell = None;
            }
            self.rebuild_renderables(live_tail);
        }
        if follow_bottom {
            self.view.scroll_to_bottom();
        }
    }

    /// Sync the active-cell live tail with the current width and cell state.
    ///
    /// Recomputes the tail only when the cache key changes, preserving scroll
    /// position and dropping the tail if there is nothing to render.
    ///
    /// The overlay owns committed transcript cells while the live tail is derived from the current
    /// active cell, which can mutate in place while streaming. `App` calls this during
    /// `TuiEvent::Draw` for `Overlay::Transcript`, passing a key that changes when the active cell
    /// mutates or animates so the cached tail stays fresh.
    ///
    /// Passing a key that does not change on in-place active-cell mutations will freeze the tail in
    /// `Ctrl+T` while the main viewport continues to update.
    pub(crate) fn sync_live_tail(
        &mut self,
        width: u16,
        active_key: Option<ActiveCellRenderKey>,
        compute_lines: impl FnOnce(u16) -> Option<Vec<HyperlinkLine>>,
    ) {
        let next_key = active_key.map(|key| LiveTailKey {
            width,
            revision: key.revision,
            is_stream_continuation: key.is_stream_continuation,
            animation_tick: key.animation_tick,
        });

        if self.live_tail_key == next_key {
            return;
        }
        let follow_bottom = self.view.is_scrolled_to_bottom();

        self.take_live_tail_renderable();
        self.live_tail_key = next_key;

        if let Some(key) = next_key {
            let lines = compute_lines(width).unwrap_or_default();
            if !lines.is_empty() {
                self.view.push_renderable(Self::live_tail_renderable(
                    lines,
                    !self.cells.is_empty(),
                    key.is_stream_continuation,
                ));
            }
        }
        if follow_bottom {
            self.view.scroll_to_bottom();
        }
    }

    pub(crate) fn set_highlight_cell(&mut self, cell: Option<usize>) {
        let previous = self.highlight_cell;
        self.highlight_cell = cell;
        // Highlighting changes only these cells' styling. Keep the other renderables and their
        // cached heights so moving between prompts does not lay out the entire transcript again.
        if previous != cell {
            for index in [previous, cell].into_iter().flatten() {
                if let Some(history_cell) = self.cells.get(index) {
                    self.view.renderables[index] = Self::render_cell(
                        history_cell,
                        index,
                        self.highlight_cell,
                        self.history_state,
                    );
                }
            }
        }
        if let Some(idx) = self.highlight_cell {
            self.view.scroll_chunk_into_view(idx);
        }
    }

    /// Returns whether the underlying pager view is currently pinned to the bottom.
    ///
    /// The `App` draw loop uses this to decide whether to schedule animation frames for the live
    /// tail; if the user has scrolled up, we avoid driving animation work that they cannot see.
    pub(crate) fn is_scrolled_to_bottom(&self) -> bool {
        self.view.is_scrolled_to_bottom()
    }

    // Detach the live tail before changing cells: their old count identifies the tail renderable.
    fn rebuild_renderables(&mut self, tail_renderable: Option<Box<dyn Renderable>>) {
        self.view.replace_renderables(Self::render_cells(
            &self.cells,
            self.highlight_cell,
            self.history_state,
        ));
        if let Some(tail) = tail_renderable {
            self.view.push_renderable(tail);
        }
    }

    /// Removes and returns the cached live-tail renderable, if present.
    ///
    /// The live tail is represented as a single optional renderable appended after the committed
    /// cell renderables, so this relies on the live tail always being the final entry in
    /// `view.renderables` when present.
    fn take_live_tail_renderable(&mut self) -> Option<Box<dyn Renderable>> {
        (self.view.renderables.len() > self.cells.len()).then(|| self.view.pop_renderable())?
    }

    fn live_tail_renderable(
        lines: Vec<HyperlinkLine>,
        has_prior_cells: bool,
        is_stream_continuation: bool,
    ) -> Box<dyn Renderable> {
        let mut renderable: Box<dyn Renderable> =
            Box::new(CachedRenderable::new(HyperlinkLinesRenderable { lines }));
        if has_prior_cells && !is_stream_continuation {
            renderable = Box::new(InsetRenderable::new(
                renderable,
                Insets::tlbr(
                    /*top*/ 1, /*left*/ 0, /*bottom*/ 0, /*right*/ 0,
                ),
            ));
        }
        renderable
    }

    fn render_hints(&self, area: Rect, buf: &mut Buffer) {
        let line1 = Rect::new(area.x, area.y, area.width, 1);
        let line2 = Rect::new(area.x, area.y.saturating_add(1), area.width, 1);
        render_navigation_hints(line1, buf, &self.view.keymap);

        let pairs: Vec<(Vec<ShortcutHint>, &str)> = vec![(
            first_or_empty(&self.view.keymap, "close", &self.view.keymap.close),
            "close",
        )];
        render_key_hints(line2, buf, &pairs);
    }

    pub(crate) fn render(&mut self, area: Rect, buf: &mut Buffer) {
        // Preserve following the tail before the composer changes the available height.
        if self.view.is_scrolled_to_bottom() {
            self.view.scroll_offset = usize::MAX;
        }
        let top_h = area.height.saturating_sub(3);
        let top = Rect::new(area.x, area.y, area.width, top_h);
        let bottom = Rect::new(area.x, area.y + top_h, area.width, 3);
        self.view.render(top, buf);
        self.render_history_state(top, buf);
        self.render_hints(bottom, buf);
    }

    fn render_history_state(&self, area: Rect, buf: &mut Buffer) {
        if area.height == 0 {
            return;
        }
        let label = match self.history_state {
            TranscriptHistoryState::Idle => return,
            TranscriptHistoryState::LoadingOlder | TranscriptHistoryState::LoadingBeginning => {
                " loading older history... "
            }
            TranscriptHistoryState::Partial => " partial history | PgUp for earlier ",
            TranscriptHistoryState::Failed => " history unavailable | PgUp to retry ",
            TranscriptHistoryState::Complete => " start of history ",
        };
        let width = (label.chars().count() as u16).min(area.width);
        let status_area = Rect::new(
            area.right().saturating_sub(width),
            area.y,
            width,
            /*height*/ 1,
        );
        Span::from(label).dim().render(status_area, buf);
    }
}

impl TranscriptOverlay {
    pub(crate) fn handle_event(&mut self, tui: &mut tui::Tui, event: TuiEvent) -> Result<()> {
        match event {
            TuiEvent::Key(key_event) => match key_event {
                e if self.view.keymap.close.is_pressed(e)
                    || self.view.keymap.close_transcript.is_pressed(e) =>
                {
                    self.is_done = true;
                    Ok(())
                }
                other => self.view.handle_key_event(tui, other),
            },
            TuiEvent::MouseScroll(event) => self.view.handle_mouse_scroll(tui, event),
            TuiEvent::MouseInteraction(_) => Ok(()),
            TuiEvent::Draw | TuiEvent::Resume | TuiEvent::Resize(_) | TuiEvent::FocusGained => {
                tui.draw(u16::MAX, |frame| {
                    self.render(frame.area(), frame.buffer);
                })?;
                Ok(())
            }
            _ => Ok(()),
        }
    }
    pub(crate) fn is_done(&self) -> bool {
        self.is_done
    }
}

pub(crate) struct StaticOverlay {
    view: PagerView,
    is_done: bool,
}

impl StaticOverlay {
    pub(crate) fn with_title(
        lines: Vec<Line<'static>>,
        title: String,
        keymap: PagerKeymap,
    ) -> Self {
        let paragraph = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false });
        Self::with_renderables(
            vec![Box::new(CachedRenderable::new(paragraph))],
            title,
            keymap,
        )
    }

    pub(crate) fn with_renderables(
        renderables: Vec<Box<dyn Renderable>>,
        title: String,
        keymap: PagerKeymap,
    ) -> Self {
        Self {
            view: PagerView::new(renderables, title, /*scroll_offset*/ 0, keymap),
            is_done: false,
        }
    }

    fn render_hints(&self, area: Rect, buf: &mut Buffer) {
        let line1 = Rect::new(area.x, area.y, area.width, 1);
        let line2 = Rect::new(area.x, area.y.saturating_add(1), area.width, 1);
        render_navigation_hints(line1, buf, &self.view.keymap);
        let pairs: Vec<(Vec<ShortcutHint>, &str)> = vec![(
            first_or_empty(&self.view.keymap, "close", &self.view.keymap.close),
            "close",
        )];
        render_key_hints(line2, buf, &pairs);
    }

    pub(crate) fn render(&mut self, area: Rect, buf: &mut Buffer) {
        let top_h = area.height.saturating_sub(3);
        let top = Rect::new(area.x, area.y, area.width, top_h);
        let bottom = Rect::new(area.x, area.y + top_h, area.width, 3);
        self.view.render(top, buf);
        self.render_hints(bottom, buf);
    }
}

impl StaticOverlay {
    pub(crate) fn handle_event(&mut self, tui: &mut tui::Tui, event: TuiEvent) -> Result<()> {
        match event {
            TuiEvent::Key(key_event) => match key_event {
                e if self.view.keymap.close.is_pressed(e) => {
                    self.is_done = true;
                    Ok(())
                }
                other => self.view.handle_key_event(tui, other),
            },
            TuiEvent::MouseScroll(event) => self.view.handle_mouse_scroll(tui, event),
            TuiEvent::MouseInteraction(_) => Ok(()),
            TuiEvent::Draw | TuiEvent::Resume | TuiEvent::Resize(_) | TuiEvent::FocusGained => {
                tui.draw(u16::MAX, |frame| {
                    self.render(frame.area(), frame.buffer);
                })?;
                Ok(())
            }
            _ => Ok(()),
        }
    }
    pub(crate) fn is_done(&self) -> bool {
        self.is_done
    }
}
