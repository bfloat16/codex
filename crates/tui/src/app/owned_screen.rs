//! Application-owned alternate-screen rendering.
//!
//! The owned mode keeps committed conversation cells in a retained viewport and reserves the
//! bottom of every frame for the composer. Inline mode continues to use terminal scrollback.

use std::time::Duration;
use std::time::Instant;

use crossterm::cursor::SetCursorStyle;
use crossterm::event::KeyCode;
use crossterm::event::KeyEvent;
use crossterm::event::KeyEventKind;
use ratatui::buffer::Buffer;
use ratatui::layout::Alignment;
use ratatui::layout::Position;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::style::Stylize;
use ratatui::text::Line;
use ratatui::widgets::Clear;
use ratatui::widgets::Paragraph;
use ratatui::widgets::Widget;

use super::*;
use crate::AltScreenBehavior;
use crate::diff_panel::DiffPanel;
use crate::diff_panel::DiffPanelClick;
use crate::diff_panel::diff_panel_width;
use crate::tui::MouseInteractionEvent;
use crate::tui::MouseInteractionKind;
use crate::tui::MouseScrollDirection;
use crate::tui::MouseScrollEvent;

mod details;
mod scroll;
mod selection;

use scroll::ScrollAcceleration;
use selection::ScreenTextSelection;
use selection::SelectionRelease;

const COPY_NOTICE_DURATION: Duration = Duration::from_secs(2);

pub(super) struct OwnedScreen {
    pub(super) viewport: ConversationViewport,
    details: details::DetailMode,
    diff_panel: Option<DiffPanel>,
    diff_panel_generation: u64,
    replay_in_progress: bool,
    last_conversation_area: Rect,
    last_diff_panel_area: Rect,
    last_selection_area: Rect,
    scroll_acceleration: ScrollAcceleration,
    selection: ScreenTextSelection,
    last_click: Option<LastClick>,
    copy_notice: Option<CopyNotice>,
}

struct LastClick {
    position: Position,
    at: Instant,
    count: u8,
}

struct CopyNotice {
    char_count: usize,
    expires_at: Instant,
}

enum OwnedScreenMouseAction {
    Ignored,
    FooterClick(Position),
    Redraw,
    CloseDiffPanel,
    Copy(String),
}

struct RenderedOwnedScreen {
    cursor: Option<(u16, u16)>,
    cursor_style: SetCursorStyle,
}

impl OwnedScreen {
    pub(super) fn new(chat_widget: &ChatWidget, keymap: crate::keymap::PagerKeymap) -> Self {
        Self {
            details: details::DetailMode::Compact,
            viewport: ConversationViewport::new(
                Vec::new(),
                chat_widget.history_render_mode(),
                keymap,
            ),
            diff_panel: None,
            diff_panel_generation: 0,
            replay_in_progress: false,
            last_conversation_area: Rect::default(),
            last_diff_panel_area: Rect::default(),
            last_selection_area: Rect::default(),
            scroll_acceleration: ScrollAcceleration::default(),
            selection: ScreenTextSelection::default(),
            last_click: None,
            copy_notice: None,
        }
    }

    fn render(
        &mut self,
        chat_widget: &ChatWidget,
        composer: &ChatWidget,
        area: Rect,
        buffer: &mut Buffer,
    ) -> RenderedOwnedScreen {
        Clear.render(area, buffer);

        if self.diff_panel.is_some() && diff_panel_width(area.width).is_none() {
            self.close_diff_panel();
        }

        let bottom_pane = composer.bottom_pane_with_activity(chat_widget);
        let bottom_height = bottom_pane.desired_height(area.width).min(area.height);
        let conversation_height = area.height.saturating_sub(bottom_height);
        let panel_width = self
            .diff_panel
            .as_ref()
            .and_then(|_| diff_panel_width(area.width))
            .unwrap_or(0);
        let panel_gap = if panel_width > 0 {
            crate::diff_panel::DIFF_PANEL_GAP
        } else {
            0
        };
        let conversation_slot_width = area
            .width
            .saturating_sub(panel_width)
            .saturating_sub(panel_gap);
        let conversation_area = Rect::new(
            area.x,
            area.y,
            chat_widget.history_wrap_width(conversation_slot_width),
            conversation_height,
        );
        let diff_panel_area = Rect::new(
            area.right().saturating_sub(panel_width),
            area.y,
            panel_width,
            conversation_height,
        );
        let bottom_area = Rect::new(
            area.x,
            area.y.saturating_add(conversation_height),
            area.width,
            bottom_height,
        );
        self.last_conversation_area = conversation_area;
        self.last_diff_panel_area = diff_panel_area;
        self.last_selection_area = area;

        let mode = self.details.render_mode(chat_widget);
        self.viewport.set_render_mode(mode);
        let active_key = chat_widget.active_cell_render_key();
        let tool_group_state = chat_widget.active_tool_group_state();
        self.viewport.sync_live_tail(
            conversation_area.width,
            active_key,
            tool_group_state,
            |width| chat_widget.active_cell_display(width, mode),
        );
        self.viewport.render(conversation_area, buffer);
        Self::extend_conversation_backgrounds(
            conversation_area,
            diff_panel_area.x.saturating_sub(panel_gap),
            buffer,
        );
        if !self.viewport.is_following_bottom() {
            Self::render_jump_to_bottom_hint(conversation_area, buffer);
        }
        if let Some(diff_panel) = self.diff_panel.as_mut() {
            diff_panel.render(diff_panel_area, buffer);
        }
        bottom_pane.render(bottom_area, buffer);
        let cursor = bottom_pane.cursor_pos(bottom_area);
        self.selection.capture_and_render(area, buffer);
        self.render_copy_notice(bottom_area, buffer);

        RenderedOwnedScreen {
            cursor,
            cursor_style: bottom_pane.cursor_style(bottom_area),
        }
    }

    fn handle_navigation_key(&mut self, key_event: KeyEvent) -> bool {
        if crate::key_hint::ctrl(KeyCode::End).is_press(key_event) {
            self.selection.clear();
            self.scroll_acceleration.reset();
            self.viewport.scroll_to_bottom();
            return true;
        }
        if !matches!(key_event.kind, KeyEventKind::Press | KeyEventKind::Repeat)
            || !(matches!(key_event.code, KeyCode::PageUp | KeyCode::PageDown)
                || self.details != details::DetailMode::Compact
                    && matches!(key_event.code, KeyCode::Home | KeyCode::End))
        {
            return false;
        }
        self.scroll_acceleration.reset();
        let handled = self
            .viewport
            .handle_navigation_key(self.last_conversation_area, key_event);
        if handled {
            self.selection.clear();
        }
        handled
    }

    fn handle_mouse_scroll(&mut self, event: MouseScrollEvent) -> bool {
        let position = Position::new(event.column, event.row);
        if self
            .diff_panel
            .as_mut()
            .is_some_and(|panel| panel.handle_mouse_scroll(position, event.direction))
        {
            return true;
        }
        if !self.last_conversation_area.contains(position) {
            return false;
        }
        self.selection.clear();
        self.last_click = None;
        self.scroll(event.direction);
        true
    }

    fn handle_mouse_interaction(&mut self, event: MouseInteractionEvent) -> OwnedScreenMouseAction {
        let position = Position::new(event.column, event.row);
        match event.kind {
            MouseInteractionKind::Move => {
                if self.selection.is_dragging() {
                    return match self.selection.finish_lost_drag() {
                        SelectionRelease::Copy(text) => {
                            self.last_click = None;
                            OwnedScreenMouseAction::Copy(text)
                        }
                        SelectionRelease::Redraw => OwnedScreenMouseAction::Redraw,
                        SelectionRelease::Ignored | SelectionRelease::Click(_) => {
                            OwnedScreenMouseAction::Ignored
                        }
                    };
                }
                if let Some(panel) = self.diff_panel.as_mut() {
                    if self.last_diff_panel_area.contains(position) {
                        return if panel.handle_mouse_move(position) {
                            OwnedScreenMouseAction::Redraw
                        } else {
                            OwnedScreenMouseAction::Ignored
                        };
                    }
                    let panel_changed = panel.handle_mouse_move(position);
                    if self
                        .viewport
                        .handle_mouse_move(self.last_conversation_area, position)
                        || panel_changed
                    {
                        return OwnedScreenMouseAction::Redraw;
                    }
                    return OwnedScreenMouseAction::Ignored;
                }
                if self
                    .viewport
                    .handle_mouse_move(self.last_conversation_area, position)
                {
                    OwnedScreenMouseAction::Redraw
                } else {
                    OwnedScreenMouseAction::Ignored
                }
            }
            MouseInteractionKind::LeftDown => {
                if let Some(panel) = self.diff_panel.as_mut()
                    && self.last_diff_panel_area.contains(position)
                {
                    return match panel.handle_left_click(position) {
                        DiffPanelClick::Ignored => OwnedScreenMouseAction::Ignored,
                        DiffPanelClick::Handled => OwnedScreenMouseAction::Redraw,
                        DiffPanelClick::Close => OwnedScreenMouseAction::CloseDiffPanel,
                    };
                }
                let now = Instant::now();
                let click_count = self
                    .last_click
                    .as_ref()
                    .filter(|last| {
                        last.position.x.abs_diff(position.x) <= 1
                            && last.position.y.abs_diff(position.y) <= 1
                            && now.saturating_duration_since(last.at) <= Duration::from_millis(500)
                    })
                    .map_or(1, |last| last.count.saturating_add(1).min(3));
                self.last_click = Some(LastClick {
                    position,
                    at: now,
                    count: click_count,
                });
                if self
                    .selection
                    .left_down(self.last_selection_area, position, click_count)
                {
                    OwnedScreenMouseAction::Redraw
                } else {
                    OwnedScreenMouseAction::Ignored
                }
            }
            MouseInteractionKind::LeftDrag => {
                if self.selection.left_drag(self.last_selection_area, position) {
                    OwnedScreenMouseAction::Redraw
                } else {
                    OwnedScreenMouseAction::Ignored
                }
            }
            MouseInteractionKind::LeftUp => {
                match self.selection.left_up(self.last_selection_area, position) {
                    SelectionRelease::Ignored => OwnedScreenMouseAction::Ignored,
                    SelectionRelease::Click(position)
                        if position.y >= self.last_conversation_area.bottom() =>
                    {
                        OwnedScreenMouseAction::FooterClick(position)
                    }
                    SelectionRelease::Click(position) => {
                        self.viewport
                            .handle_left_click(self.last_conversation_area, position);
                        OwnedScreenMouseAction::Redraw
                    }
                    SelectionRelease::Copy(text) => OwnedScreenMouseAction::Copy(text),
                    SelectionRelease::Redraw => OwnedScreenMouseAction::Redraw,
                }
            }
        }
    }

    fn scroll(&mut self, direction: MouseScrollDirection) {
        let rows = self.scroll_acceleration.rows(direction);
        self.viewport.scroll_rows(direction, rows);
    }

    fn show_copy_notice(&mut self, char_count: usize) {
        self.copy_notice = Some(CopyNotice {
            char_count,
            expires_at: Instant::now()
                .checked_add(COPY_NOTICE_DURATION)
                .unwrap_or_else(Instant::now),
        });
    }

    fn copy_notice_delay(&self) -> Option<Duration> {
        self.copy_notice
            .as_ref()?
            .expires_at
            .checked_duration_since(Instant::now())
    }

    fn render_copy_notice(&mut self, area: Rect, buffer: &mut Buffer) {
        let Some(notice) = &self.copy_notice else {
            return;
        };
        if Instant::now() >= notice.expires_at {
            self.copy_notice = None;
            return;
        }
        if area.is_empty() {
            return;
        }
        let notice_area = Rect::new(area.x, area.y, area.width.saturating_sub(/*rhs*/ 2), 1);
        Paragraph::new(format!("copied {} chars to clipboard", notice.char_count))
            .fg(selection::selection_background())
            .alignment(Alignment::Right)
            .render(notice_area, buffer);
    }

    fn render_jump_to_bottom_hint(area: Rect, buffer: &mut Buffer) {
        if area.is_empty() {
            return;
        }
        let shortcut = crate::key_hint::ctrl(KeyCode::End).display_label();
        let line: Line<'static> = vec![shortcut.into(), " jump to bottom ".dim(), "↓".dim()].into();
        let content_width = u16::try_from(line.width()).unwrap_or(/*default*/ u16::MAX);
        let hint_width = content_width.saturating_add(/*rhs*/ 2).min(area.width);
        let hint_area = Rect::new(
            area.x
                .saturating_add(area.width.saturating_sub(hint_width) / 2),
            area.bottom().saturating_sub(/*rhs*/ 1),
            hint_width,
            1,
        );
        Clear.render(hint_area, buffer);
        Paragraph::new(line)
            .style(crate::style::user_message_style())
            .alignment(Alignment::Center)
            .render(hint_area, buffer);
    }

    fn extend_conversation_backgrounds(area: Rect, right: u16, buffer: &mut Buffer) {
        if area.is_empty() || right <= area.right() {
            return;
        }
        let source_x = area.right().saturating_sub(/*rhs*/ 1);
        for y in area.y..area.bottom() {
            let background = buffer[(source_x, y)].bg;
            if background == Color::Reset {
                continue;
            }
            for x in area.right()..right {
                buffer[(x, y)].set_bg(background);
            }
        }
    }

    pub(super) fn open_diff_panel(&mut self, terminal_width: u16) -> Option<u64> {
        diff_panel_width(terminal_width)?;
        self.diff_panel = Some(DiffPanel::loading());
        Some(self.begin_diff_panel_refresh())
    }

    pub(super) fn close_diff_panel(&mut self) {
        self.diff_panel = None;
    }

    pub(super) fn begin_diff_panel_refresh(&mut self) -> u64 {
        self.diff_panel_generation = self.diff_panel_generation.wrapping_add(1);
        self.diff_panel_generation
    }

    pub(super) fn apply_diff_panel_result(
        &mut self,
        generation: u64,
        result: Result<(bool, String), String>,
    ) -> bool {
        if generation != self.diff_panel_generation {
            return false;
        }
        let Some(panel) = self.diff_panel.as_mut() else {
            return false;
        };
        panel.set_result(result);
        true
    }

    pub(super) fn is_diff_panel_open(&self) -> bool {
        self.diff_panel.is_some()
    }
}

impl App {
    pub(super) fn owned_screen_for_behavior(
        alt_screen_behavior: AltScreenBehavior,
        chat_widget: &ChatWidget,
        keymap: crate::keymap::PagerKeymap,
    ) -> Option<OwnedScreen> {
        match alt_screen_behavior {
            AltScreenBehavior::Disabled | AltScreenBehavior::OverlayOnly => None,
            AltScreenBehavior::Owned => Some(OwnedScreen::new(chat_widget, keymap)),
        }
    }

    pub(super) fn has_owned_screen(&self) -> bool {
        self.owned_screen.is_some() || self.agent_views.viewing()
    }

    pub(super) fn owned_screen_push_cell(&mut self, cell: Arc<dyn HistoryCell>) {
        if let Some(screen) = &mut self.owned_screen {
            screen.viewport.push_cell(cell);
        }
    }

    pub(super) fn owned_screen_insert_cells(
        &mut self,
        index: usize,
        cells: Vec<Arc<dyn HistoryCell>>,
        width: u16,
    ) {
        if let Some(screen) = &mut self.owned_screen {
            screen.viewport.insert_cells(index, cells, width);
        }
    }

    pub(super) fn begin_owned_screen_replay(&mut self) {
        if let Some(screen) = &mut self.owned_screen {
            screen.replay_in_progress = true;
        }
    }

    pub(super) fn finish_owned_screen_replay(&mut self) {
        if let Some(screen) = &mut self.owned_screen {
            screen.replay_in_progress = false;
        }
    }

    pub(super) fn owned_screen_replay_in_progress(&self) -> bool {
        self.owned_screen
            .as_ref()
            .is_some_and(|screen| screen.replay_in_progress)
    }

    pub(super) fn handle_owned_screen_focus_lost(&mut self, tui: &mut tui::Tui) {
        if self.chat_widget.update_agent_panel_hover(/*position*/ None) {
            tui.frame_requester().schedule_frame();
        }
        let Some(screen) = self.visible_screen_mut() else {
            return;
        };
        if !screen.selection.is_dragging() {
            return;
        }
        match screen.selection.finish_lost_drag() {
            SelectionRelease::Copy(text) => {
                let char_count = text.chars().count();
                match self.chat_widget.copy_owned_screen_selection(&text) {
                    Ok(()) => {
                        if let Some(screen) = self.visible_screen_mut() {
                            screen.show_copy_notice(char_count);
                        }
                    }
                    Err(error) => self
                        .chat_widget
                        .add_error_message(format!("Copy failed: {error}")),
                }
                tui.frame_requester().schedule_frame();
            }
            SelectionRelease::Redraw => {
                tui.frame_requester().schedule_frame();
            }
            SelectionRelease::Ignored | SelectionRelease::Click(_) => {}
        }
    }

    pub(super) fn handle_owned_screen_selection_key(
        &mut self,
        tui: &mut tui::Tui,
        key_event: KeyEvent,
    ) -> bool {
        if !self.chat_widget.no_modal_or_popup_active() {
            return false;
        }
        if !matches!(key_event.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            return false;
        }
        let has_selection = self
            .visible_screen_mut()
            .is_some_and(|screen| screen.selection.has_selection());
        if !has_selection {
            return false;
        }

        let is_copy_shortcut = matches!(key_event.code, KeyCode::Char(c) if c.eq_ignore_ascii_case(&'c'))
            && (key_event.modifiers == KeyModifiers::CONTROL
                || key_event.modifiers == (KeyModifiers::CONTROL | KeyModifiers::SHIFT)
                || key_event.modifiers == KeyModifiers::SUPER);

        if is_copy_shortcut {
            let copied = self
                .visible_screen_mut()
                .and_then(|screen| screen.selection.copy_and_clear());
            if let Some(text) = copied {
                let char_count = text.chars().count();
                match self.chat_widget.copy_owned_screen_selection(&text) {
                    Ok(()) => {
                        if let Some(screen) = self.visible_screen_mut() {
                            screen.show_copy_notice(char_count);
                        }
                    }
                    Err(error) => self
                        .chat_widget
                        .add_error_message(format!("Copy failed: {error}")),
                }
            }
            tui.frame_requester().schedule_frame();
            return true;
        }

        if key_event.code == KeyCode::Esc && key_event.modifiers == KeyModifiers::NONE {
            if let Some(screen) = self.visible_screen_mut() {
                screen.selection.clear();
            }
            tui.frame_requester().schedule_frame();
            return true;
        }

        // Keep selection intact for pure viewport navigation keys; clear on any typing/action key
        // without consuming the keystroke (matching Claude Code).
        let is_nav_key = matches!(
            key_event.code,
            KeyCode::PageUp | KeyCode::PageDown | KeyCode::Home | KeyCode::End
        );
        if !is_nav_key {
            if let Some(screen) = self.visible_screen_mut() {
                screen.selection.clear();
            }
            tui.frame_requester().schedule_frame();
        }
        false
    }

    pub(super) fn handle_owned_screen_navigation_key(
        &mut self,
        tui: &mut tui::Tui,
        key_event: KeyEvent,
    ) -> bool {
        if !self.chat_widget.no_modal_or_popup_active()
            || (!self.chat_widget.composer_is_empty()
                && !crate::key_hint::ctrl(KeyCode::End).is_press(key_event))
        {
            return false;
        }
        let handled = self
            .visible_screen_mut()
            .is_some_and(|screen| screen.handle_navigation_key(key_event));
        if handled {
            tui.frame_requester().schedule_frame();
        }
        handled
    }

    pub(super) fn handle_owned_screen_mouse_scroll(
        &mut self,
        tui: &mut tui::Tui,
        event: MouseScrollEvent,
    ) -> bool {
        if !self.chat_widget.no_modal_or_popup_active() {
            return false;
        }
        let handled = self
            .visible_screen_mut()
            .is_some_and(|screen| screen.handle_mouse_scroll(event));
        if handled {
            tui.frame_requester().schedule_frame();
        }
        handled
    }

    pub(super) fn handle_owned_screen_mouse_interaction(
        &mut self,
        tui: &mut tui::Tui,
        event: MouseInteractionEvent,
    ) -> bool {
        let interactive = self.chat_widget.no_modal_or_popup_active();
        let hover = (interactive && event.kind == MouseInteractionKind::Move)
            .then_some(Position::new(event.column, event.row));
        let hover_changed = self.chat_widget.update_agent_panel_hover(hover);
        if !interactive {
            return false;
        }
        let action = self
            .visible_screen_mut()
            .map_or(OwnedScreenMouseAction::Ignored, |screen| {
                screen.handle_mouse_interaction(event)
            });
        match action {
            OwnedScreenMouseAction::Ignored if !hover_changed => false,
            OwnedScreenMouseAction::FooterClick(position) => {
                self.chat_widget.handle_agent_panel_click(position);
                tui.frame_requester().schedule_frame();
                true
            }
            OwnedScreenMouseAction::Ignored | OwnedScreenMouseAction::Redraw => {
                tui.frame_requester().schedule_frame();
                true
            }
            OwnedScreenMouseAction::CloseDiffPanel => {
                if let Some(screen) = self.visible_screen_mut() {
                    screen.close_diff_panel();
                }
                tui.frame_requester().schedule_frame();
                true
            }
            OwnedScreenMouseAction::Copy(text) => {
                let char_count = text.chars().count();
                match self.chat_widget.copy_owned_screen_selection(&text) {
                    Ok(()) => {
                        if let Some(screen) = self.visible_screen_mut() {
                            screen.show_copy_notice(char_count);
                        }
                        tui.frame_requester().schedule_frame();
                    }
                    Err(error) => self
                        .chat_widget
                        .add_error_message(format!("Copy failed: {error}")),
                }
                true
            }
        }
    }

    pub(crate) fn sync_owned_screen_cells(&mut self) {
        if let Some(screen) = &mut self.owned_screen {
            screen.viewport.replace_cells(self.transcript_cells.clone());
        }
    }

    pub(super) fn sync_owned_screen_render_mode(&mut self) {
        if let Some(screen) = &mut self.owned_screen {
            screen
                .viewport
                .set_render_mode(screen.details.render_mode(&self.chat_widget));
        }
    }

    pub(super) fn handle_owned_draw_pre_render(&mut self, tui: &mut tui::Tui) -> Result<bool> {
        if !self.has_owned_screen() {
            return Ok(false);
        }
        let size = tui.terminal.size()?;
        if size.width != tui.terminal.last_known_screen_size.width {
            self.chat_widget.on_terminal_resize(size.width);
        }
        if size != tui.terminal.last_known_screen_size {
            self.refresh_status_line();
        }
        self.transcript_reflow.clear();
        tui.clear_pending_history_lines();
        Ok(true)
    }

    pub(super) fn render_owned_screen_frame(&mut self, tui: &mut tui::Tui) -> Result<Option<Rect>> {
        self.agent_views.tick();
        if !self.has_owned_screen() {
            return Ok(None);
        }
        let width = tui.terminal.size()?.width;
        self.chat_widget.update_owned_screen_width(width);
        let (screen, chat_widget) = if let Some(view) = self.agent_views.selected_mut() {
            if view.widget.raw_output_mode() != self.chat_widget.raw_output_mode() {
                view.widget
                    .set_raw_output_mode(self.chat_widget.raw_output_mode());
            }
            view.widget.update_owned_screen_width(width);
            self.chat_widget.sync_agent_status_line(&mut view.widget);
            (&mut view.screen, &view.widget)
        } else if let Some(screen) = self.owned_screen.as_mut() {
            (screen, &self.chat_widget)
        } else {
            return Ok(None);
        };
        let mut rendered_area = Rect::default();
        tui.draw(/*height*/ u16::MAX, |frame| {
            rendered_area = frame.area();
            let rendered =
                screen.render(chat_widget, &self.chat_widget, rendered_area, frame.buffer);
            if let Some((x, y)) = rendered.cursor {
                frame.set_cursor_style(rendered.cursor_style);
                frame.set_cursor_position((x, y));
            }
        })?;
        if let Some(delay) = screen.copy_notice_delay() {
            tui.frame_requester().schedule_frame_in(delay);
        }
        if let Some(delay) = screen.viewport.tool_refresh_delay() {
            tui.frame_requester().schedule_frame_in(delay);
        }
        Ok(Some(rendered_area))
    }
}
