use super::{
    InventoryError, Result,
    paths::{Root, folded_root},
};
use rustix::fs::{AtFlags, CWD, Mode, OFlags, ResolveFlags, StatxFlags, openat2, statx};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    io::{BufRead, BufReader},
    os::fd::AsFd,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
};

fn unknown() -> InventoryError {
    InventoryError::new("cannot establish that roots are disjoint in this mount namespace")
}

#[derive(PartialEq, Eq)]
struct Mount {
    // Exact, space-terminated mountinfo fields: ID, parent, device, root and mount point.
    identity: Vec<u8>,
    parent: u64,
    device: String,
    root: PathBuf,
    point: PathBuf,
    volume_root: bool,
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

pub(crate) struct Mounts(BTreeMap<u64, Mount>);

enum BindCheck {
    WritableParent,
    BackupDirectory,
}

#[derive(Default)]
pub(super) struct SourceMounts {
    layout: BTreeMap<u64, Mount>,
    // Pin each approved mount so its mount ID cannot be recycled during a scan.
    allowed: BTreeMap<PathBuf, (u64, fs::File)>,
}

fn mount_id(fd: impl AsFd) -> Result<u64> {
    let stat = statx(fd, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID).map_err(|_| unknown())?;
    if stat.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
        return Err(unknown());
    }
    Ok(stat.stx_mnt_id)
}

pub(crate) fn directory_view(path: &Path) -> Result<(u64, u64, u64)> {
    let fields = StatxFlags::INO | StatxFlags::MNT_ID;
    let stat = statx(CWD, path, AtFlags::SYMLINK_NOFOLLOW, fields).map_err(|_| unknown())?;
    if stat.stx_mask & fields.bits() != fields.bits() {
        return Err(unknown());
    }
    let device = rustix::fs::makedev(stat.stx_dev_major, stat.stx_dev_minor);
    Ok((device, stat.stx_ino, stat.stx_mnt_id))
}

const BENEATH: ResolveFlags = ResolveFlags::BENEATH.union(ResolveFlags::NO_SYMLINKS);
fn open_path(
    parent: impl AsFd,
    path: &Path,
    resolve: ResolveFlags,
) -> rustix::io::Result<fs::File> {
    openat2(
        parent,
        path,
        OFlags::PATH | OFlags::CLOEXEC,
        Mode::empty(),
        resolve,
    )
    .map(Into::into)
}

impl Mounts {
    pub(crate) fn read() -> Result<Self> {
        let data = fs::read("/proc/self/mountinfo").map_err(|_| unknown())?;
        let mut mounts = BTreeMap::new();
        for line in data.split(|&b| b == b'\n').filter(|l| !l.is_empty()) {
            let mut fields = line.splitn(6, |&b| b == b' ');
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
            let root = mount_path(fields.next().ok_or_else(unknown)?)?;
            let point = mount_path(fields.next().ok_or_else(unknown)?)?;
            let remainder = fields.next().ok_or_else(unknown)?;
            let identity = line[..line.len() - remainder.len()].to_vec();
            let mut fields = remainder.split(|&b| b == b' ');
            fields.find(|f| *f == b"-").ok_or_else(unknown)?;
            let btrfs = fields.next() == Some(b"btrfs");
            let options = fields.nth(1).ok_or_else(unknown)?;
            // A mounted Btrfs subvolume has its own filesystem root.
            let volume_root = root == Path::new("/")
                || (btrfs
                    && options
                        .split(|b| *b == b',')
                        .filter_map(|s| s.strip_prefix(b"subvol="))
                        .any(|s| mount_path(s).is_ok_and(|p| p == root)));
            mounts.insert(
                id,
                Mount {
                    identity,
                    parent,
                    device: device.into(),
                    root,
                    point,
                    volume_root,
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
        let root_id = mount_id(&held.dir)?;
        let mount = self.0.get(&root_id).ok_or_else(unknown)?;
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

    fn package_backing(&self, root: &Root) -> Result<(&str, PathBuf)> {
        let mount = self.0.get(&mount_id(&root.dir)?).ok_or_else(unknown)?;
        let relative = root
            .existing
            .strip_prefix(&mount.point)
            .map_err(|_| unknown())?;
        Ok((&mount.device, mount.root.join(relative)))
    }

    pub(super) fn source_mounts(mut self, root: &Root) -> Result<SourceMounts> {
        let package_id = mount_id(&root.dir)?;
        self.0
            .retain(|id, m| *id == package_id || m.point.starts_with(&root.existing));
        let (device, backing) = self.package_backing(root)?;
        let mut allowed = BTreeMap::new();
        for (&id, mount) in &self.0 {
            let Ok(relative) = mount.point.strip_prefix(&root.existing) else {
                continue;
            };
            if relative.as_os_str().is_empty()
                || mount.device != device
                || !mount.root.starts_with(&backing)
            {
                continue;
            }
            // Stacked or covered mounts need not be reachable by their listed name.
            if let Ok(handle) = open_path(&root.dir, relative, BENEATH)
                && mount_id(&handle)? == id
            {
                allowed.insert(relative.to_owned(), (id, handle));
            }
        }
        Ok(SourceMounts {
            layout: self.0,
            allowed,
        })
    }

    pub(super) fn check_source_mounts(&self, root: &Root) -> Result<()> {
        let package_id = mount_id(&root.dir)?;
        let live = self
            .0
            .iter()
            .filter(|(id, m)| **id == package_id || m.point.starts_with(&root.existing));
        if !live.eq(root.source_mounts.layout.iter()) {
            return Err(InventoryError::new("source mount changed during inventory"));
        }
        for (point, (id, _)) in &root.source_mounts.allowed {
            let current = open_path(&root.dir, point, BENEATH).map_err(|_| unknown())?;
            if mount_id(&current)? != *id {
                return Err(InventoryError::new("source mount changed during inventory"));
            }
        }
        Ok(())
    }

    // The parent of a bind-mounted directory can still rename it through
    // its original location. Check that parent's ancestry in a visible volume.
    pub(crate) fn writable_ancestors(&self, path: &Path) -> Result<BTreeSet<PathBuf>> {
        self.bind_ancestors(path, BindCheck::WritableParent)
    }

    pub(crate) fn backup_ancestors(&self, path: &Path) -> Result<BTreeSet<PathBuf>> {
        self.bind_ancestors(path, BindCheck::BackupDirectory)
    }

    fn bind_ancestors(&self, path: &Path, check: BindCheck) -> Result<BTreeSet<PathBuf>> {
        let mut paths = BTreeSet::new();
        let mut pending = vec![path.to_owned()];
        while let Some(path) = pending.pop() {
            if !paths.insert(path.clone()) {
                continue;
            }
            self.visible_id(&path)?;
            for (&id, mount) in &self.0 {
                if mount.volume_root
                    || (matches!(check, BindCheck::WritableParent) && mount.point == Path::new("/"))
                    || !path.starts_with(&mount.point)
                    || self.visible_id(&mount.point)? != id
                {
                    continue;
                }
                let parent = mount.root.parent().ok_or_else(unknown)?;
                let mut views = self.0.iter().filter_map(|(&id, view)| {
                    if view.device != mount.device
                        || !(view.volume_root || view.point == Path::new("/"))
                    {
                        return None;
                    }
                    let path = view.point.join(parent.strip_prefix(&view.root).ok()?);
                    let directory = open_path(CWD, &path, ResolveFlags::NO_SYMLINKS).ok()?;
                    if mount_id(directory).ok() != Some(id) {
                        return None;
                    }
                    match check {
                        BindCheck::WritableParent => Some(path),
                        BindCheck::BackupDirectory => {
                            // The bind may rename the private directory itself.
                            // Its original spelling must still name that directory.
                            use std::os::unix::fs::MetadataExt;
                            let original = path.join(mount.root.file_name()?);
                            let here = fs::symlink_metadata(&mount.point).ok()?;
                            let there = fs::symlink_metadata(&original).ok()?;
                            ((here.dev(), here.ino()) == (there.dev(), there.ino()))
                                .then_some(original)
                        }
                    }
                });
                pending.push(views.next().ok_or_else(|| {
                    InventoryError::new("cannot verify bind mount backing ancestry")
                })?);
                if matches!(check, BindCheck::BackupDirectory) {
                    // Any visible spelling can have a marked ancestor above its mount point.
                    pending.extend(views);
                }
            }
        }
        Ok(paths)
    }
}

impl SourceMounts {
    fn backing_unchanged(&self, package: u64, nested: u64) -> Result<bool> {
        let package = &self.layout.get(&package).ok_or_else(unknown)?.identity;
        let nested = &self.layout.get(&nested).ok_or_else(unknown)?.identity;
        let mut table =
            BufReader::new(fs::File::open("/proc/self/mountinfo").map_err(|_| unknown())?);
        let mut line = Vec::new();
        let (mut found_package, mut found_nested) = (false, false);
        while table.read_until(b'\n', &mut line).map_err(|_| unknown())? != 0 {
            found_package |= line.starts_with(package);
            found_nested |= line.starts_with(nested);
            if found_package && found_nested {
                return Ok(true);
            }
            line.clear();
        }
        Ok(false)
    }
}

/// Canonicalization supports absolute as well as relative in-package links.
/// Only this lookup below the held root authorizes the actual read.
pub(super) fn source_file(root: &Root, resolved: &Path, path: &str) -> Result<fs::File> {
    let relative = resolved
        .strip_prefix(&root.existing)
        .map_err(|_| InventoryError::at("source file resolves outside package", path))?;
    let confined = BENEATH | ResolveFlags::NO_XDEV;
    let open_error = |_| InventoryError::at("cannot open source file beneath package root", path);
    let file = if let Some((point, (id, held))) = relative
        .ancestors()
        .find_map(|p| root.source_mounts.allowed.get(p).map(|mount| (p, mount)))
    {
        let current = open_path(&root.dir, point, BENEATH).map_err(open_error)?;
        if mount_id(&current)? != *id
            || !root
                .source_mounts
                .backing_unchanged(mount_id(&root.dir)?, *id)?
        {
            return Err(InventoryError::at(
                "source mount changed during inventory",
                path,
            ));
        }
        if point == relative {
            held.try_clone()
                .map_err(|_| InventoryError::at("cannot clone source handle", path))?
        } else {
            open_path(
                held,
                relative.strip_prefix(point).map_err(|_| unknown())?,
                confined,
            )
            .map_err(open_error)?
        }
    } else {
        open_path(&root.dir, relative, confined).map_err(open_error)?
    };
    read_regular(file, path)
}

pub(crate) fn read_regular(file: fs::File, path: &str) -> Result<fs::File> {
    use std::os::fd::AsRawFd;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        synthetic_package::Fixture,
        workflow::{Selection, collection},
    };
    use rustix::mount::mount_bind;

    mod mount_namespace {
        include!("../../tests/support/mount_namespace.rs");
    }
    use mount_namespace::{CHILD, run_in_bind_namespace, volume_fixture};

    #[test]
    fn collection_visits_distinct_category_mount_views() {
        use std::os::unix::fs::symlink;

        if let Some(root) = std::env::var_os(CHILD) {
            let root = PathBuf::from(root);
            let library = Selection {
                source: root.join("library"),
                output: root.join("output"),
                cap: 2048,
            };
            for name in ["first", "second"] {
                let view = root.join(name);
                fs::create_dir(&view).unwrap();
                mount_bind(root.join("category"), &view).unwrap();
                symlink(&view, library.source.join(name)).unwrap();
            }
            let hidden = root.join("hidden");
            mount_bind(&hidden, root.join("second/optional")).unwrap();
            symlink(".", root.join("category/loop")).unwrap();

            let found = collection::discover(&library.source, || false).unwrap();
            let jobs: Vec<_> = found
                .selections(&library)
                .into_iter()
                .map(|job| job.source)
                .collect();
            assert_eq!(
                jobs,
                [
                    library.source.join("first/shared"),
                    library.source.join("second/optional"),
                ],
                "{:?}",
                found.skipped
            );
            for name in ["first", "second"] {
                let cycle = library.source.join(name).join("loop");
                assert!(found.skipped.iter().any(|message| {
                    message.starts_with(&cycle.display().to_string())
                        && message.contains("already visited")
                }));
            }
            found.guard(&library).unwrap();
            let unsafe_output = Selection {
                output: hidden.join("output"),
                ..library
            };
            assert!(
                matches!(found.guard(&unsafe_output), Err(e) if e.to_string().contains("overlap"))
            );
            assert!(!unsafe_output.output.exists());
            return;
        }

        let fixture = Fixture::new();
        fixture.package("category/shared", &[]);
        fixture.package("hidden", &[]);
        fs::create_dir(fixture.0.join("category/optional")).unwrap();
        fs::create_dir(fixture.0.join("library")).unwrap();
        run_in_bind_namespace(&fixture, "collection_visits_distinct_category_mount_views");
    }

    #[test]
    fn collection_skips_bind_duplicates_and_protects_both_views() {
        if let Some(root) = std::env::var_os(CHILD) {
            let root = PathBuf::from(root);
            let library = Selection {
                source: root.join("library"),
                output: root.join("output"),
                cap: 2048,
            };
            let aircraft = library.source.join("aircraft");
            let alias_view = library.source.join("0-first-view");
            mount_bind(&aircraft, &alias_view).unwrap();
            let found = collection::discover(&library.source, || false).unwrap();
            let guard = found.guard(&library).unwrap();
            let mut preview = guard.preview_paths(false);
            let selected: Vec<_> = found
                .selections(&library)
                .into_iter()
                .map(|s| {
                    preview(&s).unwrap();
                    s.source
                })
                .collect();
            assert_eq!(selected, [aircraft.clone(), library.source.join("other")]);
            assert!(
                found
                    .skipped
                    .iter()
                    .any(|s| s.contains("0-first-view") && s.contains("duplicate"))
            );

            // A linked bind view outside the library can expose a different subtree.
            let external = root.join("external-view");
            let nested = root.join("external-data");
            fs::create_dir(aircraft.join("textures")).unwrap();
            fs::create_dir(&external).unwrap();
            mount_bind(&aircraft, &external).unwrap();
            mount_bind(&nested, external.join("textures")).unwrap();
            std::os::unix::fs::symlink(&external, library.source.join("third-view")).unwrap();
            let found = collection::discover(&library.source, || false).unwrap();
            found.guard(&library).unwrap();
            let unsafe_output = Selection {
                output: nested.join("output"),
                ..library.clone()
            };
            assert!(
                matches!(found.guard(&unsafe_output), Err(e) if e.to_string().contains("overlap"))
            );

            std::os::unix::fs::symlink(&nested, library.source.join("linked-other")).unwrap();
            let overlapping = collection::discover(&library.source, || false).unwrap();
            assert!(
                matches!(overlapping.guard(&library), Err(e) if e.to_string().contains("overlap"))
            );
            return;
        }

        let fixture = Fixture::new();
        fixture.package("library/aircraft", &[]);
        fixture.package("library/other", &[]);
        fixture.package("external-data", &[]);
        fs::create_dir(fixture.0.join("library/0-first-view")).unwrap();
        run_in_bind_namespace(
            &fixture,
            "collection_skips_bind_duplicates_and_protects_both_views",
        );
    }

    #[test]
    fn collection_excludes_packages_visible_in_a_retained_bind_view() {
        if let Some(root) = std::env::var_os(CHILD) {
            let root = PathBuf::from(root);
            let library = Selection {
                source: root.join("library"),
                output: root.join("output"),
                cap: 2048,
            };
            let package = library.source.join("aircraft");
            let originals = root.join("originals");
            mount_bind(&package, &originals).unwrap();
            std::os::unix::fs::symlink(&originals, library.source.join("saved")).unwrap();
            let backup = root.join("backup");
            mount_bind(library.source.join("scenery"), backup.join("copy")).unwrap();
            std::os::unix::fs::symlink(&backup, library.source.join("complete")).unwrap();

            let found = collection::discover(&library.source, || false).unwrap();
            let groups = found.selections(&library);
            assert_eq!(groups.len(), 1, "{:?}", found.skipped);
            assert_eq!(groups[0].source, library.source.join("other"));
            for package in ["aircraft", "scenery"] {
                assert!(found.skipped.iter().any(|message| {
                    message.starts_with(&library.source.join(package).display().to_string())
                        && message.contains("retained backup")
                }));
            }
            let guard = found.guard(&library).unwrap();
            guard.preview_paths(true)(&groups[0]).unwrap();

            // The skipped bind view is still pinned while a sibling is processed.
            mount_bind(&package, &originals).unwrap();
            let writes = [Root::open(&root.join("elsewhere"), true).unwrap()];
            assert!(guard.check_external_writes(&writes).is_err());
            mount_bind(&groups[0].source, backup.join("copy")).unwrap();
            assert!(
                matches!(found.guard(&library), Err(e) if e.to_string().contains("retained backup"))
            );
            return;
        }

        let fixture = Fixture::new();
        fixture.package("library/aircraft", &[]);
        fixture.package("library/aircraft/child", &[]);
        fixture.package("library/scenery", &[]);
        fixture.package("library/other", &[]);
        fs::create_dir(fixture.0.join("originals")).unwrap();
        fs::create_dir_all(fixture.0.join("backup/copy")).unwrap();
        fs::write(fixture.0.join("backup/BACKUP-COMPLETE"), b"keep").unwrap();
        run_in_bind_namespace(
            &fixture,
            "collection_excludes_packages_visible_in_a_retained_bind_view",
        );
    }

    #[test]
    fn backup_ancestry_through_a_bind_mount() {
        if let Some(root) = std::env::var_os(CHILD) {
            let root = PathBuf::from(root);
            let backup = root.join("backup");
            let package = backup.join("originals/aircraft");
            let alias = root.join("alias");
            mount_bind(root.join("ordinary"), &alias).unwrap();
            assert!(collection::discover(&alias, || false).is_ok());
            assert!(
                collection::reject_backup_writes(&[Root::open(&alias.join("new"), true).unwrap()])
                    .is_ok()
            );
            mount_bind(&package, &alias).unwrap();
            let destination = [Root::open(&alias.join("new"), true).unwrap()];
            let discover = || collection::discover(&alias, || false);
            assert!(
                discover()
                    .unwrap_err()
                    .to_string()
                    .contains("possible retained backup")
            );
            assert!(collection::reject_backup_writes(&destination).is_err());

            fs::write(backup.join("BACKUP-COMPLETE"), b"").unwrap();
            assert!(
                discover()
                    .unwrap_err()
                    .to_string()
                    .contains("inside backup")
            );
            let error = collection::reject_backup_writes(&destination).unwrap_err();
            assert!(error.to_string().contains("inside retained backup"));

            // Cover the original spelling, leaving the bind readable.
            mount_bind(root.join("empty"), &backup).unwrap();
            assert!(discover().is_err());
            assert!(collection::reject_backup_writes(&destination).is_err());
            mount_bind(root.join(".msfs-downscale-retained"), &alias).unwrap();
            let error = discover().unwrap_err().to_string();
            assert!(error.contains(".msfs-downscale-retained"), "{error}");
            return;
        }

        let fixture = Fixture::new();
        fixture.package("ordinary", &[]);
        fixture.package("backup/originals/aircraft", &[]);
        fs::create_dir(fixture.0.join("alias")).unwrap();
        fs::create_dir(fixture.0.join("empty")).unwrap();
        fs::create_dir(fixture.0.join(".msfs-downscale-retained")).unwrap();
        run_in_bind_namespace(&fixture, "backup_ancestry_through_a_bind_mount");
    }

    #[test]
    fn replacement_rechecks_an_existing_retention_mount_before_backup() {
        use crate::{build::replacement, synthetic_ktx2::texture};
        use rustix::mount::{UnmountFlags, unmount};
        use std::{io::ErrorKind, os::unix::fs::PermissionsExt};

        let Some(fixture) =
            volume_fixture("replacement_rechecks_an_existing_retention_mount_before_backup")
        else {
            return;
        };
        let original = texture(133, 1024, 4, 2, &[]);
        let package = fixture.package("installed/aircraft", &[("panel.ktx2", &original)]);
        let link = fixture.0.join("library/aircraft");
        fs::create_dir(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&package, &link).unwrap();
        let job = Selection {
            source: link,
            output: fixture.0.join("backup"),
            cap: 512,
        };
        let keep = package.with_file_name(".msfs-downscale-retained");
        let review = || replacement::preview(&job, || false);
        let id = review().unwrap().id;
        assert!(!keep.exists());
        fs::create_dir(&keep).unwrap();
        fs::set_permissions(&keep, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(review().unwrap().id, id);

        let sibling_keep = fixture.0.join("sibling/.msfs-downscale-retained");
        fs::create_dir_all(&sibling_keep).unwrap();
        fs::set_permissions(&sibling_keep, fs::Permissions::from_mode(0o700)).unwrap();
        mount_bind(&sibling_keep, &keep).unwrap();
        let preview = review();
        let apply = replacement::apply(&job, &id, || false, |_| {});
        unmount(&keep, UnmountFlags::empty()).unwrap();
        let error = preview.err().unwrap();
        assert_eq!(error.kind(), ErrorKind::CrossesDevices, "{error}");
        assert!(
            error.to_string().contains(keep.to_str().unwrap()),
            "{error}"
        );
        assert_eq!(apply.unwrap_err().kind(), ErrorKind::CrossesDevices);
        assert!(!job.output.exists());

        for phase in ["Staging and validating", "Preflight passed"] {
            let apply = replacement::apply(
                &job,
                &id,
                || false,
                |progress| {
                    if progress.starts_with(phase) {
                        mount_bind(&sibling_keep, &keep).unwrap();
                    }
                },
            );
            unmount(&keep, UnmountFlags::empty()).unwrap();
            let error = apply.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::CrossesDevices, "{error}");
            assert_eq!(job.output.exists(), phase == "Preflight passed");
        }
        let state = crate::build::log_directory()
            .unwrap()
            .with_file_name("replacements");
        assert!(!state.join(format!("{id}.json")).exists());
        assert!(fs::read_dir(&sibling_keep).unwrap().next().is_none());
        assert_eq!(fs::read(package.join("panel.ktx2")).unwrap(), original);
    }

    #[test]
    fn replacement_prefers_a_writable_view_and_rechecks_after_remount() {
        use crate::{build::replacement, synthetic_ktx2::texture};
        use rustix::mount::{MountFlags, mount_remount};
        use std::{io::ErrorKind, os::unix::fs::symlink};

        let Some(fixture) =
            volume_fixture("replacement_prefers_a_writable_view_and_rechecks_after_remount")
        else {
            return;
        };
        let backing = fixture.package(
            "installed/aircraft",
            &[("panel.ktx2", &texture(133, 1024, 4, 2, &[]))],
        );
        let library = Selection {
            source: fixture.0.join("library"),
            output: fixture.0.join("backups"),
            cap: 512,
        };
        fs::create_dir("/view").unwrap();
        mount_bind(backing.parent().unwrap(), "/view").unwrap();
        let first = library.source.join("a/aircraft");
        fs::create_dir_all(first.parent().unwrap()).unwrap();
        symlink("/view/aircraft", &first).unwrap();
        let discover = || collection::discover(&library.source, || false).unwrap();
        let groups = discover().selections(&library);
        let [job] = groups.as_slice() else {
            panic!("expected one package")
        };
        let reviewed = replacement::preview(job, || false).unwrap().id;

        mount_remount("/view", MountFlags::BIND | MountFlags::RDONLY, "").unwrap();
        let found = discover();
        assert_eq!(found.selections(&library)[0].source, first);
        let error = replacement::preview(job, || false).err().unwrap();
        assert_eq!(error.kind(), ErrorKind::ReadOnlyFilesystem);
        let guard = found.guard(&library).unwrap();
        let reports = replacement::apply_collection(
            &guard,
            &[(job.clone(), reviewed.clone())],
            || false,
            |_, _| {},
        )
        .unwrap();
        assert!(reports[0].contains("read-only"), "{reports:?}");
        assert!(!job.output.exists());
        let state = crate::build::log_directory()
            .unwrap()
            .with_file_name("replacements");
        assert!(!state.join(format!("{reviewed}.json")).exists());
        guard.preview_paths(false)(job).unwrap();
        let overlay = job.preview(&fixture.0.join("work"), || false).unwrap();
        assert!(overlay.build_blocker().is_none());
        guard.build(job, &overlay.id, |_| false).unwrap();

        let writable = library.source.join("z/aircraft");
        fs::create_dir_all(writable.parent().unwrap()).unwrap();
        symlink(&backing, &writable).unwrap();
        let found = discover();
        let groups = found.selections(&library);
        let [preferred] = groups.as_slice() else {
            panic!("expected one package")
        };
        assert_eq!(preferred.source, writable);
        let preview = replacement::preview(preferred, || false).unwrap();
        let guard = found.guard(&library).unwrap();
        let reports = replacement::apply_collection(
            &guard,
            &[(preferred.clone(), preview.id)],
            || false,
            |_, _| {},
        )
        .unwrap();
        assert!(reports[0].starts_with("Completed"), "{reports:?}");
        assert!(preferred.output.join("BACKUP-COMPLETE").is_file());
    }

    #[test]
    fn replacement_prefers_a_family_view_covering_the_affected_members() {
        use crate::{build::replacement, synthetic_ktx2::texture};
        use rustix::mount::{MountFlags, mount_remount};
        use std::os::unix::fs::symlink;

        let Some(fixture) =
            volume_fixture("replacement_prefers_a_family_view_covering_the_affected_members")
        else {
            return;
        };
        let base = "fnx-aircraft-320";
        let common = "fnx-aircraft-a32x-common";
        for (id, title, size) in [(base, "A320", 1024), (common, "A32X Common", 512)] {
            let package = fixture.package(
                &format!("installed/{id}"),
                &[("panel.ktx2", &texture(133, size, 4, 2, &[]))],
            );
            let manifest = serde_json::json!({"title":title,"creator":"Fenix Simulations","content_type":"AIRCRAFT","package_version":"1"});
            fs::write(package.join("manifest.json"), manifest.to_string()).unwrap();
        }
        let installed = fixture.0.join("installed");
        let ro = Path::new("/view");
        fs::create_dir(ro).unwrap();
        mount_bind(&installed, ro).unwrap();
        mount_remount(ro, MountFlags::BIND | MountFlags::RDONLY, "").unwrap();
        let library = Selection {
            source: fixture.0.join("library"),
            output: fixture.0.join("backups"),
            cap: 512,
        };
        let a = library.source.join("a");
        let z = library.source.join("z");
        for category in [&a, &z] {
            fs::create_dir_all(category).unwrap();
            symlink(ro.join(common), category.join(common)).unwrap();
        }
        symlink(ro.join(base), a.join(base)).unwrap();
        symlink(installed.join(base), z.join(base)).unwrap();

        // The common member is read-only everywhere, but does not need replacing.
        let discover = || collection::discover_for_preview(&library.source, || false).unwrap();
        assert_eq!(discover().selections(&library)[0].source, z.join(base));
        fs::remove_file(a.join(common)).unwrap();
        symlink(installed.join(common), a.join(common)).unwrap();
        // Each view now has one writable member. Only z can change the A320.
        let found = discover();
        assert_eq!(found, discover());
        let groups = found.selection_views(&library);
        let [views] = groups.as_slice() else {
            panic!("expected one family")
        };
        assert_eq!(views[0].source, a.join(base));
        let guard = found.guard(&library).unwrap();
        let mut check = guard.preview_paths(true);
        let (job, preview) = views
            .iter()
            .find_map(|job| {
                check(job).ok()?;
                let preview = replacement::preview(job, || false).ok()?;
                preview.blockers.is_empty().then_some((job, preview))
            })
            .unwrap();
        assert_eq!(job.source, z.join(base));
        assert_eq!(preview.packages, [base]);
        let panel = installed.join(base).join("panel.ktx2");
        let original = fs::read(&panel).unwrap();
        let reports = replacement::apply_collection(
            &guard,
            &[(job.clone(), preview.id)],
            || false,
            |_, _| {},
        )
        .unwrap();
        assert!(reports[0].starts_with("Completed"), "{reports:?}");
        assert_ne!(fs::read(&panel).unwrap(), original);
        assert_eq!(
            replacement::restore(&job.source, || false).unwrap(),
            job.output
        );
        assert_eq!(fs::read(panel).unwrap(), original);
    }
}
