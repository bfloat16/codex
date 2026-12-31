use super::*;
use pretty_assertions::assert_eq;
use std::ffi::OsStr;

#[test]
fn deadline_uses_local_time_and_sets_windows_expiry() {
    let now = Instant::now();
    let wall = DateTime::parse_from_rfc3339("2026-12-31T23:59:30+08:00").unwrap();
    let deadline = now + Duration::from_secs(120);
    let notice = Notice::new("Approval needed.", Some(deadline), now, wall).unwrap();
    let body = notice.body();
    insta::assert_snapshot!(body, @"Approval needed. Respond by 00:01:30.");
    let expected_end = DateTime::parse_from_rfc3339("2026-12-31T16:01:30Z")
        .unwrap()
        .timestamp_millis()
        .to_string();
    let windows = notice.windows(Path::new(r"C:\Windows"));
    let vars = windows
        .get_envs()
        .filter(|(key, _)| key.to_string_lossy().starts_with("CODEX_NOTICE_"))
        .collect::<Vec<_>>();
    assert_eq!(
        vars,
        vec![
            (OsStr::new("CODEX_NOTICE_BODY"), Some(OsStr::new(&body))),
            (
                OsStr::new("CODEX_NOTICE_END_MS"),
                Some(OsStr::new(&expected_end))
            ),
        ]
    );
    for command in [notice.macos(), notice.linux()] {
        assert_eq!(command.get_args().last(), Some(OsStr::new(&body)));
    }
}

#[test]
fn expired_deadline_skips_the_alert() {
    let now = Instant::now();
    let wall = Local::now();
    assert!(Notice::new("Approval needed.", Some(now), now, wall).is_none());
}

#[test]
fn untimed_message_stays_out_of_scripts() {
    let message = r#"-flag "quotes" $(example) <tag>&"#;
    let notice = Notice::new(
        message,
        /*deadline*/ None,
        Instant::now(),
        Local::now(),
    )
    .unwrap();
    let windows = notice.windows(Path::new(r"C:\Windows"));
    assert!(
        windows
            .get_args()
            .all(|arg| !arg.to_string_lossy().contains(message))
    );
    assert!(
        windows.get_envs().any(|(key, value)| {
            key == "CODEX_NOTICE_BODY" && value == Some(OsStr::new(message))
        })
    );
    assert!(
        windows
            .get_envs()
            .all(|(key, _)| key != "CODEX_NOTICE_END_MS")
    );
    for command in [notice.macos(), notice.linux()] {
        let mut args = command.get_args().collect::<Vec<_>>();
        assert_eq!(args.pop(), Some(OsStr::new(message)));
        assert!(
            args.iter()
                .all(|arg| !arg.to_string_lossy().contains(message))
        );
    }
}
