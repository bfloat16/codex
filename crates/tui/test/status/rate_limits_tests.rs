use super::CreditsSnapshotDisplay;
use super::RateLimitSnapshotDisplay;
use super::RateLimitWindowDisplay;
use super::StatusRateLimitData;
use super::compose_rate_limit_data_many;
use chrono::Local;
use pretty_assertions::assert_eq;

fn window(used_percent: f64) -> RateLimitWindowDisplay {
    RateLimitWindowDisplay {
        used_percent,
        resets_at: Some("soon".to_string()),
        window_minutes: Some(300),
    }
}

#[test]
fn non_codex_single_limit_renders_combined_row() {
    let now = Local::now();
    let codex = RateLimitSnapshotDisplay {
        limit_name: "codex".to_string(),
        captured_at: now,
        primary: Some(window(/*used_percent*/ 10.0)),
        secondary: None,
        credits: Some(CreditsSnapshotDisplay {
            has_credits: true,
            unlimited: false,
            balance: Some("25".to_string()),
        }),
        individual_limit: None,
    };
    let other = RateLimitSnapshotDisplay {
        limit_name: "codex-other".to_string(),
        captured_at: now,
        primary: Some(window(/*used_percent*/ 20.0)),
        secondary: None,
        credits: Some(CreditsSnapshotDisplay {
            has_credits: true,
            unlimited: false,
            balance: Some("99".to_string()),
        }),
        individual_limit: None,
    };

    let rows = match compose_rate_limit_data_many(&[codex, other], now) {
        StatusRateLimitData::Available(rows) => rows,
        other => panic!("unexpected status: {other:?}"),
    };

    let labels: Vec<String> = rows.iter().map(|row| row.label.clone()).collect();
    assert_eq!(
        labels,
        vec![
            "5h limit".to_string(),
            "Credits".to_string(),
            "codex-other 5h limit".to_string(),
            "Credits".to_string(),
        ]
    );
    assert_eq!(rows.iter().filter(|row| row.label == "Credits").count(), 2);
}

#[test]
fn non_codex_multi_limit_keeps_group_row() {
    let now = Local::now();
    let other = RateLimitSnapshotDisplay {
        limit_name: "codex-other".to_string(),
        captured_at: now,
        primary: Some(RateLimitWindowDisplay {
            used_percent: 20.0,
            resets_at: Some("soon".to_string()),
            window_minutes: Some(60),
        }),
        secondary: Some(RateLimitWindowDisplay {
            used_percent: 40.0,
            resets_at: Some("later".to_string()),
            window_minutes: Some(2 * 60),
        }),
        credits: None,
        individual_limit: None,
    };

    let rows = match compose_rate_limit_data_many(&[other], now) {
        StatusRateLimitData::Available(rows) => rows,
        other => panic!("unexpected status: {other:?}"),
    };
    let labels: Vec<String> = rows.iter().map(|row| row.label.clone()).collect();
    assert_eq!(
        labels,
        vec![
            "codex-other limit".to_string(),
            "Usage limit".to_string(),
            "Secondary usage limit".to_string(),
        ]
    );
}
