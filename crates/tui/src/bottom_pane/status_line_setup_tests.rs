use super::*;
use crate::keymap::RuntimeKeymap;
use crossterm::event::KeyCode;
use pretty_assertions::assert_eq;
use tokio::sync::mpsc::unbounded_channel;

fn render_page(view: &StatusLineSetupView, height: u16) -> String {
    let area = Rect::new(/*x*/ 0, /*y*/ 0, /*width*/ 100, height);
    let mut buf = Buffer::empty(area);
    view.render(area, &mut buf);
    buf.content()
        .chunks(usize::from(area.width))
        .map(|row| {
            let line: String = row.iter().map(ratatui::buffer::Cell::symbol).collect();
            line.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn status_line_uses_available_height_after_navigation_and_resize() {
    let (tx, _rx) = unbounded_channel();
    let mut view = StatusLineSetupView::new(
        Some(&["model".into()]),
        /*use_theme_colors*/ false,
        StatusSurfacePreviewData::default(),
        AppEventSender::new(tx),
        RuntimeKeymap::defaults().list,
    );
    let height = view.desired_height(/*width*/ 100);
    let tall = render_page(&view, height);
    view.handle_key_event(KeyCode::Up.into());
    let short = render_page(&view, /*height*/ 16);
    let expanded = render_page(&view, height);
    insta::assert_snapshot!(format!("Short terminal\n{short}\nExpanded\n{expanded}"));
    assert_eq!(
        expanded.matches("[ ]").count() + expanded.matches("[x]").count(),
        StatusLineItem::iter().count() + 1
    );
    view.handle_key_event(KeyCode::Down.into());
    assert_eq!(render_page(&view, height), tall);
    view.handle_key_event(KeyCode::PageDown.into());
    assert_eq!(render_page(&view, height), expanded);
}
