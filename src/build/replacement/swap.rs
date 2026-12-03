//! One durable intent per active transaction. The OS keeps the file actually
//! displaced by a swap, which may no longer be the file checked just before it.
use super::*;
use files::file_identity;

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

fn scratch_name(dir: &Dir) -> io::Result<String> {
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
    pub name: String,
}

impl Journal<'_> {
    fn clear(&self) -> io::Result<()> {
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
        let location = root.existing.join(parent_path).join(&pending.scratch);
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
        let Some(scratch) = optional(directory(&parent, &pending.scratch))? else {
            // A crash after removing the empty directory but before clearing the intent.
            if current.as_ref() != Some(before) && current.as_ref() != Some(after) {
                return Err(conflict());
            }
            return self.clear();
        };
        let finish = || -> io::Result<()> {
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
                #[cfg(windows)]
                {
                    use windows_sys::Win32::Storage::FileSystem::{
                        MOVEFILE_WRITE_THROUGH, MoveFileExW,
                    };
                    let from = platform::wide_path(&scratch, saved.as_ref())?;
                    let to = platform::wide_path(&parent, name.as_ref())?;
                    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) }
                        == 0
                    {
                        return Err(io::Error::last_os_error());
                    }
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
            for name in verified {
                scratch.remove_file(name)?;
            }
            sync_dir(&scratch)
        };
        context(
            finish(),
            &format!(
                "recover {} using {}",
                pending.installed_path,
                location.display()
            ),
        )?;
        drop(scratch);
        parent.remove_dir(&pending.scratch)?;
        sync_dir(&parent)?;
        self.clear()
    }

    pub(super) fn replace(
        &self,
        job: &Swap<'_>,
        input: File,
        restoring: bool,
        check: &Check<'_>,
    ) -> io::Result<()> {
        let (parent_path, name) = job
            .installed_path
            .rsplit_once('/')
            .unwrap_or(("", job.installed_path));
        job.root.check_location().map_err(local)?;
        let parent = directory(&job.root.dir, parent_path)?;
        #[cfg(target_os = "linux")]
        platform::check_writable_ancestry(
            &Root::open(&job.root.existing.join(parent_path), false).map_err(local)?,
        )?;
        let scratch = private_temp_dir(&parent)?;
        let mut new = new_file(&scratch, NEW)?;
        if copy_hash(input, &mut new, check)? != *job.after {
            return Err(invalid("replacement input has changed"));
        }
        let file = regular(&parent, name)?;
        let before_id = file_identity(&file)?;
        new.set_modified(job.modified)?;
        new.set_permissions(file.metadata()?.permissions())?;
        new.sync_all()?;
        let new_id = file_identity(&new)?;
        drop(new);
        if copy_hash(file, io::sink(), check)? != *job.before {
            return Err(invalid("installed file changed before replacement"));
        }
        let pending = Pending {
            package: job.package.into(),
            staged_path: job.staged_path.into(),
            installed_path: job.installed_path.into(),
            restoring,
            scratch: scratch_name(&scratch)?,
            scratch_id: identity(&scratch)?,
            before_id,
            new_id,
        };
        sync_dir(&scratch)?;
        sync_dir(&parent)?;
        write_record(self.state, &self.name, &pending)?;
        // From here on only verified recovery may delete contents of this directory.
        #[cfg(windows)]
        scratch.persist();
        #[cfg(not(windows))]
        drop(scratch.into_dir()?);
        let scratch = directory(&parent, &pending.scratch)?;
        if identity(&scratch)? != pending.scratch_id
            || !inventory::same_directory(&parent, &job.root.existing.join(parent_path))?
        {
            return Err(invalid("installed or recovery directory changed"));
        }
        check()?;
        exchange(&parent, name, &scratch)?;
        sync_dir(&scratch)?;
        sync_dir(&parent)?;
        drop(scratch);
        self.finish(&pending, job.root, job.before, job.after, check)
    }
}
