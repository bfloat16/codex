use super::*;
use crate::history_cell::LiveToolCell;
use crate::history_cell::PlainHistoryCell;
use crate::history_cell::WebHyperlinkHistoryCell;
use crate::keymap::RuntimeKeymap;
use pretty_assertions::assert_eq;
use ratatui::style::Stylize;
use ratatui::text::Line;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

#[derive(Debug)]
struct CountedMessage(usize, Arc<AtomicUsize>);

impl HistoryCell for CountedMessage {
    fn display_lines(&self, _width: u16) -> Vec<Line<'static>> {
        self.1.fetch_add(1, Ordering::Relaxed);
        self.raw_lines()
    }

    fn raw_lines(&self) -> Vec<Line<'static>> {
        vec![self.0.to_string().into()]
    }
}

#[test]
fn follow_bottom_measures_visible_messages_and_scroll_reuses_them() {
    let count = Arc::new(AtomicUsize::new(0));
    let cells = (0..100)
        .map(|i| Arc::new(CountedMessage(i, count.clone())) as Arc<dyn HistoryCell>)
        .collect();
    let mut view = ConversationViewport::new(
        cells,
        HistoryRenderMode::Rich,
        RuntimeKeymap::defaults().pager,
    );
    view.set_render_mode(HistoryRenderMode::Transcript);
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 12, /*height*/ 5,
    );
    let mut buf = Buffer::empty(area);
    view.render(area, &mut buf);
    assert_eq!(
        buf,
        Buffer::with_lines(["97          ", "", "98", "", "99"])
    );
    view.scroll_rows(MouseScrollDirection::Up, /*rows*/ 1);
    view.render(area, &mut buf);
    assert_eq!(count.load(Ordering::Relaxed), 3);
    view.scroll_rows(MouseScrollDirection::Up, /*rows*/ 1);
    view.render(area, &mut buf);
    assert_eq!(
        buf,
        Buffer::with_lines(["96          ", "", "97", "", "98"])
    );
    let older = Arc::new(PlainHistoryCell::new(vec!["older".into()]));
    view.insert_cells(/*index*/ 0, vec![older], area.width);
    view.set_render_mode(HistoryRenderMode::Rich);
    view.render(area, &mut buf);
    assert_eq!(
        buf,
        Buffer::with_lines(["96          ", "", "97", "", "98"])
    );
    assert!(count.load(Ordering::Relaxed) < 20);
    view.scroll_rows(MouseScrollDirection::Up, /*rows*/ 300);
    view.render(area, &mut buf);
    assert_eq!(buf, Buffer::with_lines(["older       ", "", "0", "", "1"]));
}

#[test]
fn scrolled_rows_match_full_paragraph_after_resize() {
    let mut link = HyperlinkLine::from("see ");
    link.push_span("documentation".underlined(), Some("https://example.org/"));
    let lines = vec![
        "start".into(),
        HyperlinkLine::new(Line::from("宽字符 text abcdef   next").on_green()),
        link,
        "".into(),
        "end".into(),
    ];
    let cell = Arc::new(WebHyperlinkHistoryCell::new_hyperlink_lines(lines.clone()));
    let mut view = ConversationViewport::new(
        vec![cell],
        HistoryRenderMode::Transcript,
        RuntimeKeymap::defaults().pager,
    );
    for width in [9, 16, 6] {
        let area = Rect::new(/*x*/ 0, /*y*/ 0, width, /*height*/ 2);
        let paragraph = || HyperlinkParagraph::new(&lines, Default::default());
        let height = paragraph().line_count(width) as u16;
        view.scroll_to_bottom();
        for offset in (0..=height - area.height).rev() {
            let mut expected = Buffer::empty(area);
            paragraph().scroll(offset).render(area, &mut expected);
            let mut actual = Buffer::empty(area);
            view.render(area, &mut actual);
            assert_eq!(actual, expected, "width {width}, offset {offset}");
            view.scroll_rows(MouseScrollDirection::Up, /*rows*/ 1);
        }
    }
}

#[test]
fn late_tool_update_after_prepend_invalidates_the_right_cell() {
    let tool = LiveToolCell::new(Box::new(PlainHistoryCell::new(vec!["pending".into()])));
    let mut view = ConversationViewport::new(
        vec![Arc::new(tool.clone())],
        HistoryRenderMode::Transcript,
        RuntimeKeymap::defaults().pager,
    );
    let area = Rect::new(
        /*x*/ 0, /*y*/ 0, /*width*/ 9, /*height*/ 2,
    );
    let mut buf = Buffer::empty(area);
    view.render(area, &mut buf);
    view.insert_cells(
        /*index*/ 0,
        vec![Arc::new(PlainHistoryCell::new(vec!["first".into()]))],
        area.width,
    );
    *tool.lock() = Box::new(PlainHistoryCell::new(vec!["updated".into(), "done".into()]));
    drop(tool);
    view.render(area, &mut buf);
    assert_eq!(buf, Buffer::with_lines(["updated  ", "done"]));
    assert!(view.tool_render_states.is_empty());
}
