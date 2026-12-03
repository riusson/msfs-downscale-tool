use super::{InventoryError, Result};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Component, Path, PathBuf, Prefix};
use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
    FILE_SHARE_READ, FileIdInfo, GetDriveTypeW, GetFileInformationByHandleEx,
    GetFinalPathNameByHandleW, VOLUME_NAME_DOS, VOLUME_NAME_GUID,
};
use windows_sys::Win32::System::WindowsProgramming::{
    DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE,
};

pub(crate) fn directory(path: &Path) -> io::Result<File> {
    let directory = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if !directory.metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(directory)
}

type FileId = (u64, [u8; 16]);

pub(crate) fn identity(file: &File) -> io::Result<FileId> {
    let mut info = FILE_ID_INFO::default();
    // The borrowed handle and the typed output buffer live through the call.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.FileId.Identifier == [0; 16] || info.FileId.Identifier == [0xff; 16] {
        return Err(io::ErrorKind::Unsupported.into());
    }
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}

pub(crate) fn final_path(file: &File, volume: u32) -> io::Result<PathBuf> {
    let mut buf = vec![0u16; 512];
    loop {
        // Win32 reports a required buffer size (including NUL) on truncation.
        let n = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                FILE_NAME_NORMALIZED | volume,
            )
        } as usize;
        if n == 0 {
            return Err(io::Error::last_os_error());
        }
        if n < buf.len() {
            return Ok(OsString::from_wide(&buf[..n]).into());
        }
        buf.resize(n, 0);
    }
}

pub(super) fn source_file(root: &Path, resolved: &Path, relative: &str) -> Result<File> {
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(resolved)
        .map_err(|err| {
            let reason = if err.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) {
                "source file is in use; retry when the update finishes"
            } else {
                "cannot open source for stable reading"
            };
            InventoryError::at(reason, relative)
        })?;
    let actual = final_path(&file, VOLUME_NAME_DOS)
        .map_err(|_| InventoryError::at("cannot resolve open source file", relative))?;
    if !actual.starts_with(root) {
        return Err(InventoryError::at(
            "source file resolves outside package",
            relative,
        ));
    }
    Ok(file)
}

fn unknown_roots() -> InventoryError {
    InventoryError::new("cannot establish that roots are disjoint on local volumes")
}

pub(super) struct LocalRoot {
    // A directory identity anchors the remaining components at this offset.
    directories: BTreeMap<FileId, usize>,
    components: Vec<OsString>,
}

impl LocalRoot {
    pub(super) fn new(root: &super::paths::Root) -> Result<Self> {
        let Some(Component::Prefix(prefix)) = root.spelling.components().next() else {
            return Err(unknown_roots());
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return Err(unknown_roots());
        };
        let drive = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
        if !matches!(
            unsafe { GetDriveTypeW(drive.as_ptr()) },
            DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK | DRIVE_CDROM
        ) {
            return Err(unknown_roots());
        }

        let handle = root
            .dir
            .try_clone()
            .map_err(|_| unknown_roots())?
            .into_std_file();
        let path = final_path(&handle, VOLUME_NAME_GUID).map_err(|_| unknown_roots())?;
        // A local spelling can still traverse a reparse point to an SMB share,
        // which has no local volume GUID path.
        if !path
            .as_os_str()
            .to_str()
            .is_some_and(|s| s.starts_with(r"\\?\Volume{"))
        {
            return Err(unknown_roots());
        }
        let mut directories = BTreeMap::new();
        let mut components = Vec::new();
        let ancestors: Vec<_> = path.ancestors().collect();
        for ancestor in ancestors.into_iter().rev() {
            let id = if ancestor == path {
                identity(&handle)
            } else {
                directory(ancestor).and_then(|parent| identity(&parent))
            }
            .map_err(|_| unknown_roots())?;
            if let Some(name) = ancestor.file_name() {
                components.push(name.to_owned());
            }
            if directories.insert(id, components.len()).is_some() {
                return Err(unknown_roots());
            }
        }
        components.extend(root.missing.iter().map(OsStr::to_owned));
        Ok(Self {
            directories,
            components,
        })
    }

    pub(super) fn overlaps(&self, other: &Self) -> Result<bool> {
        let common = self
            .directories
            .iter()
            .filter_map(|(id, a)| other.directories.get(id).map(|b| (*a, *b)))
            .max();
        let Some((a, b)) = common else {
            return Ok(false);
        };
        for (left, right) in self.components[a..].iter().zip(&other.components[b..]) {
            if !same_name(left, right)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

fn same_name(left: &OsStr, right: &OsStr) -> Result<bool> {
    let a: Vec<_> = left.encode_wide().collect();
    let b: Vec<_> = right.encode_wide().collect();
    // Components are bounded by Win32 path lengths and are not NUL-terminated.
    let result =
        unsafe { CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1) };
    if result == 0 {
        return Err(unknown_roots());
    }
    Ok(result == CSTR_EQUAL)
}

#[cfg(test)]
pub(crate) fn junction(alias: &Path, target: &Path) {
    let status = std::process::Command::new("pwsh.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "New-Item -ErrorAction Stop -ItemType Junction -Path $env:TEST_ALIAS -Target $env:TEST_TARGET | Out-Null"])
        .env("TEST_ALIAS", alias)
        .env("TEST_TARGET", target)
        .status()
        .unwrap();
    assert!(status.success());
}
