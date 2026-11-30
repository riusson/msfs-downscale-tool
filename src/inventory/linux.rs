use super::{InventoryError, Result, paths::folded_root};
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
            let id = fields
                .next()
                .and_then(|b| std::str::from_utf8(b).ok())
                .and_then(|s| s.parse().ok())
                .ok_or_else(unknown)?;
            let device = fields
                .nth(1)
                .and_then(|b| std::str::from_utf8(b).ok())
                .ok_or_else(unknown)?;
            mounts.insert(
                id,
                Mount {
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
    pub(super) fn backing_paths(
        &self,
        existing: &Path,
        missing: &Path,
    ) -> Result<Vec<(&str, PathBuf)>> {
        let mount = &self.0[&self.visible_id(existing)?];
        let relative = existing.strip_prefix(&mount.point).map_err(|_| unknown())?;
        let root = existing.join(missing);
        let mut paths = vec![(
            mount.device.as_str(),
            folded_root(&mount.root.join(relative).join(missing))?,
        )];
        for (&id, nested) in &self.0 {
            if nested.point != root
                && nested.point.starts_with(&root)
                && self.visible_id(&nested.point)? == id
            {
                paths.push((nested.device.as_str(), folded_root(&nested.root)?));
            }
        }
        Ok(paths)
    }
}
