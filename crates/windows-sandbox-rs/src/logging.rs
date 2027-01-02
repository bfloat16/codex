use std::path::Path;

// Debug logging helper. Emits only to stderr when SBX_DEBUG=1 to avoid noisy logs.
pub fn debug_log(msg: &str, _base_dir: Option<&Path>) {
    if std::env::var("SBX_DEBUG").ok().as_deref() == Some("1") {
        eprintln!("{msg}");
    }
}
