use super::normalize_fqdn_candidate;
use super::normalize_host_name;
use super::os_host_name;
use pretty_assertions::assert_eq;

#[test]
fn os_host_name_matches_normalized_kernel_hostname() {
    let kernel_hostname = gethostname::gethostname();

    assert_eq!(
        os_host_name(),
        normalize_host_name(&kernel_hostname.to_string_lossy())
    );
}

#[test]
fn normalize_fqdn_candidate_accepts_dns_qualified_name() {
    assert_eq!(
        normalize_fqdn_candidate("runner-01.ci.example.com"),
        Some("runner-01.ci.example.com".to_string())
    );
}

#[test]
fn normalize_fqdn_candidate_rejects_short_name() {
    assert_eq!(normalize_fqdn_candidate("runner-01"), None);
}

#[test]
fn normalize_fqdn_candidate_trims_trailing_dot_and_normalizes_case() {
    assert_eq!(
        normalize_fqdn_candidate("RUNNER-01.CI.EXAMPLE.COM."),
        Some("runner-01.ci.example.com".to_string())
    );
}
