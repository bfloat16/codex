//! Unattended deletion prompts fail closed. Only a displayed request owns a
//! deadline, and interacting with it leaves the decision to the user.

use std::ops::Range;

use ratatui::style::Color;
use ratatui::style::Modifier;
use ratatui::style::Style;

use super::*;

const INPUT_GRACE: Duration = Duration::from_millis(150);
const RESPONSE_WINDOW: Duration = Duration::from_secs(120);
const MAX_UNANSWERED: u8 = 3;

/// Highlights matched deletion tokens or substrings inside syntax-highlighted command lines
/// while preserving the existing styling of all surrounding spans.
pub(super) fn highlight_deletion_matches(
    lines: Vec<Line<'static>>,
    reason: &str,
) -> Vec<Line<'static>> {
    let Some(pattern) = extract_backtick_pattern(reason) else {
        return lines;
    };
    let is_inline_script = reason.contains("inline script uses");
    let is_powershell_method = reason.contains("PowerShell");

    lines
        .into_iter()
        .map(|line| highlight_line_matches(line, pattern, is_inline_script, is_powershell_method))
        .collect()
}

fn extract_backtick_pattern(reason: &str) -> Option<&str> {
    let start = reason.find('`')? + 1;
    let end = reason[start..].find('`')? + start;
    let pattern = &reason[start..end];
    (!pattern.is_empty()).then_some(pattern)
}

fn highlight_line_matches(
    line: Line<'static>,
    pattern: &str,
    is_inline_script: bool,
    is_powershell_method: bool,
) -> Line<'static> {
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    let ranges = find_match_ranges(&text, pattern, is_inline_script, is_powershell_method);
    if ranges.is_empty() {
        return line;
    }

    let highlight_style = Style::default()
        .fg(Color::Red)
        .add_modifier(Modifier::BOLD | Modifier::REVERSED);
    let mut new_spans: Vec<Span<'static>> = Vec::with_capacity(line.spans.len() + ranges.len() * 2);
    let mut span_offset = 0usize;

    for span in line.spans {
        let content = span.content.into_owned();
        let span_len = content.len();
        let span_start = span_offset;
        let span_end = span_start + span_len;
        span_offset = span_end;

        let mut cursor = span_start;
        for range in &ranges {
            if range.end <= cursor {
                continue;
            }
            if range.start >= span_end {
                break;
            }
            let hl_start = range.start.max(cursor);
            let hl_end = range.end.min(span_end);
            if hl_start > cursor {
                let slice = content[cursor - span_start..hl_start - span_start].to_string();
                new_spans.push(Span::styled(slice, span.style));
            }
            if hl_end > hl_start {
                let slice = &content[hl_start - span_start..hl_end - span_start];
                if let Some(prev) = new_spans.last_mut()
                    && prev.style == highlight_style
                {
                    prev.content.to_mut().push_str(slice);
                } else {
                    new_spans.push(Span::styled(slice.to_string(), highlight_style));
                }
            }
            cursor = hl_end;
        }
        if cursor < span_end {
            let slice = content[cursor - span_start..].to_string();
            new_spans.push(Span::styled(slice, span.style));
        }
    }

    Line {
        spans: new_spans,
        style: line.style,
        alignment: line.alignment,
    }
}

fn find_match_ranges(
    text: &str,
    pattern: &str,
    is_inline_script: bool,
    is_powershell_method: bool,
) -> Vec<Range<usize>> {
    if is_inline_script {
        return find_substring_ranges(text, pattern, /*case_insensitive*/ false);
    }
    if is_powershell_method
        || pattern.contains('.')
        || pattern.contains('(')
        || pattern.contains(':')
    {
        return find_substring_ranges(text, pattern, /*case_insensitive*/ true);
    }

    // First try matching the full pattern as a bounded phrase (e.g. `rm`, `git rm`, `gio trash`).
    let whole = find_token_ranges(text, pattern);
    if !whole.is_empty() {
        return whole;
    }

    // For multi-word patterns whose tokens may be separated by flags/paths (e.g.
    // `git -C repo rm file`, `git clean -fd`, `find . -name '*.tmp' -delete`, `find . -exec rm {} +`),
    // highlight the individual deletion-triggering tokens.
    let mut ranges = Vec::new();
    match pattern {
        "git rm" => ranges.extend(find_token_ranges(text, "rm")),
        "git clean -f" => {
            ranges.extend(find_token_ranges(text, "clean"));
            ranges.extend(find_short_flag_ranges(text, 'f'));
            ranges.extend(find_token_ranges(text, "--force"));
        }
        "gio trash" => ranges.extend(find_token_ranges(text, "trash")),
        "find -delete" => ranges.extend(find_token_ranges(text, "-delete")),
        _ if pattern.starts_with("find ") => {
            for token in pattern.split_whitespace().skip(1) {
                ranges.extend(find_token_ranges(text, token));
            }
        }
        _ => {
            for token in pattern.split_whitespace() {
                ranges.extend(find_token_ranges(text, token));
            }
        }
    }
    merge_ranges(ranges)
}

fn find_substring_ranges(text: &str, needle: &str, case_insensitive: bool) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    if !case_insensitive {
        return text
            .match_indices(needle)
            .map(|(start, m)| start..start + m.len())
            .collect();
    }
    // ASCII case-insensitive scan preserves exact byte offsets into `text` even when `text`
    // contains non-ASCII UTF-8 characters.
    let text_bytes = text.as_bytes();
    let needle_bytes = needle.as_bytes();
    if needle_bytes.len() > text_bytes.len() {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut i = 0;
    while i + needle_bytes.len() <= text_bytes.len() {
        if text.is_char_boundary(i)
            && text.is_char_boundary(i + needle_bytes.len())
            && text_bytes[i..i + needle_bytes.len()].eq_ignore_ascii_case(needle_bytes)
        {
            ranges.push(i..i + needle_bytes.len());
            i += needle_bytes.len();
        } else {
            i += 1;
        }
    }
    ranges
}

fn find_token_ranges(text: &str, token: &str) -> Vec<Range<usize>> {
    find_substring_ranges(text, token, /*case_insensitive*/ true)
        .into_iter()
        .filter(|range| has_token_boundaries(text, range.start, range.end))
        .collect()
}

fn find_short_flag_ranges(text: &str, flag_char: char) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut offset = 0;
    for part in text.split_whitespace() {
        if let Some(rel) = text[offset..].find(part) {
            let start = offset + rel;
            let end = start + part.len();
            offset = end;
            if part.starts_with('-')
                && !part.starts_with("--")
                && part.len() >= 2
                && part[1..].chars().all(|c| c.is_ascii_alphabetic())
                && part[1..].contains(flag_char)
            {
                ranges.push(start..end);
            }
        }
    }
    ranges
}

fn has_token_boundaries(text: &str, start: usize, end: usize) -> bool {
    let is_token_char = |ch: char| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-';
    let left_ok = text[..start]
        .chars()
        .next_back()
        .is_none_or(|ch| !is_token_char(ch));
    let right_ok = text[end..]
        .chars()
        .next()
        .is_none_or(|ch| !is_token_char(ch));
    left_ok && right_ok
}

fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    if ranges.len() <= 1 {
        return ranges;
    }
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

impl ApprovalRequest {
    pub(super) fn is_deletion(&self) -> bool {
        match self {
            Self::Exec(request) => {
                request.kind == CommandExecutionApprovalKind::Command
                    && request.network_approval_context.is_none()
                    && request
                        .reason
                        .as_deref()
                        .is_some_and(is_file_deletion_reason)
            }
            Self::ApplyPatch(request) => {
                request
                    .reason
                    .as_deref()
                    .is_some_and(is_file_deletion_reason)
                    || request
                        .changes
                        .values()
                        .any(|change| matches!(change, FileChange::Delete { .. }))
            }
            Self::Permissions(_) | Self::McpElicitation(_) => false,
        }
    }
}

impl ApprovalOverlay {
    pub(super) fn arm_deletion_timer(&mut self, request: &ApprovalRequest, now: Instant) {
        let shown = request.is_deletion().then_some(now);
        self.deletion_accept_after = shown.map(|start| start + INPUT_GRACE);
        self.deletion_deadline = shown.map(|start| {
            if self.unanswered_deletions.get() >= MAX_UNANSWERED {
                start
            } else {
                start + RESPONSE_WINDOW
            }
        });
    }

    pub(super) fn deletion_notice(&self, now: Instant) -> Option<Line<'static>> {
        let left = self.deletion_deadline?.saturating_duration_since(now);
        let seconds = left.as_millis().div_ceil(1000);
        let minutes = seconds / 60;
        let seconds = seconds % 60;
        let message = format!(
            "⚠ Codex will automatically block this deletion in {minutes}:{seconds:02} if you don't respond."
        );
        Some(Line::from(message.fg(crate::style::warning_color())))
    }

    pub(super) fn note_approval_input(&mut self) -> bool {
        self.countdown = None;
        if self.deletion_deadline.take().is_none() {
            return false;
        }
        self.unanswered_deletions.set(0);
        self.list.footer_note = None;
        true
    }

    pub(super) fn expire_deletion(&mut self, now: Instant) -> bool {
        let mut expired = false;
        while !self.done
            && self
                .deletion_deadline
                .is_some_and(|deadline| now >= deadline)
        {
            let Some(request) = self.current_request.as_ref() else {
                break;
            };
            // A timeout is a refusal, never a user choice or a turn cancellation.
            let thread_id = request.thread_id();
            match request {
                ApprovalRequest::Exec(exec) => self.app_event_tx.exec_approval(
                    thread_id,
                    exec.id.clone(),
                    CommandExecutionApprovalDecision::Decline,
                ),
                ApprovalRequest::ApplyPatch(patch) => self.app_event_tx.patch_approval(
                    thread_id,
                    patch.id.clone(),
                    FileChangeApprovalDecision::Decline,
                ),
                ApprovalRequest::Permissions(_) | ApprovalRequest::McpElicitation(_) => break,
            }
            let count = self.unanswered_deletions.get();
            let message = if count >= MAX_UNANSWERED {
                "Codex blocked this deletion after three unanswered deletion requests."
            } else {
                self.unanswered_deletions.set(count + 1);
                "Codex blocked this deletion because the approval request timed out."
            };
            self.app_event_tx.send(AppEvent::InsertHistoryCell(Box::new(
                history_cell::new_warning_event(message.to_owned()),
            )));
            expired = true;
            self.current_complete = true;
            self.advance_queue(now);
        }
        expired
    }
}

#[cfg(test)]
#[path = "deletion_tests.rs"]
mod tests;
