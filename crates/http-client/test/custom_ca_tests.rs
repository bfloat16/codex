use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::BuildCustomCaTransportError;
use super::CODEX_CA_CERT_ENV;
use super::EnvSource;
use super::SSL_CERT_FILE_ENV;
use super::maybe_build_rustls_client_config_with_env;

const TEST_CERT: &str = include_str!("../tests/fixtures/test-ca.pem");

struct MapEnv {
    values: HashMap<String, String>,
}

impl EnvSource for MapEnv {
    fn var(&self, key: &str) -> Option<String> {
        self.values.get(key).cloned()
    }
}

fn map_env(pairs: &[(&str, &str)]) -> MapEnv {
    MapEnv {
        values: pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect(),
    }
}

fn write_cert_file(temp_dir: &TempDir, name: &str, contents: &str) -> PathBuf {
    let path = temp_dir.path().join(name);
    fs::write(&path, contents).unwrap_or_else(|error| {
        panic!("write cert fixture failed for {}: {error}", path.display())
    });
    path
}

#[test]
fn ca_path_prefers_codex_env() {
    let env = map_env(&[
        (CODEX_CA_CERT_ENV, "/tmp/codex.pem"),
        (SSL_CERT_FILE_ENV, "/tmp/fallback.pem"),
    ]);

    assert_eq!(
        env.configured_ca_bundle().map(|bundle| bundle.path),
        Some(PathBuf::from("/tmp/codex.pem"))
    );
}

#[test]
fn ca_path_falls_back_to_ssl_cert_file() {
    let env = map_env(&[(SSL_CERT_FILE_ENV, "/tmp/fallback.pem")]);

    assert_eq!(
        env.configured_ca_bundle().map(|bundle| bundle.path),
        Some(PathBuf::from("/tmp/fallback.pem"))
    );
}

#[test]
fn ca_path_ignores_empty_values() {
    let env = map_env(&[
        (CODEX_CA_CERT_ENV, ""),
        (SSL_CERT_FILE_ENV, "/tmp/fallback.pem"),
    ]);

    assert_eq!(
        env.configured_ca_bundle().map(|bundle| bundle.path),
        Some(PathBuf::from("/tmp/fallback.pem"))
    );
}

#[test]
fn rustls_config_uses_custom_ca_bundle_when_configured() {
    let temp_dir = TempDir::new().expect("tempdir");
    let cert_path = write_cert_file(&temp_dir, "ca.pem", TEST_CERT);
    let env = map_env(&[(CODEX_CA_CERT_ENV, cert_path.to_string_lossy().as_ref())]);

    let config = maybe_build_rustls_client_config_with_env(&env)
        .expect("rustls config")
        .expect("custom CA config should be present");

    assert!(config.enable_sni);
}

#[test]
fn rustls_config_reports_invalid_ca_file() {
    let temp_dir = TempDir::new().expect("tempdir");
    let cert_path = write_cert_file(&temp_dir, "empty.pem", "");
    let env = map_env(&[(CODEX_CA_CERT_ENV, cert_path.to_string_lossy().as_ref())]);

    let error = maybe_build_rustls_client_config_with_env(&env).expect_err("invalid CA");

    assert!(matches!(
        error,
        BuildCustomCaTransportError::InvalidCaFile { .. }
    ));
}
