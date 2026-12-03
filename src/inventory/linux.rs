use super::{
    InventoryError, Result,
    paths::{Root, folded_root},
};
use rustix::fs::{AtFlags, CWD, StatxFlags, statx};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
};

fn unknown() -> InventoryError {
    InventoryError::new("cannot establish that roots are disjoint in this mount namespace")
}

struct Mount {
    parent: u64,
    device: String,
    root: PathBuf,
    point: PathBuf,
}

// mountinfo escapes whitespace and backslashes even when a path isn't UTF-8.
fn mount_path(field: &[u8]) -> Result<PathBuf> {
    let mut bytes = Vec::with_capacity(field.len());
    let mut iter = field.iter().copied();
    while let Some(b) = iter.next() {
        bytes.push(if b == b'\\' {
            match [iter.next(), iter.next(), iter.next()] {
                [Some(b'0'), Some(b'4'), Some(b'0')] => b' ',
                [Some(b'0'), Some(b'1'), Some(b'1')] => b'\t',
                [Some(b'0'), Some(b'1'), Some(b'2')] => b'\n',
                [Some(b'1'), Some(b'3'), Some(b'4')] => b'\\',
                _ => return Err(unknown()),
            }
        } else {
            b
        });
    }
    Ok(OsString::from_vec(bytes).into())
}

pub(super) struct Mounts(BTreeMap<u64, Mount>);

impl Mounts {
    pub(super) fn read() -> Result<Self> {
        let data = fs::read("/proc/self/mountinfo").map_err(|_| unknown())?;
        let mut mounts = BTreeMap::new();
        for line in data.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            let mut fields = line.split(|&b| b == b' ');
            let mut next_id = || {
                fields
                    .next()
                    .and_then(|b| std::str::from_utf8(b).ok())
                    .and_then(|s| s.parse::<u64>().ok())
                    .ok_or_else(unknown)
            };
            let id = next_id()?;
            let parent = next_id()?;
            let device = fields
                .next()
                .and_then(|b| std::str::from_utf8(b).ok())
                .ok_or_else(unknown)?;
            mounts.insert(
                id,
                Mount {
                    parent,
                    device: device.into(),
                    root: mount_path(fields.next().ok_or_else(unknown)?)?,
                    point: mount_path(fields.next().ok_or_else(unknown)?)?,
                },
            );
        }
        Ok(Self(mounts))
    }

    fn visible_id(&self, path: &Path) -> Result<u64> {
        let stat = statx(CWD, path, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID)
            .map_err(|_| unknown())?;
        if stat.stx_mask & StatxFlags::MNT_ID.bits() == 0 || !self.0.contains_key(&stat.stx_mnt_id)
        {
            return Err(unknown());
        }
        Ok(stat.stx_mnt_id)
    }

    /// Project paths below bind mounts into the underlying filesystem's namespace.
    /// Include nested mounts: a source can contain an alias of a writable root too.
    pub(super) fn backing_paths(&self, held: &Root) -> Result<Vec<(&str, PathBuf)>> {
        let existing = &held.existing;
        let missing = &held.missing;
        let stat =
            statx(&held.dir, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID).map_err(|_| unknown())?;
        let root_id = stat.stx_mnt_id;
        let mount = self
            .0
            .get(&root_id)
            .filter(|_| stat.stx_mask & StatxFlags::MNT_ID.bits() != 0)
            .ok_or_else(unknown)?;
        let relative = existing.strip_prefix(&mount.point).map_err(|_| unknown())?;
        let root = existing.join(missing);
        let mut paths = vec![(
            mount.device.as_str(),
            folded_root(&mount.root.join(relative).join(missing))?,
        )];
        let mut nested: Vec<_> = self
            .0
            .values()
            .filter(|m| m.point != root && m.point.starts_with(&root))
            .collect();
        nested.sort_unstable_by(|a, b| a.point.cmp(&b.point));
        let mut visible = BTreeMap::from([(root.as_path(), root_id)]);
        for candidate in nested {
            // Ancestors sort first. Only the bottom of a reachable stack attaches
            // to the visible parent; statx identifies the top without probing beneath it.
            let parent_id = candidate
                .point
                .ancestors()
                .skip(1)
                .find_map(|p| visible.get(p))
                .ok_or_else(unknown)?;
            if candidate.parent == *parent_id {
                let id = self.visible_id(&candidate.point)?;
                let top = &self.0[&id];
                if top.point != candidate.point {
                    return Err(unknown());
                }
                visible.insert(&top.point, id);
                paths.push((top.device.as_str(), folded_root(&top.root)?));
            }
        }
        Ok(paths)
    }
}

/// Canonicalization supports absolute as well as relative in-package links.
/// Only this lookup below the held root authorizes the actual read.
pub(super) fn source_file(root: &Root, resolved: &Path, path: &str) -> Result<fs::File> {
    use rustix::fs::{Mode, OFlags, ResolveFlags, openat2};
    use std::os::fd::AsRawFd;
    let relative = resolved
        .strip_prefix(&root.existing)
        .map_err(|_| InventoryError::at("source file resolves outside package", path))?;
    let fd = openat2(
        &root.dir,
        relative,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .map_err(|_| InventoryError::at("cannot open source file beneath package root", path))?;
    let file = fs::File::from(fd);
    if !file
        .metadata()
        .map_err(|_| InventoryError::at("cannot inspect open source file", path))?
        .is_file()
    {
        return Err(InventoryError::at(
            "source entry is not a regular file",
            path,
        ));
    }
    // Reopen the checked object for data, without another lookup in the package.
    fs::File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))
        .map_err(|_| InventoryError::at("cannot open regular source file for reading", path))
}
