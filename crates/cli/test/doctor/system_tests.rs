use pretty_assertions::assert_eq;

use super::*;

#[test]
fn system_check_reports_os_language_locale_editor_and_pager_env() {
    let mut locale_env = BTreeMap::new();
    locale_env.insert("LANG".to_string(), "en_US.UTF-8".to_string());
    let editor_env = BTreeMap::from([
        ("EDITOR".to_string(), "vim".to_string()),
        ("VISUAL".to_string(), "code --wait".to_string()),
    ]);
    let pager_env = BTreeMap::from([
        ("GH_PAGER".to_string(), "less".to_string()),
        ("GIT_PAGER".to_string(), "delta".to_string()),
        ("LESS".to_string(), "-FRX".to_string()),
        ("PAGER".to_string(), "less -R".to_string()),
    ]);
    let check = system_check_from_inputs(SystemCheckInputs {
        os: "macOS 15.0".to_string(),
        os_type: "macos".to_string(),
        os_version: "15.0".to_string(),
        os_language: Some("en-US".to_string()),
        locale_env,
        editor_env,
        pager_env,
    });

    assert_eq!(check.summary, "OS language en-US");
    assert_eq!(
        check.details,
        vec![
            "os: macOS 15.0",
            "os type: macos",
            "os version: 15.0",
            "os language: en-US",
            "LANG: en_US.UTF-8",
            "VISUAL: code --wait",
            "EDITOR: vim",
            "PAGER: less -R",
            "GIT_PAGER: delta",
            "GH_PAGER: less",
            "LESS: -FRX",
        ]
    );
}

#[test]
fn system_check_handles_missing_os_language() {
    let check = system_check_from_inputs(SystemCheckInputs {
        os: "Linux".to_string(),
        os_type: "linux".to_string(),
        os_version: "unknown".to_string(),
        os_language: None,
        locale_env: BTreeMap::new(),
        editor_env: BTreeMap::from([
            ("EDITOR".to_string(), "not set".to_string()),
            ("VISUAL".to_string(), "not set".to_string()),
        ]),
        pager_env: BTreeMap::new(),
    });

    assert_eq!(check.summary, "OS language unavailable");
    assert_eq!(
        check.details,
        vec![
            "os: Linux",
            "os type: linux",
            "os version: unknown",
            "os language: unavailable",
            "VISUAL: not set",
            "EDITOR: not set",
        ]
    );
}
