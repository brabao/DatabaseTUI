//! The command line of the `databasetui` binary.

use std::process::Command;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_databasetui"))
}

#[test]
fn version_prints_name_and_version() {
    let out = bin().arg("--version").output().unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("databasetui {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn help_lists_files_and_creates_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("not-yet");
    let out = bin()
        .arg("--help")
        .env("DATABASETUI_HOME", &home)
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("config.toml"), "{text}");
    assert!(text.contains("not-yet"), "{text}");
    assert!(!home.exists(), "--help must not create the folders");
}

#[test]
fn unknown_option_exits_with_2() {
    let out = bin().arg("--nope").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--nope"));
    assert!(out.stdout.is_empty());
}
