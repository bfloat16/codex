use super::*;
use pretty_assertions::assert_eq;
use std::slice::from_ref;

fn all_enabled_flags() -> BuiltinCommandFlags {
    BuiltinCommandFlags {
        collaboration_modes_enabled: true,
        token_activity_command_enabled: true,
        service_tier_commands_enabled: true,
        goal_command_enabled: true,
        persistent_command_description: Some("enable persistent mode"),
        personality_command_enabled: true,
        worktrees_enabled: true,
        allow_elevate_sandbox: true,
        side_conversation_active: false,
    }
}

#[test]
fn worktree_command_lookup_requires_feature() {
    assert_eq!(
        find_builtin_command("worktree", BuiltinCommandFlags::default()),
        None
    );
    assert_eq!(
        find_builtin_command("worktree", all_enabled_flags()),
        Some(SlashCommand::Worktree)
    );
}

#[test]
fn debug_command_still_resolves_for_dispatch() {
    let cmd = find_builtin_command("debug-config", all_enabled_flags());
    assert_eq!(cmd, Some(SlashCommand::DebugConfig));
}

#[test]
fn clear_command_resolves_for_dispatch() {
    assert_eq!(
        find_builtin_command("clear", all_enabled_flags()),
        Some(SlashCommand::Clear)
    );
}

#[test]
fn goal_command_allows_extra_os_for_dispatch() {
    assert_eq!(
        find_builtin_command("goooooooooooal", all_enabled_flags()),
        Some(SlashCommand::Goal)
    );
}

#[test]
fn stop_command_resolves_for_dispatch() {
    assert_eq!(
        find_builtin_command("stop", all_enabled_flags()),
        Some(SlashCommand::Stop)
    );
}

#[test]
fn clean_command_alias_resolves_for_dispatch() {
    assert_eq!(
        find_builtin_command("clean", all_enabled_flags()),
        Some(SlashCommand::Stop)
    );
}

#[test]
fn service_tier_commands_are_hidden_when_disabled() {
    let mut flags = all_enabled_flags();
    flags.service_tier_commands_enabled = false;
    let commands = vec![ServiceTierCommand {
        id: "priority".to_string(),
        name: "fast".to_string(),
        description: "fastest inference".to_string(),
    }];

    assert_eq!(find_slash_command("fast", flags, &commands), None);
}

#[test]
fn all_service_tiers_are_exposed_as_commands_after_model() {
    let commands = vec![
        ServiceTierCommand {
            id: "priority".to_string(),
            name: "fast".to_string(),
            description: "fastest inference".to_string(),
        },
        ServiceTierCommand {
            id: "batch".to_string(),
            name: "slow".to_string(),
            description: "slower inference with lower priority".to_string(),
        },
    ];

    let items = commands_for_input(all_enabled_flags(), &commands);
    let model_idx = items
        .iter()
        .position(|item| matches!(item, SlashCommandItem::Builtin(SlashCommand::Model)))
        .expect("model command should be visible");
    let inserted = items
        .into_iter()
        .skip(model_idx + 1)
        .take(commands.len())
        .collect::<Vec<_>>();
    let expected = commands
        .into_iter()
        .map(SlashCommandItem::ServiceTier)
        .collect::<Vec<_>>();

    assert_eq!(inserted, expected);
}

#[test]
fn goal_command_is_hidden_when_disabled() {
    let mut flags = all_enabled_flags();
    flags.goal_command_enabled = false;
    assert_eq!(find_builtin_command("goal", flags), None);
}

#[test]
fn persistent_command_requires_description_flag() {
    let mut flags = all_enabled_flags();
    assert_eq!(
        find_builtin_command("persistent", flags),
        Some(SlashCommand::Persistent)
    );
    flags.persistent_command_description = None;
    assert_eq!(find_builtin_command("persistent", flags), None);
}

#[test]
fn usage_command_is_hidden_from_input_when_account_token_activity_is_disabled() {
    let mut flags = all_enabled_flags();
    flags.token_activity_command_enabled = false;
    assert_eq!(
        builtins_for_input(flags)
            .into_iter()
            .find(|(_, command)| *command == SlashCommand::Usage),
        None
    );
}

#[test]
fn usage_command_exact_lookup_still_resolves_when_account_token_activity_is_disabled() {
    let mut flags = all_enabled_flags();
    flags.token_activity_command_enabled = false;
    assert_eq!(
        find_builtin_command("usage", flags),
        Some(SlashCommand::Usage)
    );
}

#[test]
fn side_conversation_hides_commands_without_side_flag() {
    let commands = builtins_for_input(BuiltinCommandFlags {
        side_conversation_active: true,
        ..all_enabled_flags()
    })
    .into_iter()
    .map(|(_, command)| command)
    .collect::<Vec<_>>();

    assert_eq!(
        commands,
        vec![
            SlashCommand::Ide,
            SlashCommand::Agents,
            SlashCommand::Tasks,
            SlashCommand::Copy,
            SlashCommand::Export,
            SlashCommand::Raw,
            SlashCommand::Diff,
            SlashCommand::Mention,
            SlashCommand::Status,
            SlashCommand::Pwd,
            SlashCommand::Usage,
        ]
    );
}

#[test]
fn side_conversation_exact_lookup_still_resolves_hidden_commands_for_dispatch_error() {
    assert_eq!(
        find_builtin_command(
            "review",
            BuiltinCommandFlags {
                side_conversation_active: true,
                ..all_enabled_flags()
            },
        ),
        Some(SlashCommand::Review)
    );
}

#[test]
fn side_conversation_exact_lookup_still_resolves_service_tier_commands_for_dispatch_error() {
    let command = ServiceTierCommand {
        id: "priority".to_string(),
        name: "fast".to_string(),
        description: "fastest inference".to_string(),
    };
    let flags = BuiltinCommandFlags {
        side_conversation_active: true,
        ..all_enabled_flags()
    };

    assert_eq!(
        find_slash_command("fast", flags, from_ref(&command)),
        Some(SlashCommandItem::ServiceTier(command))
    );
}
