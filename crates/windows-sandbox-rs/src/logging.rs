use std::path::Path;

pub fn log_start(_command: &[String], _base_dir: Option<&Path>) {}

pub fn log_success(_command: &[String], _base_dir: Option<&Path>) {}

pub fn log_failure(_command: &[String], _detail: &str, _base_dir: Option<&Path>) {}

// Debug logging helper. Emits only to stderr when SBX_DEBUG=1 to avoid noisy logs.
pub fn debug_log(msg: &str, _base_dir: Option<&Path>) {
    if std::env::var("SBX_DEBUG").ok().as_deref() == Some("1") {
        eprintln!("{msg}");
    }
}

pub fn log_note(_msg: &str, _base_dir: Option<&Path>) {}
