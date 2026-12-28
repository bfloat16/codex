//! Image-viewing and image-generation transcript cells.

use super::*;
use codex_utils_path_uri::LegacyAppPathString;

const IMAGE_PROMPT_COMPACT_MAX_CHARS: usize = 120;

/// Transcript cell for a `view_image` tool call.
#[derive(Debug)]
pub(crate) struct ViewImageCell {
    display_path: String,
}

impl ViewImageCell {
    pub(crate) fn new(path: LegacyAppPathString, cwd: &Path) -> Self {
        let display_path = path
            .to_inferred_path_uri()
            .and_then(|path| path.to_abs_path().ok())
            .map(|path| display_path_for(path.as_path(), cwd))
            .unwrap_or_else(|| path.into_string());
        Self { display_path }
    }
}

impl HistoryCell for ViewImageCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        let heading = Line::from(vec!["● ".dim(), "Viewed Image".bold()]);
        let path_line = Line::from(self.display_path.clone().dim());
        let wrapped = adaptive_wrap_line(
            &path_line,
            RtOptions::new(usize::from(width).saturating_sub(4).max(1))
                .initial_indent("".into())
                .subsequent_indent("".into()),
        );
        let mut lines = vec![heading];
        lines.extend(prefix_lines(
            wrapped.iter().map(line_to_static).collect(),
            "  └ ".dim(),
            "    ".into(),
        ));
        lines
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        vec![
            Line::from("Viewed Image"),
            Line::from(self.display_path.clone()),
        ]
    }

    fn tool_activity(&self) -> Option<ToolActivity> {
        Some(ToolActivity {
            call_count: 1,
            viewed_images: 1,
            ..ToolActivity::default()
        })
    }

    fn tool_group_preview_lines(&self) -> Vec<Line<'static>> {
        vec![
            vec![
                "Viewed".cyan(),
                " ".into(),
                self.display_path.clone().into(),
            ]
            .into(),
        ]
    }
}

/// Transcript cell for an `image_generation` tool call.
#[derive(Debug)]
pub(crate) struct ImageGenerationCell {
    call_id: String,
    status: Option<String>,
    revised_prompt: Option<String>,
    saved_path: Option<AbsolutePathBuf>,
    start_time: Instant,
    completed_at: Option<Instant>,
    animations_enabled: bool,
}

impl ImageGenerationCell {
    pub(crate) fn new_active(call_id: String, animations_enabled: bool) -> Self {
        Self {
            call_id,
            status: None,
            revised_prompt: None,
            saved_path: None,
            start_time: Instant::now(),
            completed_at: None,
            animations_enabled,
        }
    }

    pub(crate) fn new_completed(
        call_id: String,
        status: String,
        revised_prompt: Option<String>,
        saved_path: Option<AbsolutePathBuf>,
    ) -> Self {
        Self {
            call_id,
            status: Some(status),
            revised_prompt,
            saved_path,
            start_time: Instant::now(),
            completed_at: Some(Instant::now()),
            animations_enabled: false,
        }
    }

    pub(crate) fn call_id(&self) -> &str {
        &self.call_id
    }

    pub(crate) fn is_running(&self) -> bool {
        self.status.is_none()
    }

    pub(crate) fn complete(
        &mut self,
        status: String,
        revised_prompt: Option<String>,
        saved_path: Option<AbsolutePathBuf>,
    ) {
        self.status = Some(status);
        self.revised_prompt = revised_prompt;
        self.saved_path = saved_path;
        self.completed_at = Some(Instant::now());
    }

    pub(crate) fn mark_failed(&mut self) {
        if self.status.is_none() {
            self.status = Some("failed".to_string());
            self.completed_at = Some(Instant::now());
        }
    }

    fn is_failed(&self) -> bool {
        self.status.as_deref() == Some("failed")
    }

    fn saved_path_display(&self) -> Option<String> {
        self.saved_path.as_ref().map(|saved_path| {
            Url::from_file_path(saved_path.as_path())
                .map(|url| url.to_string())
                .unwrap_or_else(|_| saved_path.display().to_string())
        })
    }

    fn render_lines(&self, width: u16, compact: bool) -> Vec<Line<'static>> {
        let wrap_width = usize::from(width).saturating_sub(4).max(1);
        if self.is_running() {
            let bullet = activity_indicator(
                Some(self.start_time),
                MotionMode::from_animations_enabled(self.animations_enabled),
                ReducedMotionIndicator::StaticBullet,
            )
            .unwrap_or_else(|| "●".dim());
            return vec![Line::from(vec![
                bullet,
                " ".into(),
                "Generating image…".bold(),
            ])];
        }

        let heading = if self.is_failed() {
            vec!["✗ ".red().bold(), "Image generation failed".bold()].into()
        } else {
            vec!["● ".dim(), "Generated Image:".bold()].into()
        };
        let mut lines: Vec<Line<'static>> = vec![heading];

        let raw_detail = self
            .revised_prompt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.call_id);
        let detail = if compact {
            let collapsed = raw_detail.split_whitespace().collect::<Vec<_>>().join(" ");
            truncate_text(&collapsed, IMAGE_PROMPT_COMPACT_MAX_CHARS)
        } else {
            raw_detail.to_string()
        };
        if !detail.is_empty() {
            let detail_line = Line::from(detail.dim());
            let wrapped = adaptive_wrap_line(
                &detail_line,
                RtOptions::new(wrap_width)
                    .initial_indent("".into())
                    .subsequent_indent("".into()),
            );
            lines.extend(prefix_lines(
                wrapped.iter().map(line_to_static).collect(),
                "  └ ".dim(),
                "    ".into(),
            ));
        }

        if let Some(saved_path) = self.saved_path_display() {
            let saved_line = Line::from(vec!["Saved to: ".dim(), saved_path.into()]);
            let wrapped = adaptive_wrap_line(
                &saved_line,
                RtOptions::new(wrap_width)
                    .initial_indent("".into())
                    .subsequent_indent("".into()),
            );
            lines.extend(prefix_lines(
                wrapped.iter().map(line_to_static).collect(),
                "  └ ".dim(),
                "    ".into(),
            ));
        }

        lines
    }
}

impl HistoryCell for ImageGenerationCell {
    fn display_lines(&self, width: u16) -> Vec<Line<'static>> {
        self.render_lines(width, /*compact*/ true)
    }

    fn transcript_lines(&self, width: u16) -> Vec<Line<'static>> {
        self.render_lines(width, /*compact*/ false)
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        if self.is_running() {
            return vec![Line::from("Generating image…")];
        }
        let mut lines = vec![Line::from(if self.is_failed() {
            "Image generation failed"
        } else {
            "Generated Image:"
        })];
        let detail = self
            .revised_prompt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.call_id);
        lines.push(Line::from(detail.to_string()));
        if let Some(saved_path) = self.saved_path_display() {
            lines.push(Line::from(format!("Saved to: {saved_path}")));
        }
        lines
    }

    fn tool_activity(&self) -> Option<ToolActivity> {
        Some(ToolActivity {
            call_count: 1,
            generated_images: 1,
            failed: usize::from(self.is_failed()),
            ..ToolActivity::default()
        })
    }

    fn tool_group_preview_lines(&self) -> Vec<Line<'static>> {
        if self.is_running() {
            return vec![vec!["Generating".cyan(), " image…".into()].into()];
        }
        let mut spans = if self.is_failed() {
            vec!["Image generation".red(), " failed".into()]
        } else {
            vec!["Generated".cyan(), " image".into()]
        };
        if let Some(prompt) = self
            .revised_prompt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let collapsed = crate::text_formatting::collapse_inline(prompt);
            spans.extend([": ".into(), collapsed.into()]);
        }
        vec![spans.into()]
    }

    fn tool_group_preview_is_active(&self) -> bool {
        self.is_running()
    }

    fn tool_group_previews(&self) -> Vec<ToolPreview> {
        self.tool_group_preview_lines()
            .into_iter()
            .map(|line| ToolPreview {
                line,
                running: self.is_running(),
                completed_at: self.completed_at,
            })
            .collect()
    }

    fn tool_render_state(&self, now: Instant) -> ToolRenderState {
        ToolRenderState {
            running: self.is_running(),
            next_expiry: self
                .completed_at
                .map(|at| at + TOOL_COMPLETION_RETENTION)
                .filter(|at| *at > now),
            ..ToolRenderState::default()
        }
    }

    fn transcript_animation_tick(&self) -> Option<u64> {
        if !self.animations_enabled || !self.is_running() {
            return None;
        }
        Some((self.start_time.elapsed().as_millis() / 50) as u64)
    }
}

pub(crate) fn new_view_image_tool_call(path: LegacyAppPathString, cwd: &Path) -> ViewImageCell {
    ViewImageCell::new(path, cwd)
}

pub(crate) fn new_active_image_generation_call(
    call_id: String,
    animations_enabled: bool,
) -> ImageGenerationCell {
    ImageGenerationCell::new_active(call_id, animations_enabled)
}

pub(crate) fn new_image_generation_call(
    call_id: String,
    status: &str,
    revised_prompt: Option<String>,
    saved_path: Option<AbsolutePathBuf>,
) -> ImageGenerationCell {
    ImageGenerationCell::new_completed(call_id, status.to_string(), revised_prompt, saved_path)
}

#[cfg(test)]
#[path = "../../test/history_cell/tool_folding_tests.rs"]
mod folding_tests;
