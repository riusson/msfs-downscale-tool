#![cfg(windows)]

use msfs_downscale::inventory::{scan_packages, validate_roots};
use std::path::PathBuf;

#[test]
#[ignore = "run tests/windows-smb.ps1 to create temporary read-only loopback shares"]
fn loopback_shares_and_mapped_drive() {
    let input = |key| PathBuf::from(std::env::var_os(key).expect("run tests/windows-smb.ps1"));
    let local = input("MSFS_TEST_LOCAL_PACKAGE");
    let unc = input("MSFS_TEST_PARENT_SHARE").join("package");
    let other_share = input("MSFS_TEST_PACKAGE_SHARE");
    let mapped = input("MSFS_TEST_MAPPED_PARENT").join("package");
    let extended = PathBuf::from(format!(
        r"\\?\UNC\{}",
        unc.to_str().unwrap().strip_prefix(r"\\").unwrap()
    ));
    let local_inventory = scan_packages(std::slice::from_ref(&local), None).unwrap();
    for package in [unc, extended, mapped] {
        let source = std::slice::from_ref(&package);
        assert_eq!(scan_packages(source, None).unwrap(), local_inventory);
        let unrelated = local.parent().unwrap().join("unrelated/work");
        assert_eq!(
            validate_roots(source, &[unrelated])
                .unwrap_err()
                .to_string(),
            "cannot establish that roots are disjoint on local volumes"
        );
        for output in [
            &other_share,
            &other_share.join("new/work"),
            &local.join("work"),
        ] {
            assert!(validate_roots(source, std::slice::from_ref(output)).is_err());
        }
        assert!(validate_roots(std::slice::from_ref(&local), &[package.join("new")]).is_err());
        assert!(validate_roots(&[local.clone(), package], &[]).is_err());
    }
}
