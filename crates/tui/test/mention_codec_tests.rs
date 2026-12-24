use super::*;
use pretty_assertions::assert_eq;

#[test]
fn parse_linked_mentions_preserves_byte_offsets_and_trims_paths() {
    let prefix = "before 🦀 ";
    for sigil in [TOOL_MENTION_SIGIL, PLUGIN_TEXT_MENTION_SIGIL] {
        let text = format!("{prefix}[{sigil}tool_1-name] \n\t( skill://路径/SKILL.md ) trailing");
        assert_eq!(
            parse_linked_tool_mention(&text, prefix.len(), sigil),
            Some((
                "tool_1-name",
                "skill://路径/SKILL.md",
                text.len() - " trailing".len()
            ))
        );
    }
}

#[test]
fn parse_linked_mentions_rejects_malformed_links() {
    for text in [
        "[",
        "[$",
        "[$](app://tool)",
        "[$tool.name](app://tool)",
        "[$tool(app://tool)",
        "[$tool]app://tool)",
        "[$tool](app://tool",
        "[$tool]()",
        "[$tool]( \t )",
        "[@tool](app://tool)",
    ] {
        assert_eq!(
            parse_linked_tool_mention(text, /*start*/ 0, TOOL_MENTION_SIGIL),
            None,
            "{text}"
        );
    }
}

#[test]
fn decode_history_mentions_restores_visible_tokens() {
    let decoded = decode_history_mentions_with_at_mentions(
        "Use [$figma](app://figma-1), [$sample](plugin://sample@test), and [$figma](/tmp/figma/SKILL.md).",
        /*at_mentions_enabled*/ true,
    );
    assert_eq!(decoded.text, "Use $figma, $sample, and $figma.");
    assert_eq!(
        decoded.mentions,
        vec![
            LinkedMention {
                sigil: '$',
                mention: "figma".to_string(),
                path: "app://figma-1".to_string(),
            },
            LinkedMention {
                sigil: '$',
                mention: "sample".to_string(),
                path: "plugin://sample@test".to_string(),
            },
            LinkedMention {
                sigil: '$',
                mention: "figma".to_string(),
                path: "/tmp/figma/SKILL.md".to_string(),
            },
        ]
    );
}

#[test]
fn decode_history_mentions_restores_plugin_links_with_at_sigil() {
    let decoded = decode_history_mentions_with_at_mentions(
        "Use [@sample](plugin://sample@test) and [$figma](app://figma-1).",
        /*at_mentions_enabled*/ true,
    );
    assert_eq!(decoded.text, "Use @sample and $figma.");
    assert_eq!(
        decoded.mentions,
        vec![
            LinkedMention {
                sigil: '@',
                mention: "sample".to_string(),
                path: "plugin://sample@test".to_string(),
            },
            LinkedMention {
                sigil: '$',
                mention: "figma".to_string(),
                path: "app://figma-1".to_string(),
            },
        ]
    );
}

#[test]
fn decode_history_mentions_without_at_mentions_uses_legacy_plugin_fallback() {
    let decoded = decode_history_mentions_with_at_mentions(
        "Use [@sample](plugin://sample@test) and [$figma](app://figma-1).",
        /*at_mentions_enabled*/ false,
    );
    assert_eq!(decoded.text, "Use $sample and $figma.");
    assert_eq!(
        decoded.mentions,
        vec![
            LinkedMention {
                sigil: '$',
                mention: "sample".to_string(),
                path: "plugin://sample@test".to_string(),
            },
            LinkedMention {
                sigil: '$',
                mention: "figma".to_string(),
                path: "app://figma-1".to_string(),
            },
        ]
    );
}

#[test]
fn decode_history_mentions_without_at_mentions_ignores_at_non_plugin_paths() {
    let decoded = decode_history_mentions_with_at_mentions(
        "Use [@figma](app://figma-1).",
        /*at_mentions_enabled*/ false,
    );

    assert_eq!(decoded.text, "Use [@figma](app://figma-1).");
    assert_eq!(decoded.mentions, Vec::<LinkedMention>::new());
}

#[test]
fn decode_history_mentions_restores_at_sigil_for_tool_paths() {
    let decoded = decode_history_mentions_with_at_mentions(
        "Use [@figma](app://figma-1).",
        /*at_mentions_enabled*/ true,
    );

    assert_eq!(decoded.text, "Use @figma.");
    assert_eq!(
        decoded.mentions,
        vec![LinkedMention {
            sigil: '@',
            mention: "figma".to_string(),
            path: "app://figma-1".to_string(),
        }]
    );
}

#[test]
fn encode_history_mentions_links_bound_mentions_in_order() {
    let text = "$figma then $sample then $figma then $other";
    let encoded = encode_history_mentions(
        text,
        &[
            LinkedMention {
                sigil: '$',
                mention: "figma".to_string(),
                path: "app://figma-app".to_string(),
            },
            LinkedMention {
                sigil: '$',
                mention: "sample".to_string(),
                path: "plugin://sample@test".to_string(),
            },
            LinkedMention {
                sigil: '$',
                mention: "figma".to_string(),
                path: "/tmp/figma/SKILL.md".to_string(),
            },
        ],
    );
    assert_eq!(
        encoded,
        "[$figma](app://figma-app) then [$sample](plugin://sample@test) then [$figma](/tmp/figma/SKILL.md) then $other"
    );
}

#[test]
fn encode_history_mentions_links_dollar_mentions_after_punctuation() {
    let encoded = encode_history_mentions(
        "($figma)",
        &[LinkedMention {
            sigil: '$',
            mention: "figma".to_string(),
            path: "app://figma".to_string(),
        }],
    );
    assert_eq!(encoded, "([$figma](app://figma))");
}

#[test]
fn encode_history_mentions_links_dollar_mentions_with_path_like_suffixes() {
    let mention = LinkedMention {
        sigil: '$',
        mention: "figma".to_string(),
        path: "app://figma".to_string(),
    };

    assert_eq!(
        encode_history_mentions("$figma/docs", std::slice::from_ref(&mention)),
        "[$figma](app://figma)/docs"
    );
    assert_eq!(
        encode_history_mentions("$figma.suffix", std::slice::from_ref(&mention)),
        "[$figma](app://figma).suffix"
    );
    assert_eq!(
        encode_history_mentions("$figma\\docs", &[mention]),
        "[$figma](app://figma)\\docs"
    );
}

#[test]
fn encode_history_mentions_preserves_at_sigils() {
    let text = "@figma then @sample then $other";
    let encoded = encode_history_mentions(
        text,
        &[
            LinkedMention {
                sigil: '@',
                mention: "figma".to_string(),
                path: "/tmp/figma/SKILL.md".to_string(),
            },
            LinkedMention {
                sigil: '@',
                mention: "sample".to_string(),
                path: "plugin://sample@test".to_string(),
            },
        ],
    );
    assert_eq!(
        encoded,
        "[@figma](/tmp/figma/SKILL.md) then [@sample](plugin://sample@test) then $other"
    );
}

#[test]
fn encode_history_mentions_links_both_sigils_for_same_name() {
    let text = "@figma then $figma";
    let encoded = encode_history_mentions(
        text,
        &[
            LinkedMention {
                sigil: '@',
                mention: "figma".to_string(),
                path: "plugin://figma@test".to_string(),
            },
            LinkedMention {
                sigil: '$',
                mention: "figma".to_string(),
                path: "app://figma".to_string(),
            },
        ],
    );
    assert_eq!(
        encoded,
        "[@figma](plugin://figma@test) then [$figma](app://figma)"
    );
}

#[test]
fn encode_history_mentions_does_not_let_at_token_steal_later_tool_binding() {
    let text = "@figma then $figma";
    let encoded = encode_history_mentions(
        text,
        &[LinkedMention {
            sigil: '$',
            mention: "figma".to_string(),
            path: "app://figma-app".to_string(),
        }],
    );
    assert_eq!(encoded, "@figma then [$figma](app://figma-app)");
}

#[test]
fn encode_history_mentions_links_at_mentions_after_unicode_whitespace() {
    // Fix coverage: full-width space should remain a valid plaintext boundary for `@` links.
    let text = "foo　@sample";
    let encoded = encode_history_mentions(
        text,
        &[LinkedMention {
            sigil: '@',
            mention: "sample".to_string(),
            path: "plugin://sample@test".to_string(),
        }],
    );
    assert_eq!(encoded, "foo　[@sample](plugin://sample@test)");
}

#[test]
fn encode_history_mentions_links_sentence_ending_at_mentions() {
    let text = "Please ask @figma.";
    let encoded = encode_history_mentions(
        text,
        &[LinkedMention {
            sigil: '@',
            mention: "figma".to_string(),
            path: "/tmp/figma/SKILL.md".to_string(),
        }],
    );
    assert_eq!(encoded, "Please ask [@figma](/tmp/figma/SKILL.md).");
}

#[test]
fn encode_history_mentions_links_parenthesized_at_mentions() {
    let text = "Please ask (@figma)";
    let encoded = encode_history_mentions(
        text,
        &[LinkedMention {
            sigil: '@',
            mention: "figma".to_string(),
            path: "plugin://figma@test".to_string(),
        }],
    );
    assert_eq!(encoded, "Please ask ([@figma](plugin://figma@test))");
}

#[test]
fn encode_history_mentions_skips_embedded_at_substrings() {
    let text = "foo@sample.com npx @sample/pkg then @sample";
    let encoded = encode_history_mentions(
        text,
        &[LinkedMention {
            sigil: '@',
            mention: "sample".to_string(),
            path: "plugin://sample@test".to_string(),
        }],
    );
    assert_eq!(
        encoded,
        "foo@sample.com npx @sample/pkg then [@sample](plugin://sample@test)"
    );
}
