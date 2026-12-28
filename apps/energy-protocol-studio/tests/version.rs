use std::process::Command;

#[test]
fn version_prints_only_the_build_version_without_opening_the_desktop() {
    let home = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_energy-protocol-studio"))
        .arg("--version")
        .env("EPT_CONFIG_DIR", home.path())
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty());
    assert_eq!(
        output.stdout,
        format!("{}\n", ui_egui::BUILD_VERSION).as_bytes()
    );
    assert!(home.path().read_dir().unwrap().next().is_none());
}

#[test]
fn unknown_argument_prints_the_launcher_usage() {
    let output = Command::new(env!("CARGO_BIN_EXE_energy-protocol-studio"))
        .arg("--unknown")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(
        output.stderr,
        b"Usage: energy-protocol-studio [mcp | --version]\n"
    );
}

#[test]
fn relay_uses_only_the_selected_config_directory() {
    let home = tempfile::tempdir().unwrap();
    for (dir, expected) in [
        (home.path(), "Enable MCP in Energy Protocol Studio"),
        (std::path::Path::new("relative"), "absolute path"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_energy-protocol-studio"))
            .arg("mcp")
            .env("EPT_CONFIG_DIR", dir)
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
    assert!(home.path().read_dir().unwrap().next().is_none());
}
