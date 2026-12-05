use super::{InventoryError, Result};
use cap_tempfile::{ambient_authority, cap_std::fs::Dir};
use std::borrow::Borrow;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

// Conservative Unicode comparison on all hosts, including multi-letter
// uppercase mappings (ß) and distinct uppercase forms with a common lower (K).
pub(crate) fn folded(name: &str) -> String {
    name.to_lowercase().to_uppercase()
}

fn valid_component(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let upper = stem.to_uppercase();
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(|c: char| c.is_control() || r#"\/:"<>|?*"#.contains(c))
        && !matches!(
            upper.as_str(),
            "CON" | "NUL" | "PRN" | "AUX" | "CONIN$" | "CONOUT$"
        )
        && !upper
            .strip_prefix("COM")
            .or_else(|| upper.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

/// Validate the wire spelling before passing it to any host filesystem API.
pub fn validate_virtual_path(path: &str) -> Result<()> {
    if path.split('/').all(valid_component) {
        Ok(())
    } else {
        Err(InventoryError::new("unsafe virtual path"))
    }
}

pub(super) fn root_spelling(path: &Path) -> Result<PathBuf> {
    #[cfg(windows)]
    if path.has_root() != path.is_absolute()
        || matches!(path.components().next(), Some(Component::Prefix(_))) && !path.is_absolute()
    {
        return Err(InventoryError::new("root path is drive-relative"));
    }
    if path.as_os_str().is_empty()
        || path.components().any(|c| match c {
            Component::ParentDir => true,
            Component::Normal(name) => !name.to_str().is_some_and(valid_component),
            #[cfg(windows)]
            Component::Prefix(prefix) => {
                use std::path::Prefix::*;
                !matches!(
                    prefix.kind(),
                    Disk(_) | VerbatimDisk(_) | UNC(_, _) | VerbatimUNC(_, _)
                )
            }
            _ => false,
        })
    {
        return Err(InventoryError::new("unsafe root path"));
    }
    std::path::absolute(path).map_err(|_| InventoryError::new("cannot resolve root path"))
}

/// Resolve the existing prefix of a proposed directory. Do not treat a
/// dangling link or a non-directory ancestor as a not-yet-created directory.
pub(crate) fn resolved_root(path: &Path, allow_missing: bool) -> Result<(PathBuf, &Path)> {
    let mut ancestor = path;
    loop {
        match fs::symlink_metadata(ancestor) {
            Ok(_) => break,
            Err(e) if allow_missing && e.kind() == ErrorKind::NotFound => {
                ancestor = ancestor
                    .parent()
                    .ok_or(InventoryError::new("no existing root ancestor"))?;
            }
            Err(_) => return Err(InventoryError::new("cannot inspect root directory")),
        }
    }
    let resolved = fs::canonicalize(ancestor)
        .map_err(|_| InventoryError::new("cannot resolve root directory"))?;
    if !resolved.is_dir() {
        return Err(InventoryError::new("root is not a directory"));
    }
    let suffix = path
        .strip_prefix(ancestor)
        .map_err(|_| InventoryError::new("invalid root ancestor"))?;
    Ok((resolved, suffix))
}

pub(super) fn folded_root(path: &Path) -> Result<PathBuf> {
    path.to_str()
        .map(|s| PathBuf::from(folded(s)))
        .ok_or(InventoryError::new("root path is not Unicode"))
}

/// Check selected packages and all proposed writable roots pairwise (in both
/// directions). Writable directories need not exist. This creates nothing.
pub fn validate_roots(sources: &[PathBuf], writable: &[PathBuf]) -> Result<()> {
    checked_sources(sources, &writable_roots(writable)?).map(|_| ())
}

pub(crate) fn writable_roots(writable: &[PathBuf]) -> Result<Vec<Root>> {
    writable.iter().map(|p| Root::open(p, true)).collect()
}

pub(crate) struct Root {
    pub(crate) spelling: PathBuf,
    pub(crate) existing: PathBuf,
    pub(crate) missing: PathBuf,
    pub(crate) dir: Dir,
    #[cfg(target_os = "linux")]
    pub(super) source_mounts: super::linux::SourceMounts,
}

pub(crate) fn same_directory(dir: &Dir, path: &Path) -> std::io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{AtFlags, CWD, Statx, StatxFlags, statx};
        let fields = StatxFlags::MNT_ID | StatxFlags::INO;
        let identity = |s: Statx| {
            if s.stx_mask & fields.bits() != fields.bits() {
                return Err(std::io::Error::other("cannot identify directory and mount"));
            }
            Ok((s.stx_dev_major, s.stx_dev_minor, s.stx_ino, s.stx_mnt_id))
        };
        let held = statx(dir, "", AtFlags::EMPTY_PATH, fields)?;
        let selected = statx(CWD, path, AtFlags::empty(), fields)?;
        Ok(identity(held)? == identity(selected)?)
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        use std::os::unix::fs::MetadataExt;
        let id = |m: fs::Metadata| (m.dev(), m.ino());
        Ok(id(dir.try_clone()?.into_std_file().metadata()?) == id(fs::metadata(path)?))
    }
    #[cfg(windows)]
    {
        use super::windows::{directory, identity};
        let held = dir.try_clone()?.into_std_file();
        Ok(identity(&held)? == identity(&directory(path)?)?)
    }
}

impl Root {
    pub(crate) fn open(path: &Path, writable: bool) -> Result<Self> {
        let spelling = root_spelling(path)?;
        let (existing, missing) = resolved_root(&spelling, writable)?;
        let open_dir = || {
            #[cfg(windows)]
            if !writable {
                return super::windows::source_directory(&existing).map(Dir::from_std_file);
            }
            Dir::open_ambient_dir(&existing, ambient_authority())
        };
        let dir = open_dir().map_err(|_| InventoryError::new("cannot open root directory"))?;
        let root = Self {
            existing,
            missing: missing.to_owned(),
            spelling,
            dir,
            #[cfg(target_os = "linux")]
            source_mounts: Default::default(),
        };
        #[cfg(target_os = "linux")]
        let root = {
            let mut root = root;
            if !writable {
                root.source_mounts = super::linux::Mounts::read()?.source_mounts(&root)?;
            }
            root
        };
        root.check_location()?;
        Ok(root)
    }

    pub(crate) fn check_location(&self) -> Result<()> {
        #[cfg(target_os = "linux")]
        let identity_error =
            |_| InventoryError::new("cannot verify root directory inode and mount ID");
        #[cfg(not(target_os = "linux"))]
        let identity_error = |_| InventoryError::new("cannot verify root directory identity");
        // An inode check alone accepts a link to the original directory after it moves.
        #[cfg(target_os = "linux")]
        let actual = {
            use std::os::fd::AsRawFd;
            fs::read_link(format!("/proc/self/fd/{}", self.dir.as_raw_fd()))
        };
        #[cfg(windows)]
        let actual = self.dir.try_clone().and_then(|d| {
            super::windows::final_path(
                &d.into_std_file(),
                windows_sys::Win32::Storage::FileSystem::VOLUME_NAME_DOS,
            )
        });
        #[cfg(any(target_os = "linux", windows))]
        let unchanged = actual.ok().as_ref() == Some(&self.existing);
        #[cfg(all(unix, not(target_os = "linux")))]
        let unchanged = fs::canonicalize(&self.existing).ok().as_ref() == Some(&self.existing)
            && same_directory(&self.dir, &self.existing).map_err(identity_error)?;
        // The selected prefix can be a junction/link that no longer names this handle,
        // even when the handle itself has not moved.
        let prefix = self
            .spelling
            .ancestors()
            .nth(self.missing.iter().count())
            .ok_or(InventoryError::new("invalid root ancestor"))?;
        if !unchanged
            || fs::canonicalize(prefix).ok().as_ref() != Some(&self.existing)
            || !same_directory(&self.dir, prefix).map_err(identity_error)?
        {
            return Err(InventoryError::new(
                "root directory changed during validation",
            ));
        }
        Ok(())
    }

    pub(crate) fn source_file(&self, path: &str) -> Result<fs::File> {
        let resolved = resolve_file(&self.existing, path)?;
        #[cfg(target_os = "linux")]
        return super::linux::source_file(self, &resolved, path);
        #[cfg(not(target_os = "linux"))]
        {
            if !resolved.is_file() {
                return Err(InventoryError::at(
                    "source entry is not a regular file",
                    path,
                ));
            }
            #[cfg(windows)]
            return super::windows::source_file(self, &resolved, path);
            #[cfg(not(windows))]
            fs::File::open(resolved)
                .map_err(|_| InventoryError::at("cannot open source file", path))
        }
    }
}

pub(crate) fn source_roots(sources: &[PathBuf]) -> Result<Vec<Root>> {
    sources.iter().map(|p| Root::open(p, false)).collect()
}

pub(crate) fn checked_sources(sources: &[PathBuf], writable: &[Root]) -> Result<Vec<Root>> {
    let sources = source_roots(sources)?;
    check_disjoint(&sources, writable)?;
    Ok(sources)
}

pub(crate) fn check_disjoint(sources: &[Root], writable: &[Root]) -> Result<()> {
    if sources.is_empty() {
        return Err(InventoryError::new("no source package selected"));
    }
    check_root_pairs(sources, writable)
}

pub(crate) fn check_root_pairs(sources: &[Root], writable: &[Root]) -> Result<()> {
    compare_roots(sources, writable, true)
}

/// The sources have already been checked against one another. Recheck their
/// locations against these writes without comparing every two add-ons again.
pub(crate) fn check_writes(sources: &[Root], writable: &[Root]) -> Result<()> {
    compare_roots(sources, writable, false)
}

#[cfg(target_os = "linux")]
pub(crate) fn check_retention_writes(
    sources: &[Root],
    writable: &[Root],
    retention: &[Root],
) -> Result<()> {
    let mut writes: Vec<_> = writable.iter().collect();
    if retention.len() <= 1 {
        writes.extend(retention);
        return compare_roots(sources, &writes, false);
    }
    let mounts = super::linux::Mounts::read()?;
    let mut previous = Vec::new();
    for view in retention {
        writes.push(view);
        compare_roots(sources, &writes, false)?;
        writes.pop();
        // A missing retention directory is identified by its held parent and
        // exact suffix. Equal directory inodes alone do not identify nested mounts.
        let stat = rustix::fs::fstat(&view.dir)
            .map_err(|_| InventoryError::new("cannot identify retention directory"))?;
        let alias = (mounts.backing_paths(view)?.len() == 1).then_some((
            stat.st_dev,
            stat.st_ino,
            &view.missing,
        ));
        for &(other, key) in &previous {
            if alias.is_none() || alias != key {
                compare_roots(&[], &[other, view], false)?;
            }
        }
        previous.push((view, alias));
    }
    Ok(())
}

fn compare_roots(
    sources: &[Root],
    writable: &[impl Borrow<Root>],
    compare_sources: bool,
) -> Result<()> {
    let mut seen: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "linux")]
    let mounts = (sources.len() > 1 || !writable.is_empty())
        .then(super::linux::Mounts::read)
        .transpose()?;
    #[cfg(target_os = "linux")]
    let mut backing: Vec<(&str, PathBuf)> = Vec::new();
    #[cfg(windows)]
    let mut local_roots = Vec::new();
    for (root, remember) in writable
        .iter()
        .map(|r| (r.borrow(), true))
        .chain(sources.iter().map(|r| (r, compare_sources)))
    {
        root.check_location()?;
        #[cfg(target_os = "linux")]
        if let Some(mounts) = &mounts {
            let current = mounts.backing_paths(root)?;
            for (device, path) in &current {
                if backing.iter().any(|(dev, other)| {
                    device == dev && (other.starts_with(path) || path.starts_with(other))
                }) {
                    return Err(InventoryError::new("source or writable roots overlap"));
                }
            }
            if remember {
                backing.extend(current);
            }
        }
        #[cfg(windows)]
        if sources.len() > 1 || !writable.is_empty() {
            let local = super::windows::LocalRoot::new(root)?;
            for other in &local_roots {
                if local.overlaps(other)? {
                    return Err(InventoryError::new("source or writable roots overlap"));
                }
            }
            if remember {
                local_roots.push(local);
            }
        }
        let names = [
            folded_root(&root.spelling)?,
            folded_root(&root.existing.join(&root.missing))?,
        ];
        for name in &names {
            if seen
                .iter()
                .any(|other| name.starts_with(other) || other.starts_with(name))
            {
                return Err(InventoryError::new("source or writable roots overlap"));
            }
        }
        if remember {
            seen.extend(names);
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(mounts) = &mounts {
        for source in sources {
            mounts.check_source_mounts(source)?;
        }
    }
    Ok(())
}

pub(super) fn resolve_file(canonical_root: &Path, path: &str) -> Result<PathBuf> {
    validate_virtual_path(path)?;
    let candidate = canonical_root.join(path);
    let resolved = match fs::canonicalize(&candidate) {
        Ok(resolved) => resolved,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // Only a missing suffix below an in-package directory is optional.
            let (ancestor, suffix) =
                resolved_root(&candidate, true).map_err(|e| InventoryError::at(e.reason, path))?;
            if !ancestor.starts_with(canonical_root) {
                return Err(InventoryError::at(
                    "source file resolves outside package",
                    path,
                ));
            }
            if suffix.as_os_str().is_empty() {
                return Err(super::changed(path));
            }
            return Err(InventoryError::at(super::SOURCE_NOT_FOUND, path));
        }
        Err(_) => return Err(InventoryError::at("cannot resolve source file", path)),
    };
    // A case-insensitive comparison here would authorize a distinct sibling on Linux.
    if !resolved.starts_with(canonical_root) {
        return Err(InventoryError::at(
            "source file resolves outside package",
            path,
        ));
    }
    Ok(resolved)
}

/// Open a relative source entry read-only. A saved V1 path alone is not an
/// authorization to open it; build callers must also revalidate the snapshot.
pub fn open_source_file(root: &Path, path: &str) -> Result<fs::File> {
    Root::open(root, false)?.source_file(path)
}
