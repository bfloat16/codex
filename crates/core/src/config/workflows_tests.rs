use super::*;
use pretty_assertions::assert_eq;

fn text(input: &str) -> UserInput {
    UserInput::Text {
        text: input.to_string(),
        text_elements: Vec::new(),
    }
}

#[test]
fn thread_toggle_overrides_config_but_keyword_can_opt_in_for_one_request() {
    for (default, thread, keyword_trigger, message, expected) in [
        (true, None, false, "run", true),
        (true, Some(false), true, "run", false),
        (false, Some(true), false, "run", true),
        (false, Some(false), true, "run ULTRACODE!", true),
        (false, None, false, "ultracode", false),
        (false, None, true, "ultracoder my_ultracode", false),
    ] {
        let config = WorkflowsConfig {
            ultracode: default,
            keyword_trigger,
            ..Default::default()
        };
        assert_eq!(
            WorkflowDirectives::resolve(&config, thread, &[text(message)]),
            WorkflowDirectives {
                ultracode: expected,
                token_target: None,
            }
        );
    }
}

#[test]
fn first_standalone_token_target_does_not_imply_ultracode() {
    let content = [
        text("x+200k ++500k +0k +500kg +18446744073709551615k"),
        text("review +500k, please +100K"),
    ];
    assert_eq!(
        WorkflowDirectives::resolve(
            &WorkflowsConfig::default(),
            /*thread_override*/ None,
            &content,
        ),
        WorkflowDirectives {
            ultracode: false,
            token_target: Some(500_000),
        }
    );
}
