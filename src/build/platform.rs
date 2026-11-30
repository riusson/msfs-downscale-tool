use super::Dir;
use std::{ffi::OsStr, io, path::Path};

pub(super) fn check_directory(dir: &Dir, path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    let same = {
        use std::os::unix::fs::MetadataExt;
        let id = |m: std::fs::Metadata| (m.dev(), m.ino());
        id(dir.try_clone()?.into_std_file().metadata()?) == id(std::fs::metadata(path)?)
    };
    #[cfg(windows)]
    let same = {
        use crate::inventory::windows::{directory, identity};
        identity(&dir.try_clone()?.into_std_file())? == identity(&directory(path)?)?
    };
    if !same {
        return Err(io::Error::other("writable directory changed during build"));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn available(dir: &Dir) -> io::Result<u64> {
    let space = rustix::fs::fstatvfs(dir)?;
    Ok(space.f_bavail.saturating_mul(space.f_frsize))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn publish(stage: &Dir, parent: &Dir, name: &OsStr) -> io::Result<()> {
    use rustix::fs::{RenameFlags, renameat_with};
    Ok(renameat_with(
        stage,
        "bundle",
        parent,
        name,
        RenameFlags::NOREPLACE,
    )?)
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
pub(super) fn publish(_: &Dir, _: &Dir, _: &OsStr) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no atomic no-replace directory rename",
    ))
}

#[cfg(windows)]
fn wide_path(dir: &Dir, child: &OsStr) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::VOLUME_NAME_DOS;
    let path =
        crate::inventory::windows::final_path(&dir.try_clone()?.into_std_file(), VOLUME_NAME_DOS)?;
    Ok(path
        .join(child)
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect())
}

#[cfg(windows)]
pub(super) fn available(dir: &Dir) -> io::Result<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path = wide_path(dir, OsStr::new(""))?;
    let mut bytes = 0;
    // `path` is NUL-terminated; the two unused output pointers are optional.
    if unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut bytes,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(bytes)
}

#[cfg(windows)]
pub(super) fn publish(stage: &Dir, parent: &Dir, name: &OsStr) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let from = wide_path(stage, OsStr::new("bundle"))?;
    let to = wide_path(parent, name)?;
    // Both parents stay open. No replacement or cross-volume copy flags.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
