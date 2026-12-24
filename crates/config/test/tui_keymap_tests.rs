use super::*;
use pretty_assertions::assert_eq;

#[test]
fn misplaced_action_at_keymap_root_is_rejected() {
    // Actions placed directly under [tui.keymap] instead of a context
    // sub-table (e.g. [tui.keymap.global]) must produce a parse error,
    // not be silently ignored.
    let toml_input = r#"
        open_transcript = "ctrl-s"
    "#;
    let result = toml::from_str::<TuiKeymap>(toml_input);
    assert!(
        result.is_err(),
        "expected error for action at keymap root, got: {result:?}"
    );
}

#[test]
fn misspelled_action_under_context_is_rejected() {
    let toml_input = r#"
        [global]
        open_transcrip = "ctrl-x"
    "#;
    let err =
        toml::from_str::<TuiKeymap>(toml_input).expect_err("expected unknown action under context");
    assert!(
        err.to_string().contains("open_transcrip"),
        "expected error to mention misspelled field, got: {err}"
    );
}

#[test]
fn misspelled_vim_text_object_action_is_rejected() {
    let toml_input = r#"
        [vim_text_object]
        double_quotes = "shift-quote"
    "#;
    let err = toml::from_str::<TuiKeymap>(toml_input)
        .expect_err("expected unknown vim text object action");
    assert!(
        err.to_string().contains("double_quotes"),
        "expected error to mention misspelled field, got: {err}"
    );
}

#[test]
fn removed_backtrack_actions_are_rejected() {
    for (context, action) in [
        ("global", "edit_previous_message"),
        ("global", "confirm_edit_previous_message"),
        ("chat", "edit_previous_message"),
        ("chat", "confirm_edit_previous_message"),
        ("pager", "edit_previous_message"),
        ("pager", "edit_next_message"),
        ("pager", "confirm_edit_message"),
    ] {
        let toml_input = format!(
            r#"
            [{context}]
            {action} = "ctrl-x"
            "#
        );
        let err = toml::from_str::<TuiKeymap>(&toml_input)
            .expect_err("expected removed backtrack action to be rejected");
        assert!(
            err.to_string().contains(action),
            "expected error to mention removed field {action}, got: {err}"
        );
    }
}

#[test]
fn action_under_global_context_is_accepted() {
    let toml_input = r#"
        [global]
        open_transcript = "ctrl-s"
    "#;
    let keymap: TuiKeymap = toml::from_str(toml_input).expect("valid config");
    assert!(keymap.global.open_transcript.is_some());
}

#[test]
fn minus_bindings_under_global_context_are_accepted() {
    for (spec, expected) in [
        (
            "minus",
            KeybindingsSpec::One(KeybindingSpec("minus".to_string())),
        ),
        (
            "alt-minus",
            KeybindingsSpec::One(KeybindingSpec("alt-minus".to_string())),
        ),
    ] {
        let toml_input = format!(
            r#"
            [global]
            open_transcript = "{spec}"
            "#
        );
        let keymap: TuiKeymap = toml::from_str(&toml_input).expect("valid config");
        let mut expected_keymap = TuiKeymap::default();
        expected_keymap.global.open_transcript = Some(expected);

        assert_eq!(keymap, expected_keymap);
    }
}

#[test]
fn function_keys_through_f24_are_accepted() {
    assert_eq!(normalize_keybinding_spec("F13"), Ok("f13".to_string()));
    assert_eq!(normalize_keybinding_spec("f24"), Ok("f24".to_string()));
    assert!(normalize_keybinding_spec("f25").is_err());
}
