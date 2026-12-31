//! Index logical lines by their terminal rows so scrolling never wraps the hidden prefix again.

use super::*;
use ratatui::style::Style;
use std::collections::VecDeque;

/// Keep recent layouts local to the viewport. Eviction leaves the cheap height on the renderable.
#[derive(Default)]
pub(super) struct RecentLayouts {
    layouts: VecDeque<Rc<CellLayout>>,
    bytes: usize,
}

const MAX_LAYOUT_BYTES: usize = 8 * 1024 * 1024;
const MAX_LAYOUTS: usize = 128;

#[derive(PartialEq, Eq)]
struct LayoutKey {
    width: u16,
    theme: u64,
    fg: Option<(u8, u8, u8)>,
    bg: Option<(u8, u8, u8)>,
}

impl LayoutKey {
    fn current(width: u16) -> Self {
        Self {
            width,
            theme: crate::render::highlight::syntax_theme_revision(),
            fg: crate::terminal_palette::default_fg(),
            bg: crate::terminal_palette::default_bg(),
        }
    }
}

pub(super) struct CellLayout {
    key: LayoutKey,
    lines: Vec<HyperlinkLine>,
    // Exclusive bottom row of each logical line, including soft wraps.
    bottoms: Vec<usize>,
    bytes: usize,
}

impl CellLayout {
    pub(super) fn new(width: u16, lines: Vec<HyperlinkLine>) -> Self {
        let mut bytes =
            lines.capacity() * size_of::<HyperlinkLine>() + lines.len() * size_of::<usize>();
        let mut bottom = 0;
        let mut bottoms = Vec::with_capacity(lines.len());
        for line in &lines {
            let spans = &line.line.spans;
            let text_bytes: usize = spans.iter().map(|span| span.content.len()).sum();
            bytes += text_bytes
                + size_of_val(spans.as_slice())
                + size_of_val(line.hyperlinks.as_slice());
            bytes += line
                .hyperlinks
                .iter()
                .map(|link| link.destination.len())
                .sum::<usize>();
            // UTF-8 byte length bounds terminal columns. Delegate ambiguous cases to the same
            // wrapper used for painting, including wide glyphs, whitespace and narrow terminals.
            bottom += if text_bytes <= usize::from(width) {
                1
            } else {
                HyperlinkParagraph::new(std::slice::from_ref(line), Style::default())
                    .line_count(width)
            };
            bottoms.push(bottom);
        }
        Self {
            key: LayoutKey::current(width),
            lines,
            bottoms,
            bytes,
        }
    }

    pub(super) fn height(&self) -> u16 {
        self.bottoms
            .last()
            .copied()
            .unwrap_or_default()
            .try_into()
            .unwrap_or(u16::MAX)
    }

    pub(super) fn paint(&self, area: Rect, buf: &mut Buffer, offset: u16, style: Style) {
        let top = usize::from(offset);
        let start = self.bottoms.partition_point(|bottom| *bottom <= top);
        let row = if start == 0 {
            0
        } else {
            self.bottoms[start - 1]
        };
        // Each logical line occupies at least one row. Keep the partial first line intact so
        // Ratatui and OSC 8 annotations see exactly the same wrap boundaries.
        let end = (start + usize::from(area.height)).min(self.lines.len());
        HyperlinkParagraph::new(&self.lines[start..end], style)
            .scroll((top - row) as u16)
            .render(area, buf);
    }
}

// Live tail layouts are rebuilt by sync_live_tail on width or revision changes.
impl Renderable for CellLayout {
    fn render(&self, area: Rect, buf: &mut Buffer) {
        self.paint(area, buf, /*offset*/ 0, Style::default());
    }

    fn desired_height(&self, _width: u16) -> u16 {
        self.height()
    }

    fn render_scrolled(&self, area: Rect, buf: &mut Buffer, scroll_offset: u16) -> bool {
        self.paint(area, buf, scroll_offset, Style::default());
        true
    }
}

impl ConversationCellRenderable {
    pub(super) fn layout(&self, width: u16) -> Rc<CellLayout> {
        if let Some(layout) = self.layout.borrow().upgrade()
            && layout.key == LayoutKey::current(width)
        {
            return layout;
        }
        let lines = self
            .cell
            .display_hyperlink_lines_for_mode(width, self.render_mode);
        let layout = Rc::new(CellLayout::new(width, lines));
        if self.cell.has_stable_transcript_height()
            && self.cell.transcript_animation_tick().is_none()
            && layout.bytes <= MAX_LAYOUT_BYTES
        {
            let mut recent = self.recent.borrow_mut();
            while recent.bytes + layout.bytes > MAX_LAYOUT_BYTES
                || recent.layouts.len() >= MAX_LAYOUTS
            {
                let Some(old) = recent.layouts.pop_front() else {
                    break;
                };
                recent.bytes -= old.bytes;
            }
            recent.bytes += layout.bytes;
            recent.layouts.push_back(layout.clone());
            self.layout.replace(Rc::downgrade(&layout));
        }
        layout
    }
}
