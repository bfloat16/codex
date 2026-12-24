use super::*;
use pretty_assertions::assert_eq;
use ratatui::style::Modifier;

fn line_text(line: &Line<'static>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<String>()
}

#[test]
fn status_line_segments_preserve_order_and_plain_text() {
    let line = status_line_from_segments_with_resolver(
        [
            (StatusLineItem::ModelName, "gpt-5".to_string()),
            (StatusLineItem::CurrentDir, "/repo".to_string()),
            (StatusLineItem::GitBranch, "main".to_string()),
        ],
        /*use_theme_colors*/ true,
        |_| None,
    )
    .expect("status line");

    assert_eq!(line_text(&line), "gpt-5 · /repo · main");
    assert_eq!(line.spans[0].style.fg, Some(Color::Cyan));
    assert!(!line.spans[0].style.add_modifier.contains(Modifier::DIM));
    assert_eq!(line.spans[2].style.fg, Some(Color::Green));
    assert!(!line.spans[2].style.add_modifier.contains(Modifier::DIM));
    assert_eq!(line.spans[4].style.fg, Some(Color::Magenta));
    assert!(!line.spans[4].style.add_modifier.contains(Modifier::DIM));
}

#[test]
fn status_line_segments_dim_separators_and_use_theme_styles_first() {
    let line = status_line_from_segments_with_resolver(
        [
            (StatusLineItem::ModelName, "gpt-5".to_string()),
            (StatusLineItem::ContextUsed, "Context 12% used".to_string()),
        ],
        /*use_theme_colors*/ true,
        |accent| match accent {
            StatusLineAccent::Model => Some(Style::default().red()),
            _ => None,
        },
    )
    .expect("status line");

    assert_eq!(line.spans[0].style.fg, Some(Color::Red));
    assert!(!line.spans[0].style.add_modifier.contains(Modifier::DIM));
    assert!(line.spans[1].style.add_modifier.contains(Modifier::DIM));
    assert_eq!(line.spans[2].style.fg, Some(Color::Green));
    assert!(!line.spans[2].style.add_modifier.contains(Modifier::DIM));
}

#[test]
fn thread_usage_items_share_an_accent_and_dim_separator() {
    let line = status_line_from_segments_with_resolver(
        [
            (StatusLineItem::ThreadCredits, "5.2 credits".to_string()),
            (StatusLineItem::EstimatedThreadCost, "~$0.21".to_string()),
        ],
        /*use_theme_colors*/ true,
        |_| None,
    )
    .expect("thread usage status line");

    assert_eq!(line_text(&line), "5.2 credits · ~$0.21");
    assert_eq!(line.spans[0].style, line.spans[2].style);
    assert!(line.spans[1].style.add_modifier.contains(Modifier::DIM));
}

#[test]
#[allow(clippy::disallowed_methods)]
fn status_line_segments_soften_rgb_theme_styles_without_dimming_text() {
    let line = status_line_from_segments_with_resolver(
        [(StatusLineItem::ModelName, "gpt-5".to_string())],
        /*use_theme_colors*/ true,
        |_| Some(Style::default().fg(Color::Rgb(255, 0, 0))),
    )
    .expect("status line");

    assert_eq!(line.spans[0].style.fg, Some(Color::Rgb(228, 11, 11)));
    assert!(!line.spans[0].style.add_modifier.contains(Modifier::DIM));
}

#[test]
fn status_line_segments_can_disable_theme_colors() {
    let line = status_line_from_segments_with_resolver(
        [
            (StatusLineItem::ModelName, "gpt-5".to_string()),
            (StatusLineItem::ContextUsed, "Context 12% used".to_string()),
        ],
        /*use_theme_colors*/ false,
        |_| Some(Style::default().red()),
    )
    .expect("status line");

    assert_eq!(line_text(&line), "gpt-5 · Context 12% used");
    assert_eq!(line.spans[0].style.fg, None);
    assert!(line.spans[0].style.add_modifier.contains(Modifier::DIM));
    assert!(line.spans[1].style.add_modifier.contains(Modifier::DIM));
    assert_eq!(line.spans[2].style.fg, None);
    assert!(line.spans[2].style.add_modifier.contains(Modifier::DIM));
}

#[test]
fn pull_request_number_uses_link_style() {
    let line = status_line_from_segments_with_resolver(
        [(StatusLineItem::PullRequestNumber, "PR #20252".to_string())],
        /*use_theme_colors*/ false,
        |_| None,
    )
    .expect("status line");

    assert_eq!(line.spans[0].style.fg, None);
    assert!(line.spans[0].style.add_modifier.contains(Modifier::DIM));
    assert!(
        line.spans[0]
            .style
            .add_modifier
            .contains(Modifier::UNDERLINED)
    );
}

#[test]
fn status_line_segments_return_none_when_empty() {
    assert_eq!(
        status_line_from_segments_with_resolver(
            Vec::<(StatusLineItem, String)>::new(),
            /*use_theme_colors*/ true,
            |_| None,
        ),
        None
    );
}

#[test]
fn permission_status_labels_use_requested_colors() {
    for (label, expected) in [
        ("Read Only        ", Color::White),
        ("Plan Mode       ", Color::LightCyan),
        ("Ask For Approval", Color::LightMagenta),
        ("Approval For Me ", Color::Yellow),
        ("Full Access     ", Color::LightRed),
    ] {
        let line = status_line_from_segments(
            [(StatusLineItem::Permissions, label.to_string())],
            /*use_theme_colors*/ true,
        )
        .expect("permission status line");
        assert_eq!(line.spans[0].style.fg, Some(expected), "{label:?}");
    }
}
