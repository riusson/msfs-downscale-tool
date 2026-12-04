use std::path::Path;

pub fn directory_link(target: &Path, link: &Path, junction: bool) {
    #[cfg(unix)]
    {
        let _ = junction;
        std::os::unix::fs::symlink(target, link).unwrap();
    }
    #[cfg(windows)]
    if junction {
        let made = std::process::Command::new("pwsh")
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "New-Item -ItemType Junction -Path $env:MSFS_LINK -Target $env:MSFS_TARGET -ErrorAction Stop | Out-Null"])
            .env("MSFS_LINK", link).env("MSFS_TARGET", target).output().unwrap();
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
    } else {
        std::os::windows::fs::symlink_dir(target, link).unwrap();
    }
}
