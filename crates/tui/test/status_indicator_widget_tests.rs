use super::*;
use crate::app_event::AppEvent;
use crate::app_event_sender::AppEventSender;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use tokio::sync::mpsc::unbounded_channel;

use pretty_assertions::assert_eq;

#[test]
fn fmt_elapsed_compact_formats_seconds_minutes_hours() {
    assert_eq!(fmt_elapsed_compact(/*elapsed_secs*/ 0), "0s");
    assert_eq!(fmt_elapsed_compact(/*elapsed_secs*/ 1), "1s");
    assert_eq!(fmt_elapsed_compact(/*elapsed_secs*/ 59), "59s");
    assert_eq!(fmt_elapsed_compact(/*elapsed_secs*/ 60), "1m 00s");
    assert_eq!(fmt_elapsed_compact(/*elapsed_secs*/ 61), "1m 01s");
    assert_eq!(fmt_elapsed_compact(3 * 60 + 5), "3m 05s");
    assert_eq!(fmt_elapsed_compact(59 * 60 + 59), "59m 59s");
    assert_eq!(fmt_elapsed_compact(/*elapsed_secs*/ 3600), "1h 00m 00s");
    assert_eq!(fmt_elapsed_compact(3600 + 60 + 1), "1h 01m 01s");
    assert_eq!(fmt_elapsed_compact(25 * 3600 + 2 * 60 + 3), "25h 02m 03s");
}

#[test]
fn renders_with_working_header() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let tx = AppEventSender::new(tx_raw);
    let mut timer = StatusTimer::default();
    timer.pause_at(timer.last_resume_at);
    let w = StatusIndicatorWidget::new(
        tx,
        crate::tui::FrameRequester::test_dummy(),
        /*animations_enabled*/ true,
    );

    let frames = BannerLabels::TURN_TITLES.map(|title| {
        let labels = BannerLabels {
            fallback_title: Some(title),
            ..Default::default()
        };
        let mut terminal = Terminal::new(TestBackend::new(40, 1)).expect("terminal");
        terminal
            .draw(|f| {
                w.with_timer(&timer, &labels)
                    .render(f.area(), f.buffer_mut())
            })
            .expect("draw");
        terminal.backend().to_string()
    });
    insta::assert_snapshot!(frames.join(""));
}

#[test]
fn renders_receiving_and_sending_token_and_thinking_status() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let tx = AppEventSender::new(tx_raw);
    let mut widget = StatusIndicatorWidget::new(
        tx,
        crate::tui::FrameRequester::test_dummy(),
        /*animations_enabled*/ false,
    );
    let mut timer = StatusTimer::default();
    timer.pause_at(timer.last_resume_at);
    let now = Instant::now();

    let render = |widget: &StatusIndicatorWidget, width: u16| -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, 1)).expect("terminal");
        terminal
            .draw(|frame| {
                widget
                    .with_timer(&timer, &BannerLabels::default())
                    .render(frame.area(), frame.buffer_mut())
            })
            .expect("draw");
        terminal.backend().to_string()
    };

    widget.update_banner_metrics(BannerStatusSnapshot {
        has_active_tools: false,
        mode: BannerSpinnerMode::Thinking,
        direction: BannerTransferDirection::Receiving,
        target_output_units: 1_240 * BANNER_BYTES_PER_TOKEN,
        progress_signal: 1_240 * BANNER_BYTES_PER_TOKEN,
        thinking: Some(ThinkingPhase::Active { started_at: now }),
    });
    insta::assert_snapshot!(render(&widget, /*width*/ 80), @r#""● Working… (0s · ↓ 1.2k tokens · thinking)                                      ""#);

    widget.update_banner_metrics(BannerStatusSnapshot {
        has_active_tools: false,
        mode: BannerSpinnerMode::Responding,
        direction: BannerTransferDirection::Receiving,
        target_output_units: 1_520 * BANNER_BYTES_PER_TOKEN,
        progress_signal: 1_520 * BANNER_BYTES_PER_TOKEN,
        thinking: Some(ThinkingPhase::Finished {
            started_at: now - Duration::from_secs(6),
            ended_at: now - Duration::from_secs(1),
        }),
    });
    insta::assert_snapshot!(render(&widget, /*width*/ 80), @r###"
"● Working… (0s · ↓ 1.5k tokens · thought for 5s)                                "
"###);

    widget.update_banner_metrics(BannerStatusSnapshot {
        has_active_tools: false,
        mode: BannerSpinnerMode::Requesting,
        direction: BannerTransferDirection::Sending,
        target_output_units: 1_520 * BANNER_BYTES_PER_TOKEN,
        progress_signal: 1_520 * BANNER_BYTES_PER_TOKEN,
        thinking: None,
    });
    insta::assert_snapshot!(render(&widget, /*width*/ 80), @r###"
"● Working… (0s · ↑ 1.5k tokens)                                                 "
"###);

    widget.update_banner_metrics(BannerStatusSnapshot {
        has_active_tools: false,
        mode: BannerSpinnerMode::Thinking,
        direction: BannerTransferDirection::Receiving,
        target_output_units: 1_240 * BANNER_BYTES_PER_TOKEN,
        progress_signal: 1_240 * BANNER_BYTES_PER_TOKEN,
        thinking: Some(ThinkingPhase::Active {
            started_at: now - Duration::from_secs(32),
        }),
    });
    insta::assert_snapshot!(render(&widget, /*width*/ 34), @r#""● Working… (thinking some more)   ""#);
}

#[test]
fn renders_truncated() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let tx = AppEventSender::new(tx_raw);
    let timer = StatusTimer::default();
    let mut w = StatusIndicatorWidget::new(
        tx,
        crate::tui::FrameRequester::test_dummy(),
        /*animations_enabled*/ true,
    );

    w.update_header("检查 Rust workspace configuration".into());
    let mut terminal = Terminal::new(TestBackend::new(20, 2)).expect("terminal");
    terminal
        .draw(|f| {
            w.with_timer(&timer, &BannerLabels::default())
                .render(f.area(), f.buffer_mut())
        })
        .expect("draw");
    insta::assert_snapshot!(terminal.backend());
}

#[test]
fn renders_wrapped_details_panama_two_lines() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let tx = AppEventSender::new(tx_raw);
    let mut w = StatusIndicatorWidget::new(
        tx,
        crate::tui::FrameRequester::test_dummy(),
        /*animations_enabled*/ false,
    );
    w.update_details(
        Some("A man a plan a canal panama".to_string()),
        StatusDetailsCapitalization::CapitalizeFirst,
        STATUS_DETAILS_DEFAULT_MAX_LINES,
    );
    // Freeze time-dependent rendering (elapsed + spinner) to keep the snapshot stable.
    let mut timer = StatusTimer::default();
    timer.pause_at(timer.last_resume_at);

    // Prefix is 4 columns, so a width of 30 yields a content width of 26: one column
    // short of fitting the whole phrase (27 cols), forcing exactly one wrap without ellipsis.
    let mut terminal = Terminal::new(TestBackend::new(30, 3)).expect("terminal");
    terminal
        .draw(|f| {
            w.with_timer(&timer, &BannerLabels::default())
                .render(f.area(), f.buffer_mut())
        })
        .expect("draw");
    insta::assert_snapshot!(terminal.backend());
}

#[test]
fn renders_static_dot_when_animations_disabled() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let tx = AppEventSender::new(tx_raw);
    let w = StatusIndicatorWidget::new(
        tx,
        crate::tui::FrameRequester::test_dummy(),
        /*animations_enabled*/ false,
    );
    let mut timer = StatusTimer::default();
    timer.pause_at(timer.last_resume_at);

    let mut terminal = Terminal::new(TestBackend::new(80, 1)).expect("terminal");
    terminal
        .draw(|f| {
            w.with_timer(&timer, &BannerLabels::default())
                .render(f.area(), f.buffer_mut())
        })
        .expect("draw");
    let line = terminal.backend().buffer().content()[..80]
        .iter()
        .map(ratatui::buffer::Cell::symbol)
        .collect::<String>();

    assert!(line.starts_with("● Working…"));
}

#[test]
fn renders_waiting_header_in_yellow() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let tx = AppEventSender::new(tx_raw);
    let mut widget = StatusIndicatorWidget::new(
        tx,
        crate::tui::FrameRequester::test_dummy(),
        /*animations_enabled*/ false,
    );
    widget.update_header("Waiting".to_string());
    let mut timer = StatusTimer::default();
    timer.pause_at(timer.last_resume_at);

    let mut terminal = Terminal::new(TestBackend::new(80, 1)).expect("terminal");
    terminal
        .draw(|frame| {
            widget
                .with_timer(&timer, &BannerLabels::default())
                .render(frame.area(), frame.buffer_mut())
        })
        .expect("draw");

    insta::assert_snapshot!(terminal.backend());
    let cell = &terminal.backend().buffer()[(2, 0)];
    assert_eq!(cell.symbol(), "W");
    assert_eq!(cell.fg, ratatui::style::Color::Yellow);
}

#[test]
fn api_retry_countdown_replaces_spinner_and_reserves_time_on_narrow_rows() {
    let (tx, _rx) = unbounded_channel();
    let mut widget = StatusIndicatorWidget::new(
        AppEventSender::new(tx),
        FrameRequester::test_dummy(),
        /*animations_enabled*/ true,
    );
    widget.update_header("Reconnecting... 1/5".to_string());
    widget.reset_api_error_animation(Duration::from_secs(10));
    let start = widget.retry_animation.expect("retry").0;
    let indicator = StatusIndicator {
        row: &widget,
        timer: &StatusTimer::default(),
        labels: &BannerLabels::default(),
    };
    let frames = [(0, 80), (5100, 33), (10000, 80)].map(|(ms, width)| {
        let lines = indicator.lines_at(
            width,
            start + Duration::from_millis(ms),
            /*advance_animation*/ true,
        );
        assert_eq!(lines[0].spans[0].style, lines[0].spans[1].style);
        lines[0].to_string()
    });
    insta::assert_snapshot!(frames.join("\n"));
    widget.update_header("Working".to_string());
    assert_eq!(widget.retry_animation, None);
}

#[test]
fn hook_status_reflows_without_displacing_status_or_details() {
    let (tx, _rx) = unbounded_channel::<AppEvent>();
    let mut w = StatusIndicatorWidget::new(
        AppEventSender::new(tx),
        crate::tui::FrameRequester::test_dummy(),
        /*animations_enabled*/ false,
    );
    let mut timer = StatusTimer::default();
    timer.pause_at(timer.last_resume_at);
    w.update_hook_status_message(Some("checking 日本語 ｶﾞﾊﾟ policy".to_string()));
    w.update_details(
        Some("existing details".to_string()),
        StatusDetailsCapitalization::Preserve,
        STATUS_DETAILS_DEFAULT_MAX_LINES,
    );

    let expected = "● Working… · checking 日本語 ｶﾞﾊﾟ policy";
    let fit_width = display_width(expected) as u16;
    let mut frames = Vec::new();
    for width in [fit_width, fit_width - 1, 24, fit_width] {
        let height = w
            .with_timer(&timer, &BannerLabels::default())
            .desired_height(width);
        assert_eq!(height, if width >= fit_width { 2 } else { 3 });
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
        terminal
            .draw(|f| {
                w.with_timer(&timer, &BannerLabels::default())
                    .render(f.area(), f.buffer_mut())
            })
            .expect("draw");
        frames.push(format!("{width} columns:\n{}", terminal.backend()));
    }
    insta::assert_snapshot!(
        "hook_status_reflows_without_background_activity",
        frames.join("\n")
    );
}

#[test]
fn details_overflow_adds_ellipsis() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let tx = AppEventSender::new(tx_raw);
    let mut w = StatusIndicatorWidget::new(
        tx,
        crate::tui::FrameRequester::test_dummy(),
        /*animations_enabled*/ true,
    );
    w.update_details(
        Some("abcd abcd abcd abcd".to_string()),
        StatusDetailsCapitalization::CapitalizeFirst,
        STATUS_DETAILS_DEFAULT_MAX_LINES,
    );

    let lines = w.wrapped_details_lines(/*width*/ 6);
    assert_eq!(lines.len(), STATUS_DETAILS_DEFAULT_MAX_LINES);
    let last = lines.last().expect("expected last details line");
    assert!(
        last.spans[1].content.as_ref().ends_with("…"),
        "expected ellipsis in last line: {last:?}"
    );
}

#[test]
fn details_args_can_disable_capitalization_and_limit_lines() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let tx = AppEventSender::new(tx_raw);
    let mut w = StatusIndicatorWidget::new(
        tx,
        crate::tui::FrameRequester::test_dummy(),
        /*animations_enabled*/ true,
    );
    w.update_details(
        Some("cargo test -p codex-core and then cargo test -p codex-tui".to_string()),
        StatusDetailsCapitalization::Preserve,
        /*max_lines*/ 1,
    );

    assert_eq!(
        w.details(),
        Some("cargo test -p codex-core and then cargo test -p codex-tui")
    );

    let lines = w.wrapped_details_lines(/*width*/ 24);
    assert_eq!(lines.len(), 1);
    let last = lines.last().expect("expected one details line");
    assert!(
        last.spans
            .last()
            .is_some_and(|span| span.content.as_ref().contains('…')),
        "expected one-line details to be ellipsized, got {last:?}"
    );
}

#[test]
fn wrapped_details_cjk_truncation_stays_within_width() {
    let (tx_raw, _rx) = unbounded_channel::<AppEvent>();
    let tx = AppEventSender::new(tx_raw);
    let mut w = StatusIndicatorWidget::new(
        tx,
        crate::tui::FrameRequester::test_dummy(),
        /*animations_enabled*/ false,
    );
    w.update_details(
        Some("正在执行非常长的中文任务描述用于验证窄屏截断宽度不会溢出终端列数".to_string()),
        StatusDetailsCapitalization::Preserve,
        /*max_lines*/ 1,
    );

    let lines = w.wrapped_details_lines(/*width*/ 20);
    assert_eq!(lines.len(), 1);
    assert!(crate::line_truncation::line_width(&lines[0]) <= 20);
    assert!(lines[0].to_string().ends_with('…'));
}

#[test]
fn banner_delays_timer_and_prioritizes_plan_and_thinking() {
    let (tx, _rx) = unbounded_channel();
    let mut row = StatusIndicatorWidget::new(
        AppEventSender::new(tx),
        FrameRequester::test_dummy(),
        /*animations_enabled*/ false,
    );
    let timer = StatusTimer::default();
    let labels = BannerLabels {
        fallback_title: Some(BannerLabels::TURN_TITLES[0]),
        plan_step: Some("检查依赖".into()),
        effort: Some("high".into()),
    };
    let render = |row: &StatusIndicatorWidget, seconds, width| {
        let indicator = StatusIndicator {
            row,
            timer: &timer,
            labels: &labels,
        };
        indicator.lines_at(
            width,
            timer.last_resume_at + Duration::from_secs(seconds),
            /*advance_animation*/ true,
        )[0]
        .to_string()
    };
    let mut frames = vec![
        render(&row, /*seconds*/ 16, /*width*/ 80),
        render(&row, /*seconds*/ 17, /*width*/ 80),
    ];
    row.update_header("Reading Cargo.toml".into());
    row.update_banner_metrics(BannerStatusSnapshot {
        mode: BannerSpinnerMode::Thinking,
        direction: BannerTransferDirection::Receiving,
        thinking: Some(ThinkingPhase::Active {
            started_at: timer.last_resume_at + Duration::from_secs(60),
        }),
        ..Default::default()
    });
    frames.extend([80, 46, 34].map(|width| render(&row, /*seconds*/ 61, width)));
    insta::assert_snapshot!(frames.join("\n"));
}
