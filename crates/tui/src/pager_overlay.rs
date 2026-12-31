//! Static pagers and the shared scrollable layout used by the conversation viewport.

mod scrolling;

use crate::key_hint::KeyBinding;
use crate::key_hint::KeyBindingListExt;
use crate::key_hint::ShortcutHint;
use crate::keymap::PagerKeymap;
use crate::render::renderable::Renderable;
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
use scrolling::render_offset_content;
use std::io::Result;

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
}

/// Cached row offsets for retained renderables at one terminal width.
///
/// Offsets contain one entry per renderable boundary, beginning with zero. Appending content only
/// measures the new tail, while replacing content invalidates offsets from the changed index.
#[derive(Default)]
struct RenderableLayout {
    width: Option<u16>,
    offsets: Vec<usize>,
    /// Hidden prefix of a bottom-anchored conversation. Its offsets are zero until revealed.
    deferred: usize,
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
            self.offsets.resize(self.deferred + 1, 0);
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
        self.deferred = self.deferred.min(index);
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
        let index = index.min(self.renderables.len());
        let remove_count = remove_count.min(self.renderables.len().saturating_sub(index));
        let old_end = index.saturating_add(remove_count);
        if self.scroll_offset == usize::MAX {
            self.renderables.splice(index..old_end, renderables);
            self.layout.invalidate_from(/*index*/ 0);
            return;
        }
        self.layout.update(&self.renderables, width);
        if index < self.layout.deferred && old_end <= self.layout.deferred {
            // Older history can arrive in pages while the user reads a more recent message.
            self.layout.deferred = self.layout.deferred - remove_count + renderables.len();
            self.layout
                .offsets
                .splice(index..old_end, std::iter::repeat_n(0, renderables.len()));
            self.renderables.splice(index..old_end, renderables);
            return;
        }
        self.layout.deferred = self.layout.deferred.min(index);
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
        if new_height != old_height {
            for trailing in &mut self.layout.offsets[trailing_start..] {
                if new_height >= old_height {
                    *trailing = trailing.saturating_add(new_height - old_height);
                } else {
                    *trailing = trailing.saturating_sub(old_height - new_height);
                }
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
            if bottom <= viewport_top || bottom == top {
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
                self.reveal_above(usize::MAX);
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
            if rows > self.scroll_offset {
                self.reveal_above(rows.max(self.last_content_height.unwrap_or_default()));
            }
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
        if self.scroll_offset == usize::MAX
            && (self.layout.width != Some(area.width) || self.layout.offsets.len() <= 1)
        {
            self.layout.offsets.clear();
            self.layout.deferred = self.renderables.len();
        }
        let height = self.content_height(area.width);
        let required = usize::from(area.height).saturating_add(self.pending_rows_from_bottom);
        if height < required && area.width > 0 {
            self.reveal_above(required - height);
        }
        let content_height = self.layout.content_height();
        self.last_rendered_height = Some(content_height);
        if follow_bottom {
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
        if !self.view.is_scrolled_to_bottom() {
            // Restore the absolute offset before replacing the entire conversation.
            self.view.reveal_above(usize::MAX);
        }
        self.view.replace_renderables(renderables);
    }

    /// Reproject the same cells without losing the top visible item. A tool inside
    /// a newly collapsed run is represented by the first row of its group.
    pub(crate) fn replace_projection(&mut self, renderables: Vec<Box<dyn Renderable>>) {
        let view = &mut self.view;
        let Some(width) = view.layout.width.filter(|_| !view.is_scrolled_to_bottom()) else {
            view.replace_renderables(renderables);
            return;
        };
        view.content_height(width);
        let mut index = view
            .layout
            .offsets
            .partition_point(|offset| *offset <= view.scroll_offset)
            .saturating_sub(1);
        let row = view
            .scroll_offset
            .saturating_sub(view.layout.offsets[index]);
        view.replace_renderables(renderables);
        // The anchor identifies the first cell we need in the new projection. If it
        // disappeared into a collapsed group, reveal the preceding group header too.
        index = index.min(view.renderables.len().saturating_sub(1));
        view.layout.offsets.clear();
        view.layout.deferred = index;
        view.last_rendered_height = Some(view.content_height(width));
        if view.layout.offsets.get(index + 1) == Some(&0) {
            view.reveal_above(/*rows*/ 1);
        }
        let offsets = &view.layout.offsets;
        while index > 0 && offsets[index] == offsets[index + 1] {
            index -= 1;
        }
        view.scroll_offset = offsets[index].saturating_add(row).min(
            offsets
                .get(index + 1)
                .copied()
                .unwrap_or_default()
                .saturating_sub(1),
        );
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

pub(crate) struct Overlay {
    view: PagerView,
    is_done: bool,
}

impl Overlay {
    pub(crate) fn new_static_with_lines(
        lines: Vec<Line<'static>>,
        title: String,
        keymap: PagerKeymap,
    ) -> Self {
        let paragraph = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false });
        Self::new_static_with_renderables(
            vec![Box::new(CachedRenderable::new(paragraph))],
            title,
            keymap,
        )
    }

    pub(crate) fn new_static_with_renderables(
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

impl Overlay {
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
