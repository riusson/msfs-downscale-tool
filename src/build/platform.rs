use super::Dir;
use std::{ffi::OsStr, io, path::Path};

// `name` is one validated, previously missing component. Concurrent builders may
// create the same shared parent; never follow a link they leave in its place.
#[cfg(unix)]
pub(super) fn create_or_open_child(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    use rustix::fs::{Mode, OFlags, mkdirat};
    use rustix::io::Errno;
    match mkdirat(parent, name, Mode::from_bits_truncate(0o777)) {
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
    Ok(Dir::from_std_file(fd.into()))
}

#[cfg(windows)]
pub(super) fn create_or_open_child(parent: &Dir, name: &OsStr) -> io::Result<Dir> {
    use std::os::windows::{
        ffi::OsStrExt,
        fs::MetadataExt,
        io::{AsRawHandle, FromRawHandle},
    };
    use windows_sys::{
        Wdk::{
            Foundation::OBJECT_ATTRIBUTES,
            Storage::FileSystem::{
                FILE_DIRECTORY_FILE, FILE_OPEN_IF, FILE_OPEN_REPARSE_POINT,
                FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile,
            },
        },
        Win32::{
            Foundation::{
                OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError, UNICODE_STRING,
            },
            Storage::FileSystem::{
                FILE_ATTRIBUTE_REPARSE_POINT, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE,
            },
            System::IO::IO_STATUS_BLOCK,
        },
    };
    let mut wide: Vec<_> = name.encode_wide().collect();
    let bytes = u16::try_from(size_of_val(wide.as_slice()))
        .map_err(|_| io::Error::other("directory name too long"))?;
    let name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let mut handle = std::ptr::null_mut();
    // NT accepts a single component relative to a live directory handle. Keep the
    // counted name and outputs live through this synchronous create/open.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            FILE_GENERIC_READ,
            &attributes,
            &mut IO_STATUS_BLOCK::default(),
            std::ptr::null(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            FILE_OPEN_IF,
            FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(),
            0,
        )
    };
    if status < 0 {
        return Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ));
    }
    // NtCreateFile returned a new owned handle.
    let file = unsafe { std::fs::File::from_raw_handle(handle) };
    if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(
            "writable directory replaced with a reparse point",
        ));
    }
    Ok(Dir::from_std_file(file))
}

pub(super) fn check_directory(dir: &Dir, path: &Path) -> io::Result<()> {
    if !crate::inventory::same_directory(dir, path)? {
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

#[cfg(all(unix, not(target_os = "linux")))]
pub(super) fn volume_id(dir: &Dir) -> io::Result<rustix::fs::Dev> {
    Ok(rustix::fs::fstat(dir)?.st_dev)
}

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
    use rustix::fs::{RenameFlags, renameat_with};
    before_rename()?;
    check_child(stage, "package", &output)?;
    Ok(renameat_with(
        stage,
        "package",
        parent,
        name,
        RenameFlags::NOREPLACE,
    )?)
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
