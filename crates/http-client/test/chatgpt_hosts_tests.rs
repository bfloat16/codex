use super::*;

#[test]
fn recognizes_chatgpt_hosts_without_suffix_tricks() {
    for host in [
        "chatgpt.com",
        "foo.chatgpt.com",
        "staging.chatgpt.com",
        "chat.openai.com",
        "chatgpt-staging.com",
        "api.chatgpt-staging.com",
    ] {
        assert!(is_allowed_chatgpt_host(host));
    }

    for host in [
        "evilchatgpt.com",
        "chatgpt.com.evil.example",
        "api.openai.com",
        "foo.chat.openai.com",
    ] {
        assert!(!is_allowed_chatgpt_host(host));
    }
}
