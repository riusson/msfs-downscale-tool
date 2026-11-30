use std::process::Command;

#[test]
fn help_and_version_run_without_a_package() {
    let cli = env!("CARGO_BIN_EXE_msfs-downscale");
    for (arg, expected) in [
        ("--help", "Usage:"),
        ("--version", env!("CARGO_PKG_VERSION")),
    ] {
        let output = Command::new(cli).arg(arg).output().unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8(output.stdout).unwrap().contains(expected));
    }
    let invalid = Command::new(cli).arg("--build").output().unwrap();
    assert_eq!(invalid.status.code(), Some(2));
}
