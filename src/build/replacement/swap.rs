//! One durable intent per active transaction. The OS keeps the file actually
//! displaced by a swap, which may no longer be the file checked just before it.
use super::*;
use files::file_identity;

#[cfg(all(test, windows))]
#[path = "windows_swap_test.rs"]
mod windows_swap_test;

const NEW: &str = "replacement";
#[cfg(windows)]
const OLD: &str = "displaced";

#[derive(Serialize, Deserialize)]
struct Pending {
    package: String,
    staged_path: String,
    installed_path: String,
    restoring: bool,
    scratch: String,
    scratch_id: String,
    before_id: String,
    new_id: String,
    #[serde(default)]
    preparing: bool,
    #[serde(default)]
    external: bool,
}

#[cfg(target_os = "linux")]
const RETENTION: &str = ".msfs-downscale-retained";

#[cfg(target_os = "linux")]
pub(super) fn retention_path(root: &Path) -> PathBuf {
    root.with_file_name(RETENTION)
}

#[cfg(target_os = "linux")]
pub(super) fn retention_parent(root: &Root) -> io::Result<Dir> {
    root.check_location().map_err(local)?;
    writable_retention_parent(&root.dir, &root.existing)
}

#[cfg(target_os = "linux")]
pub(super) fn writable_retention_parent(dir: &Dir, package: &Path) -> io::Result<Dir> {
    use rustix::fs::{
        Access, AtFlags, Mode, OFlags, StatVfsMountFlags, accessat, fstatvfs, openat,
    };
    let path = retention_path(package);
    // Apply syncs the parent even when the retention directory already exists.
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let fd = context(
        openat(dir, "..", flags, Mode::empty()).map_err(Into::into),
        &format!(
            "cannot open parent of retention directory {}",
            path.display()
        ),
    )?;
    let parent = Dir::from_std_file(fd.into());
    if platform::volume_id(&parent)? != platform::volume_id(dir)? {
        return Err(io::Error::new(
            io::ErrorKind::CrossesDevices,
            format!(
                "{}: installed replacement requires the package and its retention directory to share a mount; select the backing package folder",
                package.display()
            ),
        ));
    }
    if fstatvfs(dir)?.f_flag.contains(StatVfsMountFlags::RDONLY) {
        return Err(io::Error::new(
            io::ErrorKind::ReadOnlyFilesystem,
            format!(
                "{}: installed replacement requires a writable mount; this view is read-only",
                package.display()
            ),
        ));
    }
    // Apply opens this sibling beneath the held parent without crossing mounts.
    let child = context(
        optional(directory(&parent, RETENTION)),
        &path.display().to_string(),
    )?;
    let (target, operation) = if let Some(child) = &child {
        check_retention_owner(child, &path)?;
        (child, "write to")
    } else {
        (&parent, "create")
    };
    context(
        accessat(
            target,
            ".",
            Access::WRITE_OK | Access::EXEC_OK,
            AtFlags::EACCESS,
        )
        .map_err(Into::into),
        &format!("cannot {operation} retention directory {}", path.display()),
    )?;
    Ok(parent)
}

#[cfg(target_os = "linux")]
fn check_retention_owner(dir: &Dir, path: &Path) -> io::Result<()> {
    let stat = rustix::fs::fstat(dir)?;
    if stat.st_uid != rustix::process::geteuid().as_raw() || stat.st_mode & 0o077 != 0 {
        return Err(invalid(format!(
            "retention directory must be private and user-owned: {}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn retention(root: &Root) -> io::Result<Dir> {
    let parent = retention_parent(root)?;
    let path = retention_path(&root.existing);
    let parent_path = path
        .parent()
        .ok_or_else(|| invalid("missing retention parent"))?;
    platform::check_writable_ancestry(parent_path, &parent)?;
    let dir = platform::create_or_open_child(&parent, RETENTION.as_ref())?;
    check_retention_owner(&dir, &path)?;
    sync_dir(&parent)?;
    // create_or_open_child returns O_PATH; enumeration needs a readable handle.
    let readable = directory(&parent, RETENTION)?;
    if identity(&readable)? != identity(&dir)? {
        return Err(invalid("retention directory moved"));
    }
    Ok(readable)
}

fn exchange(parent: &Dir, name: &str, scratch: &Dir) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{RenameFlags, renameat_with};
        Ok(renameat_with(
            scratch,
            NEW,
            parent,
            name,
            RenameFlags::EXCHANGE,
        )?)
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
        let target = platform::wide_path(parent, name.as_ref())?;
        let new = platform::wide_path(scratch, NEW.as_ref())?;
        let old = platform::wide_path(scratch, OLD.as_ref())?;
        // All three NUL-terminated paths are beneath held, deny-delete directories.
        if unsafe {
            ReplaceFileW(
                target.as_ptr(),
                new.as_ptr(),
                old.as_ptr(),
                0,
                std::ptr::null(),
                std::ptr::null(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = (parent, name, scratch);
        Err(io::Error::other(
            "no supported atomic exchange on this platform",
        ))
    }
}

// Probe each participating filesystem before replacing the first installed file.
pub(super) fn probe(root: &Dir) -> io::Result<()> {
    let workspace = private_temp_dir(root)?;
    // ReplaceFileW must be able to reopen the backup's parent. A Windows
    // Workspace holds DELETE access for cleanup; use an ordinary child handle.
    workspace.create_dir("probe")?;
    let temp = workspace.open_dir("probe")?;
    write_bytes(&temp, "target", b"before")?;
    write_bytes(&temp, NEW, b"after")?;
    exchange(&temp, "target", &temp)?;
    #[cfg(windows)]
    let prior = OLD;
    #[cfg(not(windows))]
    let prior = NEW;
    if temp.read(prior)? != b"before" || temp.read("target")? != b"after" {
        return Err(invalid("filesystem did not retain the displaced file"));
    }
    Ok(())
}

pub(super) fn scratch_name(dir: &Dir) -> io::Result<String> {
    #[cfg(target_os = "linux")]
    let path = {
        use std::os::fd::AsRawFd;
        std::fs::read_link(format!("/proc/self/fd/{}", dir.as_raw_fd()))?
    };
    #[cfg(windows)]
    let path = inventory::windows::final_path(
        &dir.try_clone()?.into_std_file(),
        windows_sys::Win32::Storage::FileSystem::VOLUME_NAME_DOS,
    )?;
    #[cfg(not(any(windows, target_os = "linux")))]
    let path = PathBuf::new();
    path.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_owned)
        .ok_or_else(|| invalid("missing recovery directory name"))
}

fn optional<T>(value: io::Result<T>) -> io::Result<Option<T>> {
    match value {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub(super) struct Journal<'a> {
    pub state: &'a Dir,
    pub state_path: &'a Path,
    pub name: String,
}

impl Journal<'_> {
    pub(super) fn check_state(&self) -> io::Result<()> {
        check_unmarked_directory(self.state, self.state_path)
    }

    fn clear(&self) -> io::Result<()> {
        self.check_state()?;
        self.state.remove_file(&self.name)?;
        sync_dir(self.state)
    }

    pub(super) fn recover(
        &self,
        roots: &[Root],
        record: &Transaction,
        check: &Check<'_>,
    ) -> io::Result<()> {
        let Some(file) = optional(self.state.open(&self.name))? else {
            return Ok(());
        };
        let pending: Pending = serde_json::from_reader(io::BufReader::new(file))?;
        let pkg = record
            .packages
            .get(&pending.package)
            .ok_or_else(|| invalid("unknown recovery package"))?;
        let root = installed_root(roots, &pending.package, pkg)?;
        let original = pkg
            .originals
            .get(&pending.installed_path)
            .and_then(Option::as_ref)
            .ok_or_else(|| invalid("unknown original recovery path"))?;
        let target = pkg
            .writes
            .get(&pending.staged_path)
            .ok_or_else(|| invalid("unknown staged recovery path"))?;
        if inventory::folded(&pending.installed_path) != inventory::folded(&pending.staged_path) {
            return Err(invalid("recovery path differs from recorded target"));
        }
        let (before, after) = if pending.restoring {
            (&target.applied, original)
        } else {
            (original, &target.applied)
        };
        self.finish(&pending, root, before, after, check)
    }

    fn finish(
        &self,
        pending: &Pending,
        root: &Root,
        before: &Content,
        after: &Content,
        check: &Check<'_>,
    ) -> io::Result<()> {
        self.check_state()?;
        inventory::validate_virtual_path(&pending.installed_path).map_err(local)?;
        inventory::validate_virtual_path(&pending.scratch).map_err(local)?;
        if pending.scratch.contains('/') {
            return Err(invalid("invalid recovery directory name"));
        }
        root.check_location().map_err(local)?;
        let (parent_path, name) = pending
            .installed_path
            .rsplit_once('/')
            .unwrap_or(("", &pending.installed_path));
        let parent = directory(&root.dir, parent_path)?;
        #[cfg(target_os = "linux")]
        platform::check_writable_ancestry(&root.existing.join(parent_path), &parent)?;
        #[cfg(target_os = "linux")]
        let external = if pending.external {
            Some(retention(root)?)
        } else {
            None
        };
        #[cfg(not(target_os = "linux"))]
        let external: Option<Dir> = None;
        let workspace = external.as_ref().unwrap_or(&parent);
        let location = root.existing.join(parent_path).join(&pending.scratch);
        #[cfg(target_os = "linux")]
        let location = if pending.external {
            retention_path(&root.existing).join(&pending.scratch)
        } else {
            location
        };
        let conflict = || {
            invalid(format!(
                "conflict: {}; retained files: {}",
                pending.installed_path,
                location.display()
            ))
        };
        let current = context(
            optional(regular(&parent, name)),
            &format!(
                "{}; recovery directory {}",
                pending.installed_path,
                location.display()
            ),
        )?
        .map(|f| copy_hash(f, io::sink(), check))
        .transpose()?;
        let Some(scratch) = optional(directory(workspace, &pending.scratch))? else {
            // A crash after removing the empty directory but before clearing the intent.
            if current.as_ref() != Some(before) && current.as_ref() != Some(after) {
                return Err(conflict());
            }
            return self.clear();
        };
        let finish = || -> io::Result<bool> {
            if identity(&scratch)? != pending.scratch_id {
                return Err(conflict());
            }
            let mut verified = Vec::new();
            let mut displaced = None;
            for entry in scratch.entries()? {
                let name = entry?.file_name().into_string().map_err(|_| conflict())?;
                #[cfg(windows)]
                let allowed = name == NEW || name == OLD;
                #[cfg(not(windows))]
                let allowed = name == NEW;
                if !allowed {
                    return Err(conflict());
                }
                let f = regular(&scratch, &name)?;
                let id = file_identity(&f)?;
                if pending.preparing {
                    if name != NEW || id != pending.new_id {
                        return Err(conflict());
                    }
                    verified.push(name);
                    continue;
                }
                let bytes = copy_hash(f, io::sink(), check)?;
                if id == pending.before_id && bytes == *before {
                    displaced = Some(name.clone());
                } else if id != pending.new_id || bytes != *after {
                    return Err(conflict());
                }
                verified.push(name);
            }
            if let Some(current) = current {
                if current != *before && current != *after {
                    return Err(conflict());
                }
            } else {
                // ReplaceFileW can move the old file aside and then fail to install
                // the new one. Fill only a still-empty target name.
                let saved = displaced.as_ref().ok_or_else(conflict)?;
                files::single_link(&regular(&scratch, saved)?)?;
                #[cfg(windows)]
                {
                    self.check_state()?;
                    platform::rename_new(&scratch, saved.as_ref(), &parent, name.as_ref())?;
                    verified.retain(|n| n != saved);
                }
                #[cfg(not(windows))]
                {
                    let _ = saved;
                    return Err(conflict());
                }
            }
            sync_dir(&parent)?;
            check()?;
            self.check_state()?;
            if let Some(saved) = displaced.as_ref().filter(|n| verified.contains(n)) {
                let count = files::link_count(&regular(&scratch, saved)?)?;
                // Older Linux recovery code itself made one named retention link.
                #[cfg(target_os = "linux")]
                let legacy_link = !pending.external
                    && count == 2
                    && optional(regular(&retention(root)?, &pending.scratch))?
                        .map(|f| file_identity(&f))
                        .transpose()?
                        .as_ref()
                        == Some(&pending.before_id);
                #[cfg(not(target_os = "linux"))]
                let legacy_link = false;
                if count != 1 && !legacy_link {
                    return Err(invalid(format!(
                        "{}; displaced file has {count} hard links",
                        conflict()
                    )));
                }
            }
            #[cfg(target_os = "linux")]
            if displaced.is_some() {
                // Open writers can still change this inode after the hash above.
                // Preserve its name, including when recovering a legacy in-package swap.
                let keep = retention(root)?;
                if !pending.external {
                    let name = &pending.scratch;
                    self.check_state()?;
                    match workspace.hard_link(Path::new(name).join(NEW), &keep, name) {
                        Ok(()) => (),
                        Err(e)
                            if e.kind() == io::ErrorKind::AlreadyExists
                                && file_identity(&regular(&keep, name)?)? == pending.before_id => {}
                        Err(e) => return Err(e),
                    }
                }
                self.check_state()?;
                write_record(&keep, &format!("{}.json", pending.scratch), pending)?;
                if pending.external {
                    return Ok(true);
                }
            }
            for name in verified {
                self.check_state()?;
                scratch.remove_file(name)?;
            }
            sync_dir(&scratch)?;
            Ok(false)
        };
        let retained = context(
            finish(),
            &format!(
                "recover {} using {}",
                pending.installed_path,
                location.display()
            ),
        )?;
        drop(scratch);
        if !retained {
            self.check_state()?;
            workspace.remove_dir(&pending.scratch)?;
            sync_dir(workspace)?;
        }
        self.clear()
    }

    pub(super) fn replace(
        &self,
        job: &Swap<'_>,
        input: File,
        restoring: bool,
        check: &Check<'_>,
        check_backup: impl FnOnce() -> io::Result<Option<File>>,
    ) -> io::Result<()> {
        self.check_state()?;
        let (parent_path, name) = job
            .installed_path
            .rsplit_once('/')
            .unwrap_or(("", job.installed_path));
        job.root.check_location().map_err(local)?;
        let parent = directory(&job.root.dir, parent_path)?;
        #[cfg(target_os = "linux")]
        platform::check_writable_ancestry(&job.root.existing.join(parent_path), &parent)?;
        #[cfg(target_os = "linux")]
        let workspace = retention(job.root)?;
        #[cfg(not(target_os = "linux"))]
        let workspace = parent.try_clone()?;
        let scratch = private_temp_dir(&workspace)?;
        let mut new = new_file(&scratch, NEW)?;
        let file = regular(&parent, name)?;
        files::single_link(&file)?;
        let before_id = file_identity(&file)?;
        let mut pending = Pending {
            package: job.package.into(),
            staged_path: job.staged_path.into(),
            installed_path: job.installed_path.into(),
            restoring,
            scratch: scratch_name(&scratch)?,
            scratch_id: identity(&scratch)?,
            before_id,
            new_id: file_identity(&new)?,
            preparing: true,
            external: cfg!(target_os = "linux"),
        };
        sync_dir(&scratch)?;
        sync_dir(&workspace)?;
        self.check_state()?;
        write_record(self.state, &self.name, &pending)?;
        // From here on only verified recovery may delete contents of this directory.
        #[cfg(windows)]
        scratch.persist();
        #[cfg(not(windows))]
        drop(scratch.into_dir()?);
        let scratch = directory(&workspace, &pending.scratch)?;
        if copy_hash(input, &mut new, check)? != *job.after {
            return Err(invalid("replacement input has changed"));
        }
        new.set_modified(job.modified)?;
        new.set_permissions(file.metadata()?.permissions())?;
        new.sync_all()?;
        drop(new);
        if copy_hash(file, io::sink(), check)? != *job.before {
            return Err(invalid("installed file changed before replacement"));
        }
        pending.preparing = false;
        self.check_state()?;
        write_record(self.state, &self.name, &pending)?;
        check()?;
        // On Windows this handle also denies writes and deletion through the exchange.
        let backup_file = check_backup()?;
        if identity(&scratch)? != pending.scratch_id
            || !inventory::same_directory(&parent, &job.root.existing.join(parent_path))?
        {
            return Err(invalid("installed or recovery directory changed"));
        }
        files::single_link(&regular(&parent, name)?)?;
        self.check_state()?;
        exchange(&parent, name, &scratch)?;
        drop(backup_file);
        sync_dir(&scratch)?;
        sync_dir(&parent)?;
        drop(scratch);
        self.finish(&pending, job.root, job.before, job.after, check)
    }
}
