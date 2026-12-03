use super::*;
use std::collections::BTreeSet;
use std::ffi::OsStr;

#[derive(Serialize, Deserialize, Debug, Eq, PartialEq)]
pub(super) struct Content {
    pub size: u64,
    pub hash: String,
}

// None denotes a directory, including empty directories outside layout.json.
pub(super) type Tree = BTreeMap<String, Option<Content>>;

pub(super) fn identity(dir: &Dir) -> io::Result<String> {
    #[cfg(unix)]
    {
        let s = rustix::fs::fstat(dir)?;
        Ok(format!("{}:{}", s.st_dev, s.st_ino))
    }
    #[cfg(windows)]
    {
        let (volume, id) = inventory::windows::identity(&dir.try_clone()?.into_std_file())?;
        Ok(format!("{volume}:{id:x?}"))
    }
}

/// Never follow a nested link, junction or bind mount when descending a package.
fn open_entry(parent: &Dir, name: &OsStr, directory: bool) -> io::Result<File> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
        let flags = if directory {
            OFlags::DIRECTORY
        } else {
            OFlags::NONBLOCK
        };
        let fd = openat2(
            parent,
            name,
            OFlags::RDONLY | flags | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::BENEATH | ResolveFlags::NO_XDEV,
        )?;
        Ok(fd.into())
    }
    #[cfg(windows)]
    {
        use windows_sys::Wdk::Storage::FileSystem::{
            FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
        };
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        let (kind, sharing) = if directory {
            (FILE_DIRECTORY_FILE, FILE_SHARE_READ | FILE_SHARE_WRITE)
        } else {
            (FILE_NON_DIRECTORY_FILE, FILE_SHARE_READ)
        };
        inventory::windows::open_relative(parent, name, FILE_OPEN, kind, sharing)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (parent, name, directory);
        Err(io::Error::other("replacement requires Windows or Linux"))
    }
}

pub(super) fn directory(root: &Dir, path: &str) -> io::Result<Dir> {
    let mut dir = root.try_clone()?;
    if !path.is_empty() {
        inventory::validate_virtual_path(path).map_err(local)?;
        for component in path.split('/') {
            dir = Dir::from_std_file(open_entry(&dir, component.as_ref(), true)?);
        }
    }
    Ok(dir)
}

pub(super) fn regular(dir: &Dir, name: &str) -> io::Result<File> {
    let file = open_entry(dir, name.as_ref(), false)?;
    if !file.metadata()?.is_file() {
        return Err(invalid(format!("not a regular file: {name}")));
    }
    Ok(file)
}

pub(super) fn copy_hash(
    mut file: File,
    mut out: impl Write,
    check: &Check<'_>,
) -> io::Result<Content> {
    let size = file.metadata()?.len();
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    let mut remaining = size;
    while remaining > 0 {
        check()?;
        let n = remaining.min(buffer.len() as u64) as usize;
        file.read_exact(&mut buffer[..n])?;
        out.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
        remaining -= n as u64;
    }
    if file.read(&mut buffer[..1])? != 0 {
        return Err(invalid("file grew during copy"));
    }
    Ok(Content {
        size,
        hash: format!("{:x}", hash.finalize()),
    })
}

pub(super) fn tree(root: &Dir, dest: Option<&Dir>, check: &Check<'_>) -> io::Result<Tree> {
    let mut entries = Tree::new();
    let mut pending = vec![String::new()];
    while let Some(parent) = pending.pop() {
        let dir = directory(root, &parent)?;
        let mut names = BTreeSet::new();
        for entry in dir.entries()? {
            check()?;
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| invalid("non-Unicode backup path"))?;
            inventory::validate_virtual_path(&name).map_err(local)?;
            if !names.insert(inventory::folded(&name)) {
                return Err(invalid(format!("ambiguous backup entry: {name}")));
            }
            let path = if parent.is_empty() {
                name.clone()
            } else {
                format!("{parent}/{name}")
            };
            let meta = dir.symlink_metadata(&name)?;
            #[cfg(windows)]
            {
                use cap_tempfile::cap_std::fs::MetadataExt;
                if meta.file_attributes()
                    & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
                    != 0
                {
                    return Err(invalid(format!("cannot back up reparse point: {path}")));
                }
            }
            let content = if meta.is_dir() {
                if let Some(dest) = dest {
                    dest.create_dir(&path)?;
                }
                pending.push(path.clone());
                None
            } else if meta.is_file() {
                let file = context(regular(&dir, &name), &path)?;
                Some(if let Some(dest) = dest {
                    let mut out = new_file(dest, &path)?;
                    let original_time = file.metadata()?.modified()?;
                    let content = copy_hash(file, &mut out, check)?;
                    out.set_modified(original_time)?;
                    out.sync_all()?;
                    content
                } else {
                    copy_hash(file, io::sink(), check)?
                })
            } else {
                return Err(invalid(format!(
                    "cannot back up link or special file: {path}"
                )));
            };
            entries.insert(path, content);
        }
        if let Some(dest) = dest {
            sync_dir(&directory(dest, &parent)?)?;
        }
    }
    Ok(entries)
}

pub(super) fn ensure_tree(
    root: &Dir,
    expected: &Tree,
    dest: Option<&Dir>,
    check: &Check<'_>,
) -> io::Result<()> {
    let actual = tree(root, dest, check)?;
    if actual != *expected {
        let path = actual
            .keys()
            .chain(expected.keys())
            .find(|k| actual.get(*k) != expected.get(*k));
        return Err(invalid(format!(
            "folder changed: {}",
            path.map(String::as_str).unwrap_or("")
        )));
    }
    Ok(())
}

pub(super) fn sync_dir(dir: &Dir) -> io::Result<()> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, OFlags, fsync, openat};
        fsync(openat(
            dir,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?)?;
    }
    let _ = dir;
    Ok(())
}
