use super::{Dir, Root};
use std::{ffi::OsStr, io};

// A Linux directory handle pins the inode, not its location. Check from the
// filesystem root down so each checked parent protects its child's name.
#[cfg(target_os = "linux")]
pub(super) fn check_writable_ancestry(existing: &std::path::Path, dir: &Dir) -> io::Result<()> {
    use rustix::fs::{CWD, Mode, OFlags, openat};
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let ancestors = || crate::inventory::linux::Mounts::read()?.writable_ancestors(existing);
    let paths = ancestors().map_err(super::local)?;
    for path in &paths {
        let mut held = openat(CWD, "/", flags, Mode::empty())?;
        check_writable_owner(&held)?;
        for component in path.strip_prefix("/").map_err(io::Error::other)? {
            held = openat(&held, component, flags, Mode::empty())?;
            check_writable_owner(&held)?;
        }
        if path == existing {
            let checked = Dir::from_std_file(held.into());
            if volume_id(&checked)? != volume_id(dir)?
                || rustix::fs::fstat(&checked)?.st_ino != rustix::fs::fstat(dir)?.st_ino
            {
                return Err(io::Error::other(
                    "writable directory changed during validation",
                ));
            }
        }
    }
    // A subtree bind's backing parent could move while its ancestry was checked.
    if paths.len() > 1 && ancestors().map_err(super::local)? != paths {
        return Err(io::Error::other(
            "writable bind mount changed during validation",
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn check_writable_owner(fd: impl std::os::fd::AsFd) -> io::Result<()> {
    let stat = rustix::fs::fstat(fd)?;
    let trusted_owner = stat.st_uid == 0 || stat.st_uid == rustix::process::geteuid().as_raw();
    // In a trusted sticky parent (e.g. /tmp), only a child's owner or the
    // parent owner can rename it. Check the owner of every child we accept.
    if !trusted_owner || (stat.st_mode & 0o022 != 0 && stat.st_mode & 0o1000 == 0) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "choose a writable path whose directories cannot be renamed by another user",
        ));
    }
    Ok(())
}

// `name` is one validated, previously missing component. Concurrent builders may
// create the same shared parent; never follow a link they leave in its place.
#[cfg(unix)]
pub(super) fn create_or_open_child(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    use rustix::fs::{Mode, OFlags, mkdirat};
    use rustix::io::Errno;
    match mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(Errno::EXIST) => (),
        Err(e) => return Err(e.into()),
    }
    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    #[cfg(target_os = "linux")]
    let fd = rustix::fs::openat2(
        parent,
        name,
        flags | OFlags::PATH,
        Mode::empty(),
        rustix::fs::ResolveFlags::NO_XDEV | rustix::fs::ResolveFlags::BENEATH,
    )?;
    #[cfg(not(target_os = "linux"))]
    let fd = rustix::fs::openat(parent, name, flags | OFlags::RDONLY, Mode::empty())?;
    #[cfg(target_os = "linux")]
    check_writable_owner(&fd)?;
    Ok(Dir::from_std_file(fd.into()))
}

#[cfg(windows)]
pub(super) fn create_or_open_child(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    use windows_sys::Wdk::Storage::FileSystem::{FILE_DIRECTORY_FILE, FILE_OPEN_IF};
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    crate::inventory::windows::open_relative(
        parent,
        name,
        FILE_OPEN_IF,
        FILE_DIRECTORY_FILE,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
    )
    .map(Dir::from_std_file)
}

pub(super) fn check_directory(dir: &Dir, root: &Root) -> io::Result<()> {
    if std::fs::canonicalize(&root.spelling)? != root.existing.join(&root.missing)
        || !crate::inventory::same_directory(dir, &root.spelling)?
    {
        return Err(io::Error::other("writable directory changed during build"));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn volume_id(dir: &Dir) -> io::Result<(u32, u32, u64)> {
    use rustix::fs::{AtFlags, StatxFlags, statx};
    // Distinct bind mounts can have the same device but reject a rename with EXDEV.
    let stat = statx(dir, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)?;
    if stat.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(io::Error::other("cannot identify filesystem mount"));
    }
    Ok((stat.stx_dev_major, stat.stx_dev_minor, stat.stx_mnt_id))
}

// Bind mounts have separate rename boundaries but draw from the same free space.
#[cfg(unix)]
pub(super) fn capacity_id(dir: &Dir) -> io::Result<rustix::fs::Dev> {
    Ok(rustix::fs::fstat(dir)?.st_dev)
}

#[cfg(all(unix, not(target_os = "linux")))]
pub(super) use capacity_id as volume_id;

#[cfg(windows)]
pub(super) use volume_id as capacity_id;

#[cfg(windows)]
pub(super) fn volume_id(dir: &Dir) -> io::Result<std::ffi::OsString> {
    use crate::inventory::windows::final_path;
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::VOLUME_NAME_GUID;
    let path = final_path(&dir.try_clone()?.into_std_file(), VOLUME_NAME_GUID)?;
    if let Some(Component::Prefix(prefix)) = path.components().next()
        && let Prefix::Verbatim(volume) = prefix.kind()
        && volume.to_str().is_some_and(|s| s.starts_with("Volume{"))
    {
        return Ok(volume.to_owned());
    }
    Err(io::Error::other("cannot identify local filesystem volume"))
}

#[cfg(unix)]
pub(super) fn available(dir: &Dir) -> io::Result<u64> {
    let space = rustix::fs::fstatvfs(dir)?;
    Ok(space.f_bavail.saturating_mul(space.f_frsize))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn check_child(parent: &Dir, name: &str, child: &Dir) -> io::Result<()> {
    use rustix::fs::{AtFlags, fstat, statat};
    let held = fstat(child)?;
    let named = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if (held.st_dev, held.st_ino) != (named.st_dev, named.st_ino) {
        return Err(io::Error::other(format!(
            "verified {name} directory changed"
        )));
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn publish(
    stage: &Dir,
    output: Dir,
    parent: &Dir,
    name: &OsStr,
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    before_rename()?;
    check_child(stage, "package", &output)?;
    rename_new(stage, "package".as_ref(), parent, name)
}

pub(super) fn rename_new(from: &Dir, old: &OsStr, to: &Dir, new: &OsStr) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{RenameFlags, renameat_with};
        Ok(renameat_with(from, old, to, new, RenameFlags::NOREPLACE)?)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{MOVEFILE_WRITE_THROUGH, MoveFileExW};
        let from = wide_path(from, old)?;
        let to = wide_path(to, new)?;
        if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (from, old, to, new);
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
pub(super) fn publish(
    _: &Dir,
    _: Dir,
    _: &Dir,
    _: &OsStr,
    _: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no atomic no-replace directory rename",
    ))
}

#[cfg(windows)]
pub(super) fn wide_path(dir: &Dir, child: &OsStr) -> io::Result<Vec<u16>> {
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
pub(super) fn publish(
    _: &Dir,
    output: Dir,
    parent: &Dir,
    name: &OsStr,
    before_rename: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    use crate::inventory::windows::{directory, final_path, identity};
    use std::fs::File;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_RENAME_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, FileRenameInfo,
        SetFileInformationByHandle, VOLUME_NAME_DOS,
    };
    let output = output.into_std_file();
    let path = final_path(&output, VOLUME_NAME_DOS)?;
    let expected = identity(&output)?;
    // Pin the file ID while exchanging cap-std's deny-delete handle for one
    // with DELETE access. A replacement cannot inherit an open object's ID.
    let held = directory(&path)?;
    if identity(&held)? != expected {
        return Err(io::Error::other("verified bundle directory changed"));
    }
    drop(output);
    let rename = File::options()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES | FILE_TRAVERSE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    if identity(&rename)? != expected {
        return Err(io::Error::other("verified bundle directory changed"));
    }
    drop(held);
    let to = wide_path(parent, name)?;
    let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let bytes = offset + size_of_val(to.as_slice());
    let length = u32::try_from(bytes).map_err(|_| io::Error::other("rename path too long"))?;
    // Pointer-aligned, zeroed header (ReplaceIfExists=false, RootDirectory=NULL)
    // followed by the entire UTF-16 destination including its terminator.
    let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
    let info = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    unsafe {
        (*info).FileNameLength = length - offset as u32 - 2;
        std::ptr::copy_nonoverlapping(
            to.as_ptr(),
            storage.as_mut_ptr().cast::<u8>().add(offset).cast(),
            to.len(),
        );
    }
    before_rename()?;
    let rename = Dir::from_std_file(rename);
    let ok = unsafe {
        SetFileInformationByHandle(rename.as_raw_handle(), FileRenameInfo, info.cast(), length)
    };
    if ok == 0 {
        let error = io::Error::last_os_error();
        return Err(io::Error::new(
            error.kind(),
            format!("rename verified directory handle: {error}"),
        ));
    }
    Ok(())
}
