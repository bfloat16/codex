
use super::*;
use crate::tooltips::announcement::parse_announcement_tip_toml;
use pretty_assertions::assert_eq;
use rand::SeedableRng;
use rand::rngs::StdRng;

#[test]
fn random_tooltip_returns_some_tip_when_available() {
    let mut rng = StdRng::seed_from_u64(42);
    assert!(pick_tooltip(&mut rng).is_some());
}

#[test]
fn random_tooltip_is_reproducible_with_seed() {
    let expected = {
        let mut rng = StdRng::seed_from_u64(7);
        pick_tooltip(&mut rng)
    };

    let mut rng = StdRng::seed_from_u64(7);
    assert_eq!(expected, pick_tooltip(&mut rng));
}

#[test]
fn desktop_app_tooltip_uses_supported_platform_launcher() {
    let tooltip = TOOLTIPS
        .iter()
        .copied()
        .find(|tip| tip.contains("Desktop app"));

    if linux_app_tooltip(LinuxDesktopSession::current()).is_some() {
        let tooltip = tooltip.expect("Linux should advertise the desktop app");
        assert_eq!(paid_app_tooltip(), Some(tooltip));
    } else if IS_MACOS {
        let tooltip = tooltip.expect("macOS should advertise the desktop app");
        insta::assert_snapshot!(tooltip, @"Run `codex app` to open the Desktop app (it installs on macOS if needed).");
        assert_eq!(paid_app_tooltip(), Some(APP_TOOLTIP));
    } else if IS_WINDOWS {
        assert_eq!(tooltip, None);
        assert_eq!(paid_app_tooltip(), Some(APP_TOOLTIP));
    } else {
        assert_eq!(tooltip, None);
        assert_eq!(paid_app_tooltip(), None);
    }
}

#[test]
fn linux_desktop_app_tooltip_requires_graphical_native_session() {
    let tooltip = linux_app_tooltip(LinuxDesktopSession {
        has_display: true,
        is_wsl: false,
    })
    .expect("graphical native Linux should advertise the desktop app");
    insta::assert_snapshot!(tooltip, @"Try the **Desktop app** on Linux: install it from https://learn.chatgpt.com/docs/linux/linux-app and run 'chatgpt'.");

    assert_eq!(
        linux_app_tooltip(LinuxDesktopSession {
            has_display: false,
            is_wsl: false,
        }),
        None
    );
    assert_eq!(
        linux_app_tooltip(LinuxDesktopSession {
            has_display: true,
            is_wsl: true,
        }),
        None
    );
}

#[test]
fn paid_tooltip_pool_rotates_between_promos() {
    let mut seen = std::collections::BTreeSet::new();
    for seed in 0..32 {
        let mut rng = StdRng::seed_from_u64(seed);
        seen.insert(pick_paid_tooltip(
            &mut rng, /*fast_mode_enabled*/ false,
        ));
    }

    let expected = std::collections::BTreeSet::from([paid_app_tooltip(), Some(FAST_TOOLTIP)]);
    assert_eq!(seen, expected);
}

#[test]
fn paid_tooltip_pool_skips_fast_when_fast_mode_is_enabled() {
    let mut seen = std::collections::BTreeSet::new();
    for seed in 0..8 {
        let mut rng = StdRng::seed_from_u64(seed);
        seen.insert(pick_paid_tooltip(&mut rng, /*fast_mode_enabled*/ true));
    }

    let expected = std::collections::BTreeSet::from([paid_app_tooltip()]);
    assert_eq!(seen, expected);
    assert!(!seen.contains(&Some(FAST_TOOLTIP)));
}

#[test]
fn announcement_tip_toml_picks_last_matching() {
    let toml = r#"
[[announcements]]
content = "first"
from_date = "2000-01-01"

[[announcements]]
content = "latest match"
version_regex = ".*"
target_app = "cli"

[[announcements]]
content = "should not match"
to_date = "2000-01-01"
        "#;

    assert_eq!(
        Some("latest match".to_string()),
        parse_announcement_tip_toml(toml, /*plan*/ None)
    );

    let toml = r#"
[[announcements]]
content = "first"
from_date = "2000-01-01"
target_app = "cli"

[[announcements]]
content = "latest match"
version_regex = ".*"

[[announcements]]
content = "should not match"
to_date = "2000-01-01"
        "#;

    assert_eq!(
        Some("latest match".to_string()),
        parse_announcement_tip_toml(toml, /*plan*/ None)
    );
}

#[test]
fn announcement_tip_toml_picks_no_match() {
    let toml = r#"
[[announcements]]
content = "first"
from_date = "2000-01-01"
to_date = "2000-01-05"

[[announcements]]
content = "latest match"
version_regex = "invalid_version_name"

[[announcements]]
content = "should not match either "
target_app = "vsce"
        "#;

    assert_eq!(None, parse_announcement_tip_toml(toml, /*plan*/ None));
}

#[test]
fn announcement_tip_toml_bad_deserialization() {
    let toml = r#"
[[announcements]]
content = 123
from_date = "2000-01-01"
        "#;

    assert_eq!(None, parse_announcement_tip_toml(toml, /*plan*/ None));
}

#[test]
fn announcement_tip_toml_parse_comments() {
    let toml = r#"
# Example announcement tips for Codex TUI.
# Each [[announcements]] entry is evaluated in order; the last matching one is shown.
# Dates are UTC, formatted as YYYY-MM-DD. The from_date is inclusive and the to_date is exclusive.
# version_regex matches against the CLI version (env!("CARGO_PKG_VERSION")); omit to apply to all versions.
# target_app specify which app should display the announcement (cli, vsce, ...).
# target_plan_types optionally restricts the announcement to plan types like ["plus", "pro"].
# target_oses optionally restricts the announcement to operating systems like ["macos", "windows"].

[[announcements]]
content = "Welcome to Codex! Check out the new onboarding flow."
from_date = "2024-10-01"
to_date = "2024-10-15"
target_app = "cli"
version_regex = "^0\\.0\\.0$"

[[announcements]]
content = "This is a test announcement"
        "#;

    assert_eq!(
        Some("This is a test announcement".to_string()),
        parse_announcement_tip_toml(toml, /*plan*/ None)
    );
}

#[test]
fn announcement_tip_toml_matches_target_plan_type() {
    let toml = r#"
[[announcements]]
content = "all plans"

[[announcements]]
content = "pro announcement"
target_plan_types = ["pro", "enterprise"]

[[announcements]]
content = "free announcement"
target_plan_types = ["free"]
        "#;

    assert_eq!(
        Some("pro announcement".to_string()),
        parse_announcement_tip_toml(toml, Some(PlanType::Pro))
    );
    assert_eq!(
        Some("free announcement".to_string()),
        parse_announcement_tip_toml(toml, Some(PlanType::Free))
    );
    assert_eq!(
        Some("all plans".to_string()),
        parse_announcement_tip_toml(toml, Some(PlanType::Plus))
    );
    assert_eq!(
        Some("all plans".to_string()),
        parse_announcement_tip_toml(toml, /*plan*/ None)
    );
}

#[test]
fn announcement_tip_toml_rejects_unknown_target_plan_type() {
    let toml = r#"
[[announcements]]
content = "all plans"

[[announcements]]
content = "typo announcement"
target_plan_types = ["prp"]
        "#;

    assert_eq!(
        Some("all plans".to_string()),
        parse_announcement_tip_toml(toml, Some(PlanType::Unknown))
    );
}

#[test]
fn announcement_tip_toml_matches_target_os() {
    let toml = r#"
[[announcements]]
content = "linux announcement"
target_oses = ["linux"]

[[announcements]]
content = "macos announcement"
target_oses = ["macos"]

[[announcements]]
content = "windows announcement"
target_oses = ["windows"]
        "#;

    let expected = if cfg!(target_os = "macos") {
        "macos announcement"
    } else if cfg!(target_os = "windows") {
        "windows announcement"
    } else {
        "linux announcement"
    };
    assert_eq!(
        Some(expected.to_string()),
        parse_announcement_tip_toml(toml, /*plan*/ None)
    );
}

#[test]
fn announcement_tip_toml_rejects_unknown_target_os() {
    let toml = r#"
[[announcements]]
content = "all operating systems"

[[announcements]]
content = "typo announcement"
target_oses = ["amiga"]
        "#;

    assert_eq!(
        Some("all operating systems".to_string()),
        parse_announcement_tip_toml(toml, /*plan*/ None)
    );
}
