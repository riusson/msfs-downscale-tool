use super::*;

// This record authorizes cleanup of one private workspace, never installed writes.
#[derive(Serialize, Deserialize)]
struct Preparation {
    sources: Vec<PathBuf>,
    parent: PathBuf,
    parent_id: String,
    child: String,
    child_id: String,
    backup_id: String,
    textures_id: String,
}

pub(super) fn run<T>(
    state: &Dir,
    name: &str,
    roots: &[Root],
    work: &Dir,
    parent: PathBuf,
    operation: impl FnOnce(&Dir) -> io::Result<T>,
) -> io::Result<T> {
    let temp = private_temp_dir(work)?;
    #[cfg(unix)]
    rustix::fs::mkdirat(&*temp, "package", rustix::fs::Mode::RWXU)?;
    #[cfg(not(unix))]
    temp.create_dir("package")?;
    temp.create_dir("textures")?;
    let record = Preparation {
        sources: roots.iter().map(|r| r.existing.clone()).collect(),
        parent,
        parent_id: identity(work)?,
        child: swap::scratch_name(&temp)?,
        child_id: identity(&temp)?,
        backup_id: identity(&temp.open_dir("package")?)?,
        textures_id: identity(&temp.open_dir("textures")?)?,
    };
    sync_dir(&temp)?;
    sync_dir(work)?;
    write_record(state, name, &record)?;
    #[cfg(windows)]
    temp.persist();
    #[cfg(not(windows))]
    drop(temp.into_dir()?);
    let result = record.open_child(work).and_then(|dir| operation(&dir));
    let published = Path::new(name).with_extension("published");
    let name = if dir_entry_exists(state, &published)? {
        published.as_path()
    } else {
        Path::new(name)
    };
    if let Err(cleanup) = record.cleanup(state, name, roots) {
        let location = record.parent.join(&record.child);
        let warning = format!(
            "staging cleanup pending at {}: {cleanup}",
            location.display()
        );
        return match result {
            Err(error) => Err(io::Error::new(error.kind(), format!("{error}; {warning}"))),
            Ok(_) => Err(io::Error::other(format!(
                "installed replacement completed; {warning}"
            ))),
        };
    }
    result
}

// Relinquish cleanup authority for `package` before it leaves staging. This
// remains true even when no active transaction exists (yet, or after restore).
pub(super) fn publish(
    state: &Dir,
    name: &Path,
    operation: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let published = name.with_extension("published");
    state.rename(name, state, &published)?;
    sync_dir(state)?;
    if let Err(e) = operation() {
        state.rename(&published, state, name)?;
        sync_dir(state)?;
        return Err(e);
    }
    Ok(())
}

pub(super) fn preserve_legacy_backup(state: &Dir, active: &str) -> io::Result<()> {
    let prep = Path::new(active).with_extension("preparing");
    if dir_entry_exists(state, &prep)? {
        state.rename(&prep, state, prep.with_extension("published"))?;
        sync_dir(state)?;
    }
    Ok(())
}

impl Preparation {
    fn open_child(&self, parent: &Dir) -> io::Result<Dir> {
        inventory::validate_virtual_path(&self.child).map_err(local)?;
        if self.child.contains('/') {
            return Err(invalid("invalid staging child"));
        }
        let dir = directory(parent, &self.child)?;
        if identity(&dir)? != self.child_id {
            return Err(invalid(
                "staging directory was replaced; leaving it untouched",
            ));
        }
        Ok(dir)
    }

    fn cleanup(&self, state: &Dir, name: &Path, roots: &[Root]) -> io::Result<()> {
        let work = Root::open(&self.parent, true).map_err(local)?;
        inventory::check_disjoint(roots, std::slice::from_ref(&work)).map_err(local)?;
        if !work.missing.as_os_str().is_empty() || identity(&work.dir)? != self.parent_id {
            return Err(invalid("staging parent changed; leaving it untouched"));
        }
        #[cfg(target_os = "linux")]
        platform::check_writable_ancestry(&work)?;
        match self.open_child(&work.dir) {
            Ok(dir) => {
                let published = name.extension().is_some_and(|ext| ext == "published")
                    || dir_entry_exists(state, &name.with_extension("json"))?;
                for (child, expected) in [
                    ("textures", &self.textures_id),
                    ("package", &self.backup_id),
                ] {
                    if !dir_entry_exists(&dir, Path::new(child))? {
                        continue;
                    }
                    let contents = directory(&dir, child)?;
                    if identity(&contents)? != *expected || (child == "package" && published) {
                        return Err(invalid(format!(
                            "unexpected directory in staging: {child}; leaving it untouched"
                        )));
                    }
                    empty_owned_directory(&contents, &self.backup_id)?;
                    drop(contents);
                    dir.remove_dir(child)?;
                }
                drop(dir);
                // Recheck the entry after emptying; remove_dir only accepts an empty directory.
                drop(self.open_child(&work.dir)?);
                work.dir.remove_dir(&self.child)?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        sync_dir(&work.dir)?;
        state.remove_file(name)?;
        sync_dir(state)
    }
}

fn dir_entry_exists(dir: &Dir, path: &Path) -> io::Result<bool> {
    match dir.symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn empty_owned_directory(dir: &Dir, backup_id: &str) -> io::Result<()> {
    // Reopen directories relative to held parents without crossing mounts or reparse points.
    // Use an explicit stack: a package can supply deeply nested virtual paths.
    let mut stack = vec![(dir.try_clone()?, dir.entries()?, String::new())];
    while let Some((parent, entries, _)) = stack.last_mut() {
        if let Some(entry) = entries.next() {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| invalid("invalid staging filename"))?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                let child = directory(parent, &name)?;
                if identity(&child)? == backup_id {
                    return Err(invalid(
                        "verified backup moved inside staging; leaving it untouched",
                    ));
                }
                let entries = child.entries()?;
                stack.push((child, entries, name));
            } else if kind.is_file() {
                parent.remove_file(name)?;
            } else {
                return Err(invalid("unexpected link or special file in staging"));
            }
        } else if let Some((dir, _, name)) = stack.pop() {
            drop(dir);
            if let Some((parent, _, _)) = stack.last() {
                parent.remove_dir(name)?;
            }
        }
    }
    Ok(())
}

pub(super) fn recover(state: &Dir, roots: &[Root]) -> io::Result<bool> {
    let mut cleaned = false;
    for entry in state.entries()? {
        let name = entry?.file_name();
        let name = Path::new(&name);
        if !matches!(
            name.extension().and_then(|s| s.to_str()),
            Some("preparing" | "published")
        ) {
            continue;
        }
        let record: Preparation = context(
            serde_json::from_reader(state.open(name)?).map_err(io::Error::from),
            &name.display().to_string(),
        )?;
        if roots.iter().any(|r| record.sources.contains(&r.existing)) {
            context(
                record.cleanup(state, name, roots),
                &record.parent.join(&record.child).display().to_string(),
            )?;
            cleaned = true;
        }
    }
    Ok(cleaned)
}
