//! Scrolling fallback for generic pager content.
use crate::render::renderable::Renderable;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

impl super::PagerContent {
    /// Align a freshly expanded item with the bottom of the conversation viewport.
    pub(crate) fn scroll_to_item_bottom(&mut self, index: usize, area: Rect) {
        let view = &mut self.view;
        let height = usize::from(area.height);
        view.content_height(area.width);
        let end = index + 1;
        // Earlier rows may still be unmeasured when expanding near the top of the screen.
        view.reveal_above(height.saturating_sub(view.layout.offsets[end]));
        view.scroll_offset = view.layout.offsets[end].saturating_sub(height);
        view.pending_rows_from_bottom = 0;
    }
}

impl super::PagerView {
    /// Extend the measured suffix without moving the visible rows. Static pagers always
    /// have a complete layout.
    pub(super) fn reveal_above(&mut self, rows: usize) {
        let Some(width) = self.layout.width else {
            return;
        };
        let layout = &mut self.layout;
        let end = layout.deferred;
        let mut added = 0;
        while layout.deferred > 0 && added < rows {
            layout.deferred -= 1;
            let index = layout.deferred;
            added += usize::from(self.renderables[index].desired_height(width));
            // Store distances from the old boundary until the new origin is known.
            layout.offsets[index] = added;
        }
        if added == 0 {
            return;
        }
        for offset in &mut layout.offsets[layout.deferred..end] {
            *offset = added - *offset;
        }
        for offset in &mut layout.offsets[end..] {
            *offset += added;
        }
        self.scroll_offset = self.scroll_offset.saturating_add(added);
        if let Some(height) = &mut self.last_rendered_height {
            *height += added;
        }
    }
}

/// Render visible rows directly when supported, preserving the legacy scratch-buffer fallback.
pub(super) fn render_offset_content(
    area: Rect,
    buf: &mut Buffer,
    renderable: &dyn Renderable,
    scroll_offset: u16,
) -> u16 {
    let height = renderable.desired_height(area.width);
    let copy_height = area.height.min(height.saturating_sub(scroll_offset));
    if copy_height == 0 {
        return 0;
    }

    let visible_area = Rect::new(area.x, area.y, area.width, copy_height);
    if renderable.render_scrolled(visible_area, buf, scroll_offset) {
        return copy_height;
    }

    let mut tall_buf = Buffer::empty(Rect::new(
        /*x*/ 0,
        /*y*/ 0,
        area.width,
        scroll_offset + copy_height,
    ));
    renderable.render(*tall_buf.area(), &mut tall_buf);
    for y in 0..copy_height {
        let src_y = y + scroll_offset;
        for x in 0..area.width {
            buf[(area.x + x, area.y + y)] = tall_buf[(x, src_y)].clone();
        }
    }

    copy_height
}
