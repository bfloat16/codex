//! Settings and task browsers share one terminal-sized canvas. Only inline
//! pickers paint a popup background and use the left margin for the cursor.
use crate::line_truncation::line_width;
use crate::width::display_width;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Stylize;
use ratatui::text::Line;

use super::selection_popup_common::render_menu_surface;
use crate::render::Insets;
use crate::render::RectExt as _;
use crate::wrapping::word_wrap_lines;

impl super::BottomPane {
    pub(super) fn full_screen_area(&self, area: Rect) -> Option<Rect> {
        self.has_full_screen_view().then(|| inset(area))
    }
}

pub(super) fn inset(area: Rect) -> Rect {
    area.inset(Insets::vh(
        /*vertical*/ u16::from(area.height >= 12),
        /*horizontal*/ u16::from(area.width >= 20) * 2,
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MenuSurface {
    Popup,
    FullScreen,
}

impl MenuSurface {
    pub(super) fn gutter(self) -> u16 {
        match self {
            Self::Popup => 2,
            Self::FullScreen => 0,
        }
    }

    pub(super) fn hints(self, hint: &Line<'static>, area: Rect) -> Vec<Line<'static>> {
        if self == Self::Popup || hint.width() <= usize::from(area.width) {
            return vec![hint.clone()];
        }
        let mut lines = word_wrap_lines([hint], usize::from(area.width.max(1)));
        lines.truncate(usize::from(area.height.saturating_sub(6).clamp(1, 3)));
        lines
    }

    /// Full-screen callers have already applied the outer margins. Reserve a
    /// separator above the hints when there is room for the list as well.
    pub(super) fn split(
        self,
        area: Rect,
        buf: &mut Buffer,
        footer_rows: u16,
    ) -> (Rect, Rect, Rect) {
        let footer_rows = footer_rows.min(area.height.saturating_sub(1));
        let outer = Rect {
            height: area.height - footer_rows,
            ..area
        };
        let gutter = self.gutter().min(area.width);
        let footer = Rect::new(
            area.x + gutter,
            outer.bottom(),
            area.width.saturating_sub(gutter),
            footer_rows,
        );
        let inner = match self {
            Self::Popup => render_menu_surface(outer, buf),
            Self::FullScreen => Rect {
                height: body_height(usize::from(area.height), usize::from(footer_rows)) as u16,
                ..outer
            },
        };
        (outer, inner, footer)
    }
}

pub(super) fn body_height(height: usize, footer: usize) -> usize {
    let remaining = height.saturating_sub(footer).max(1);
    remaining - usize::from(remaining >= 5 && footer > 0)
}

pub(super) fn with_footer(
    mut lines: Vec<Line<'static>>,
    footer: Vec<Line<'static>>,
    height: usize,
) -> Vec<Line<'static>> {
    let count = footer.len().min(height.saturating_sub(1));
    lines.resize(height.saturating_sub(count), Line::default());
    lines.extend(footer.into_iter().take(count));
    lines
}

pub(super) fn shortcuts(
    keys: Vec<(&'static str, &'static str)>,
    escape: &'static str,
    width: usize,
    height: usize,
) -> Vec<Line<'static>> {
    let escape_width = keys
        .iter()
        .find(|(key, _)| *key == escape)
        .map_or(0, |(key, action)| display_width(key) + 1 + action.len());
    // Keep each shortcut together, reserving space for Esc on the final line.
    let max_lines = height.saturating_sub(3).clamp(1, 3);
    let mut lines = Vec::new();
    let mut line = Line::default();
    let mut escape_pending = true;
    let mut keys = keys.into_iter().peekable();
    while let Some((key, action)) = keys.next() {
        let cost = display_width(key) + 1 + action.len();
        // Keep adjacent back and close hints together when both fit on a line.
        let group = if key == escape
            && let Some((next, label)) = keys.peek()
        {
            cost + 3 + display_width(next) + 1 + label.len()
        } else {
            cost
        };
        if !line.spans.is_empty()
            && line_width(&line) + 3 + group > width
            && lines.len() + 1 < max_lines
        {
            lines.push(std::mem::take(&mut line));
        }
        if key == escape {
            escape_pending = false;
        }
        let reserve = if lines.len() + 1 == max_lines && escape_pending {
            3 + escape_width
        } else {
            0
        };
        let gap = if line.spans.is_empty() { 0 } else { 3 };
        if line_width(&line) + gap + cost + reserve > width && key != escape {
            continue;
        }
        if gap > 0 {
            line.spans.push(" · ".dim());
        }
        line.spans.extend([key.bold(), format!(" {action}").dim()]);
    }
    lines.push(line);
    lines
}
