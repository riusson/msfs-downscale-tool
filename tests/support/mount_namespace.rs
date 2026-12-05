use super::Fixture;
use rustix::mount::{MountFlags, mount, mount_bind_recursive};
use std::{fs, path::PathBuf};

pub(super) const CHILD: &str = "MSFS_TEST_BACKUP_BIND_ROOT";

pub(super) fn volume_fixture(test: &str) -> Option<Fixture> {
    let Some(root) = std::env::var_os(CHILD).map(PathBuf::from) else {
        run_in_bind_namespace(&Fixture::new(), test);
        return None;
    };
    // A whole filesystem root lets the backing-ancestry check see every parent.
    mount("tmpfs", &root, "tmpfs", MountFlags::empty(), None).unwrap();
    fs::create_dir(root.join("proc")).unwrap();
    mount_bind_recursive("/proc", root.join("proc")).unwrap();
    rustix::process::chroot(&root).unwrap();
    std::env::set_current_dir("/").unwrap();
    fs::create_dir_all(std::env::temp_dir()).unwrap();
    Some(Fixture::new())
}

pub(super) fn run_in_bind_namespace(fixture: &Fixture, test: &str) {
    let output = std::process::Command::new("unshare")
        .args(["-Urm", "--propagation=private"])
        .arg(std::env::current_exe().unwrap())
        .arg(test)
        .env(CHILD, &fixture.0)
        .env("XDG_STATE_HOME", fixture.0.join("state"))
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if stderr.starts_with("unshare:") && stderr.contains("Operation not permitted") {
        eprintln!("SKIP: private mount namespace unavailable: {stderr}");
        return;
    }
    assert!(
        output.status.success(),
        "{}\n{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
}
