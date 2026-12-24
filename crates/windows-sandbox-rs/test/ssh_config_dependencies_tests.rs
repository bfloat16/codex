
use super::ssh_config_dependency_paths;
use pretty_assertions::assert_eq;
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

#[test]
fn collects_path_directive_profile_entries() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path();
    fs::create_dir_all(home.join(".ssh")).expect("create .ssh");
    fs::write(
        home.join(".ssh/config"),
        r#"
Host devbox
  IdentityFile ~/.keys/id_ed25519
  IdentityFile '~/.keys/quoted key'
  CertificateFile = %d/.certs/devbox-cert.pub
  UserKnownHostsFile ${HOME}/.known_hosts_custom
  GlobalKnownHostsFile ~/.global_known_hosts
  ControlPath ~/.control/%h-%p-%r
  IdentityAgent=%d/.agent/socket
  RevokedHostKeys ~/.revoked/keys
"#,
    )
    .expect("write config");

    assert_eq!(
        vec![
            home.join(".ssh/config"),
            home.join(".keys/id_ed25519"),
            home.join(".keys/quoted key"),
            home.join(".certs/devbox-cert.pub"),
            home.join(".known_hosts_custom"),
            home.join(".global_known_hosts"),
            home.join(".control/%h-%p-%r"),
            home.join(".agent/socket"),
            home.join(".revoked/keys"),
        ],
        slash_paths(ssh_config_dependency_paths(home))
    );
}

#[test]
fn recursively_collects_include_dependencies() {
    let tmp = TempDir::new().expect("tempdir");
    let home = tmp.path();
    let ssh_dir = home.join(".ssh");
    fs::create_dir_all(ssh_dir.join("conf.d")).expect("create conf.d");
    fs::write(ssh_dir.join("config"), "Include conf.d/*.conf\n").expect("write config");
    fs::write(
        ssh_dir.join("conf.d/devbox.conf"),
        "CertificateFile ~/.included/devbox-cert.pub\n",
    )
    .expect("write include");

    assert_eq!(
        vec![
            home.join(".ssh/config"),
            ssh_dir.join("conf.d/devbox.conf"),
            home.join(".included/devbox-cert.pub"),
        ],
        slash_paths(ssh_config_dependency_paths(home))
    );
}

fn slash_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .map(|path| PathBuf::from(path.to_string_lossy().replace('\\', "/")))
        .collect()
}
