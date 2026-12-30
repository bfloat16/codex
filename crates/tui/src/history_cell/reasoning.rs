//! Reasoning participates in activity groups, but its body is only a detail view.
use super::*;

#[derive(Debug)]
pub(crate) struct ReasoningCell {
    text: String,
    elapsed: Option<Duration>,
    cwd: PathBuf,
}

impl ReasoningCell {
    /// Clamp a single burst before combining it with other bursts in the same group.
    pub(crate) fn with_elapsed(mut self, elapsed: Duration) -> Self {
        self.elapsed = Some(elapsed.min(Duration::from_secs(/*secs*/ 600)));
        self
    }

    pub(crate) fn with_duration_ms(self, duration_ms: Option<i64>) -> Self {
        match duration_ms.and_then(|ms| u64::try_from(ms).ok()) {
            Some(ms) => self.with_elapsed(Duration::from_millis(ms)),
            None => self,
        }
    }

    /// Providers may mirror raw text into the summary. Prefer one complete source,
    /// falling back to the summary for encrypted or summary-only responses.
    pub(crate) fn from_parts(summary: &[String], content: &[String], cwd: &Path) -> Option<Self> {
        let text = [content, summary].into_iter().find_map(|parts| {
            let text = parts
                .iter()
                .map(|s| s.trim())
                .filter(|part| !matches!(*part, "" | "<!-- -->"))
                .collect::<Vec<_>>()
                .join("\n\n");
            (!text.is_empty()).then_some(text)
        })?;
        Some(Self {
            text,
            elapsed: None,
            cwd: cwd.to_path_buf(),
        })
    }
}

impl HistoryCell for ReasoningCell {
    fn tool_activity(&self) -> Option<ToolActivity> {
        Some(ToolActivity {
            thought: true,
            thought_duration: self.elapsed,
            ..Default::default()
        })
    }

    fn display_lines(&self, _width: u16) -> Vec<Line<'static>> {
        Vec::new()
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        Vec::new()
    }

    fn transcript_lines(&self, width: u16) -> Vec<Line<'static>> {
        visible_lines(self.transcript_hyperlink_lines(width))
    }

    fn transcript_hyperlink_lines(&self, width: u16) -> Vec<HyperlinkLine> {
        let mut lines = crate::markdown::render_markdown_agent_with_links_cwd_and_visualizations(
            &self.text,
            Some(usize::from(width.saturating_sub(2).max(1))),
            Some(&self.cwd),
            /*inline_visualization_context*/ None,
        );
        let style = crate::style::reasoning_style().not_dim();
        for line in &mut lines {
            // Markdown and wrapping can supply per-span colors that override the line.
            for span in &mut line.line.spans {
                span.style = span.style.patch(style);
            }
        }
        prefix_hyperlink_lines(lines, "∴ ".set_style(style), "  ".into())
    }
}
