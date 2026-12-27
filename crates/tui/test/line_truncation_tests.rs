use super::fit_line_with_flexible_middle;
use super::line_width;
use super::truncate_line_to_width;
use super::truncate_str_to_width;
use pretty_assertions::assert_eq;
use ratatui::text::Line;
use ratatui::text::Span;

#[test]
fn halfwidth_sound_marks_stay_with_their_grapheme_when_truncated() {
    let line = Line::from("abｶﾞc");

    assert_eq!(line_width(&line), 5);
    assert_eq!(
        truncate_line_to_width(line.clone(), /*max_width*/ 3),
        Line::from("ab")
    );
    assert_eq!(
        truncate_line_to_width(line, /*max_width*/ 4),
        Line::from("abｶﾞ")
    );
}

#[test]
fn fit_line_with_flexible_middle_omits_ellipsis_when_it_fits() {
    let line = fit_line_with_flexible_middle(
        vec![Span::from("▶ Explore ")],
        Span::from("Inspect every bottom pane view for premature truncation"),
        vec![Span::from(" · 4 tools")],
        /*max_width*/ 100,
    );

    assert_eq!(
        line.to_string(),
        "▶ Explore Inspect every bottom pane view for premature truncation · 4 tools"
    );
    assert!(!line.to_string().contains('…'));
    assert!(!line.to_string().contains("..."));
}

#[test]
fn fit_line_with_flexible_middle_truncates_only_middle_on_overflow_and_keeps_suffix() {
    let line = fit_line_with_flexible_middle(
        vec![Span::from("▶ Explore ")],
        Span::from("Inspect every bottom pane view for premature truncation"),
        vec![Span::from(" · 4 tools")],
        /*max_width*/ 42,
    );

    assert!(line_width(&line) <= 42);
    assert_eq!(
        line.to_string(),
        "▶ Explore Inspect every bottom… · 4 tools"
    );
}

#[test]
fn fit_line_with_flexible_middle_handles_cjk_width_and_narrow_fallback() {
    let cjk = fit_line_with_flexible_middle(
        vec![Span::from("▶ ")],
        Span::from("检查底部面板所有后台任务渲染逻辑"),
        vec![Span::from(" · 2 tools")],
        /*max_width*/ 26,
    );
    assert!(line_width(&cjk) <= 26);
    assert_eq!(cjk.to_string(), "▶ 检查底部面板… · 2 tools");

    let tiny = fit_line_with_flexible_middle(
        vec![Span::from("▶ researcher (Explore) ")],
        Span::from("Scan everything"),
        vec![Span::from(" · 4 tools · 1.5k tok")],
        /*max_width*/ 30,
    );
    assert!(line_width(&tiny) <= 30);
    assert_eq!(tiny.to_string(), "▶ researcher (Explore) Scan e…");
}

#[test]
fn truncate_str_to_width_respects_cjk_display_columns() {
    assert_eq!(
        truncate_str_to_width("中文测试", /*max_width*/ 8),
        "中文测试"
    );
    assert_eq!(
        truncate_str_to_width("中文测试", /*max_width*/ 7),
        "中文测…"
    );
    assert_eq!(truncate_str_to_width("中文测试", /*max_width*/ 6), "中文…");
    assert_eq!(truncate_str_to_width("中文测试", /*max_width*/ 1), "…");
    assert_eq!(truncate_str_to_width("中文测试", /*max_width*/ 0), "");
}
