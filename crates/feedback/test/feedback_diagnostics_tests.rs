
use pretty_assertions::assert_eq;

use super::FeedbackDiagnostic;
use super::FeedbackDiagnostics;

#[test]
fn collect_from_pairs_reports_raw_values_and_attachment() {
    let diagnostics = FeedbackDiagnostics::collect_from_pairs([
        (
            "HTTPS_PROXY",
            "https://user:password@secure-proxy.example.com:443?secret=1",
        ),
        ("http_proxy", "proxy.example.com:8080"),
        ("all_proxy", "socks5h://all-proxy.example.com:1080"),
    ]);

    assert_eq!(
        diagnostics,
        FeedbackDiagnostics {
            diagnostics: vec![FeedbackDiagnostic {
                headline: "Proxy environment variables are set and may affect connectivity."
                    .to_string(),
                details: vec![
                    "http_proxy = proxy.example.com:8080".to_string(),
                    "HTTPS_PROXY = https://user:password@secure-proxy.example.com:443?secret=1"
                        .to_string(),
                    "all_proxy = socks5h://all-proxy.example.com:1080".to_string(),
                ],
            },],
        }
    );

    assert_eq!(
        diagnostics.attachment_text(),
        Some(
            r#"Connectivity diagnostics

- Proxy environment variables are set and may affect connectivity.
  - http_proxy = proxy.example.com:8080
  - HTTPS_PROXY = https://user:password@secure-proxy.example.com:443?secret=1
  - all_proxy = socks5h://all-proxy.example.com:1080"#
                .to_string()
        )
    );
}

#[test]
fn collect_from_pairs_ignores_absent_values() {
    let diagnostics = FeedbackDiagnostics::collect_from_pairs(Vec::<(String, String)>::new());
    assert_eq!(diagnostics, FeedbackDiagnostics::default());
    assert_eq!(diagnostics.attachment_text(), None);
}

#[test]
fn collect_from_pairs_preserves_whitespace_and_empty_values() {
    let diagnostics =
        FeedbackDiagnostics::collect_from_pairs([("HTTP_PROXY", "  proxy with spaces  ")]);

    assert_eq!(
        diagnostics,
        FeedbackDiagnostics {
            diagnostics: vec![FeedbackDiagnostic {
                headline: "Proxy environment variables are set and may affect connectivity."
                    .to_string(),
                details: vec!["HTTP_PROXY =   proxy with spaces  ".to_string()],
            },],
        }
    );
}

#[test]
fn collect_from_pairs_reports_values_verbatim() {
    let proxy_value = "not a valid proxy";
    let diagnostics = FeedbackDiagnostics::collect_from_pairs([("HTTP_PROXY", proxy_value)]);

    assert_eq!(
        diagnostics,
        FeedbackDiagnostics {
            diagnostics: vec![FeedbackDiagnostic {
                headline: "Proxy environment variables are set and may affect connectivity."
                    .to_string(),
                details: vec!["HTTP_PROXY = not a valid proxy".to_string()],
            },],
        }
    );
}
