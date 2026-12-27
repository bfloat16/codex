use ratatui::text::Line;
use ratatui::text::Span;
use unicode_segmentation::UnicodeSegmentation;

use crate::width::display_width;

pub(crate) fn line_width(line: &Line<'_>) -> usize {
    spans_width(&line.spans)
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|span| display_width(span.content.as_ref()))
        .sum()
}

pub(crate) fn truncate_line_to_width(line: Line<'static>, max_width: usize) -> Line<'static> {
    if max_width == 0 {
        return Line::from(Vec::<Span<'static>>::new());
    }

    let Line {
        style,
        alignment,
        spans,
    } = line;
    let mut used = 0usize;
    let mut spans_out: Vec<Span<'static>> = Vec::with_capacity(spans.len());

    for span in spans {
        let span_width = display_width(span.content.as_ref());

        if span_width == 0 {
            spans_out.push(span);
            continue;
        }

        if used >= max_width {
            break;
        }

        if used + span_width <= max_width {
            used += span_width;
            spans_out.push(span);
            continue;
        }

        let style = span.style;
        let text = span.content.as_ref();
        let mut end_idx = 0usize;
        for (idx, grapheme) in text.grapheme_indices(/*is_extended*/ true) {
            let grapheme_width = display_width(grapheme);
            if used + grapheme_width > max_width {
                break;
            }
            end_idx = idx + grapheme.len();
            used += grapheme_width;
        }

        if end_idx > 0 {
            spans_out.push(Span::styled(text[..end_idx].to_string(), style));
        }

        break;
    }

    Line {
        style,
        alignment,
        spans: spans_out,
    }
}

/// Truncate a styled line to `max_width` and append an ellipsis on overflow.
///
/// Intended for short UI rows. This preserves a fast no-overflow path (width
/// pre-scan + return original line unchanged) and uses `truncate_line_to_width`
/// for the overflow case.
/// Performance should be reevaluated if using this method in loops/over larger content in the future.
pub(crate) fn truncate_line_with_ellipsis_if_overflow(
    line: Line<'static>,
    max_width: usize,
) -> Line<'static> {
    if max_width == 0 {
        return Line::from(Vec::<Span<'static>>::new());
    }

    if line_width(&line) <= max_width {
        return line;
    }

    let truncated = truncate_line_to_width(line, max_width.saturating_sub(1));
    let Line {
        style,
        alignment,
        mut spans,
    } = truncated;
    let ellipsis_style = spans.last().map(|span| span.style).unwrap_or_default();
    spans.push(Span::styled("…", ellipsis_style));
    Line {
        style,
        alignment,
        spans,
    }
}

/// Builds a single styled line from `prefix`, a flexible `middle` span (such as a task
/// description, shell command, or task ID), and `suffix`, truncating `middle` with `"…"`
/// only when the combined display width exceeds `max_width`.
///
/// When the full line fits within `max_width`, no ellipsis is inserted. When it overflows,
/// `middle` shrinks to use all remaining columns between `prefix` and `suffix` so trailing
/// metadata stays visible; if `prefix` and `suffix` alone leave no room for at least one
/// grapheme of `middle` plus `"…"`, the full line falls back to right-edge truncation.
pub(crate) fn fit_line_with_flexible_middle(
    mut prefix: Vec<Span<'static>>,
    middle: Span<'static>,
    suffix: Vec<Span<'static>>,
    max_width: usize,
) -> Line<'static> {
    if max_width == 0 {
        return Line::from(Vec::<Span<'static>>::new());
    }

    let prefix_width = spans_width(&prefix);
    let middle_width = display_width(middle.content.as_ref());
    let suffix_width = spans_width(&suffix);

    if prefix_width
        .saturating_add(middle_width)
        .saturating_add(suffix_width)
        <= max_width
    {
        prefix.push(middle);
        prefix.extend(suffix);
        return Line::from(prefix);
    }

    let available_middle = max_width.saturating_sub(prefix_width.saturating_add(suffix_width));
    if available_middle >= 2 && middle_width > 0 {
        let budget = available_middle.saturating_sub(1);
        let text = middle.content.as_ref();
        let mut used = 0usize;
        let mut end_idx = 0usize;
        for (idx, grapheme) in text.grapheme_indices(/*is_extended*/ true) {
            let grapheme_width = display_width(grapheme);
            if used + grapheme_width > budget {
                break;
            }
            used += grapheme_width;
            end_idx = idx + grapheme.len();
        }
        if end_idx > 0 {
            let slice = &text[..end_idx];
            let trimmed = slice.trim_end();
            let kept = if trimmed.is_empty() { slice } else { trimmed };
            prefix.push(Span::styled(format!("{kept}…"), middle.style));
            prefix.extend(suffix);
            return Line::from(prefix);
        }
    }

    prefix.push(middle);
    prefix.extend(suffix);
    truncate_line_with_ellipsis_if_overflow(Line::from(prefix), max_width)
}

/// Truncate `text` to fit within `max_width` terminal display columns, appending `"…"`
/// only when `display_width(text) > max_width`.
pub(crate) fn truncate_str_to_width(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    if display_width(text) <= max_width {
        return text.to_string();
    }
    if max_width == 1 {
        return "…".to_string();
    }

    let budget = max_width - 1;
    let mut used = 0usize;
    let mut end_idx = 0usize;
    for (idx, grapheme) in text.grapheme_indices(/*is_extended*/ true) {
        let grapheme_width = display_width(grapheme);
        if used + grapheme_width > budget {
            break;
        }
        used += grapheme_width;
        end_idx = idx + grapheme.len();
    }

    let mut out = String::with_capacity(end_idx + "…".len());
    out.push_str(&text[..end_idx]);
    out.push('…');
    out
}

#[cfg(test)]
#[path = "../test/line_truncation_tests.rs"]
mod tests;
