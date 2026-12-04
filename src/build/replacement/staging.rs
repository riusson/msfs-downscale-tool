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
    #[serde(default)]
    destination: Option<Destination>,
}

#[derive(Serialize, Deserialize)]
struct Destination {
    path: PathBuf,
    parent_id: String,
    #[serde(default)]
    tree_sha256: Option<String>,
}

fn tree_digest(entries: &impl Serialize) -> io::Result<String> {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, entries)?;
    Ok(format!("{:x}", hash.finalize()))
}

// Use the reviewed originals, not a second scan that could bless changed files.
pub(super) fn expected_digest(transaction: &Transaction) -> io::Result<String> {
    let marker = Content {
        size: BACKUP_COMPLETE.len() as u64,
        hash: format!("{:x}", Sha256::digest(BACKUP_COMPLETE)),
    };
    let mut entries = BTreeMap::from([
        ("BACKUP-COMPLETE".to_owned(), Some(&marker)),
        ("originals".to_owned(), None),
    ]);
    for (id, pkg) in &transaction.packages {
        let root = format!("originals/{id}");
        for (path, content) in &pkg.originals {
            entries.insert(format!("{root}/{path}"), content.as_ref());
        }
        entries.insert(root, None);
    }
    tree_digest(&entries)
}

pub(super) fn run<T>(
    state: &Dir,
    name: &str,
    roots: &[Root],
    work: &Dir,
    parent: PathBuf,
    (backup_path, backup_parent, tree_sha256): (&Path, &Dir, String),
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
        destination: Some(Destination {
            path: backup_path.to_owned(),
            parent_id: identity(backup_parent)?,
            tree_sha256: Some(tree_sha256),
        }),
    };
    sync_dir(&temp)?;
    sync_dir(work)?;
    write_record(state, name, &record)?;
    #[cfg(windows)]
    temp.persist();
    #[cfg(not(windows))]
    drop(temp.into_dir()?);
    let result = record.open_child(work).and_then(|dir| operation(&dir));
    if dir_entry_exists(state, &Path::new(name).with_extension("publishing"))? {
        let error = result
            .err()
            .unwrap_or_else(|| invalid("interrupted publication"));
        return Err(io::Error::new(
            error.kind(),
            format!(
                "{error}; backup publication pending at {}; use Restore originals",
                backup_path.display()
            ),
        ));
    }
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

// After recording intent, recovery can finish the no-overwrite rename but
// must never recursively delete the verified package.
pub(super) fn publish(
    state: &Dir,
    name: &Path,
    operation: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let intent = name.with_extension("publishing");
    state.rename(name, state, &intent)?;
    sync_dir(state)?;
    operation()?;
    state.rename(&intent, state, name.with_extension("published"))?;
    sync_dir(state)
}

// The active transaction has been restored or retired. Only staging cleanup
// remains, even if the worker exits before removing the active record.
pub(super) fn mark_cleanup_only(state: &Dir, active: &str) -> io::Result<()> {
    for extension in ["preparing", "published"] {
        let prep = Path::new(active).with_extension(extension);
        if dir_entry_exists(state, &prep)? {
            platform::rename_new(
                state,
                prep.as_os_str(),
                state,
                prep.with_extension("cleanup").as_os_str(),
            )?;
            sync_dir(state)?;
        }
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

    fn open_work(&self, roots: &[Root]) -> io::Result<Root> {
        let work = Root::open(&self.parent, true).map_err(local)?;
        inventory::check_disjoint(roots, std::slice::from_ref(&work)).map_err(local)?;
        if !work.missing.as_os_str().is_empty() || identity(&work.dir)? != self.parent_id {
            return Err(invalid("staging parent changed; leaving it untouched"));
        }
        #[cfg(target_os = "linux")]
        platform::check_writable_ancestry(&work)?;
        Ok(work)
    }

    fn finish_publication(
        &self,
        dest: &Destination,
        roots: &[Root],
        state: &Dir,
        state_path: &Path,
        may_publish: bool,
        check: &Check<'_>,
    ) -> io::Result<()> {
        let Some(expected) = &dest.tree_sha256 else {
            return Err(invalid(
                "legacy publication record has no backup digest; preserving staging and destination. Choose Review previous replacement or legacy preparation to archive only the record",
            ));
        };
        let verify = |candidate: &Dir| {
            if identity(candidate)? != self.backup_id {
                return Err(invalid(
                    "backup directory was replaced; preserving staging and destination",
                ));
            }
            if tree_digest(&tree(candidate, None, check)?)? != *expected {
                return Err(invalid(
                    "backup contents changed; preserving staging and destination",
                ));
            }
            Ok(())
        };
        let parent_path = dest
            .path
            .parent()
            .ok_or_else(|| invalid("missing backup parent"))?;
        let parent = Root::open(parent_path, true).map_err(local)?;
        let name = dest
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid("missing backup name"))?;
        if parent.existing != parent_path || identity(&parent.dir)? != dest.parent_id {
            return Err(invalid("backup destination parent was replaced"));
        }
        if may_publish && !dir_entry_exists(&parent.dir, Path::new(name))? {
            let work = self.open_work(roots)?;
            let child = self.open_child(&work.dir)?;
            let package = directory(&child, "package")?;
            verify(&package)?;
            let sources: Vec<_> = roots.iter().map(|r| r.spelling.clone()).collect();
            let (_, [target, stage, records]) =
                prepare_roots(&sources, &dest.path, &self.parent, state_path)?;
            let writes = [
                dest.path.clone(),
                self.parent.clone(),
                state_path.to_owned(),
            ];
            #[cfg(target_os = "linux")]
            validate_retention(roots, &writes)?;
            protect_backups(state, &writes)?;
            platform::publish(&child, package, &parent.dir, name.as_ref(), || {
                check()?;
                platform::check_directory(&parent.dir, &target)?;
                platform::check_directory(&work.dir, &stage)?;
                platform::check_directory(state, &records)?;
                drop(self.open_child(&work.dir)?);
                Ok(())
            })?;
            sync_dir(&child)?;
        }
        let published = directory(&parent.dir, name)?;
        verify(&published)?;
        platform::check_directory(&parent.dir, &parent)?;
        if identity(&directory(&parent.dir, name)?)? != self.backup_id {
            return Err(invalid("published backup moved during verification"));
        }
        sync_dir(&parent.dir)
    }

    fn cleanup(&self, state: &Dir, name: &Path, roots: &[Root]) -> io::Result<()> {
        let work = self.open_work(roots)?;
        match self.open_child(&work.dir) {
            Ok(dir) => {
                let published = matches!(
                    name.extension().and_then(|s| s.to_str()),
                    Some("publishing" | "published" | "cleanup")
                ) || dir_entry_exists(state, &name.with_extension("json"))?;
                for (child, expected) in [
                    ("package", &self.backup_id),
                    ("textures", &self.textures_id),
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
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && !dir_entry_exists(&work.dir, Path::new(&self.child))? => {}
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

// Called under the operation lock only when no active transaction matches the selection.
pub(super) fn archive_legacy_preparation(
    source: &Path,
    roots: &[Root],
    state: &Dir,
    reviewed: Option<&str>,
    check: &Check<'_>,
) -> io::Result<Retirement> {
    let mut candidate = None;
    for entry in state.entries()? {
        check()?;
        let name = PathBuf::from(entry?.file_name());
        if !matches!(
            name.extension().and_then(|ext| ext.to_str()),
            Some("publishing" | "published")
        ) {
            continue;
        }
        let file_name = name
            .to_str()
            .ok_or_else(|| invalid("invalid preparation record name"))?;
        let mut bytes = Vec::new();
        regular(state, file_name)?.read_to_end(&mut bytes)?;
        let record: Preparation = serde_json::from_slice(&bytes)?;
        if record
            .destination
            .as_ref()
            .and_then(|d| d.tree_sha256.as_ref())
            .is_some()
            || !roots.iter().any(|r| record.sources.contains(&r.existing))
        {
            continue;
        }
        if dir_entry_exists(state, &name.with_extension("json"))?
            || dir_entry_exists(state, &name.with_extension("json.swap"))?
        {
            return Err(invalid(
                "an active transaction or unfinished swap exists; cannot archive the preparation",
            ));
        }
        let destination = record
            .destination
            .as_ref()
            .map(|d| d.path.display().to_string())
            .unwrap_or_else(|| "not recorded".into());
        let summary = format!(
            "Selected package: {}\nBackup destination: {destination}\nStaging workspace: {}\nArchive only the legacy preparation record. Its backup has not been verified. All files remain in place. Preview again with an unused backup destination.",
            source.display(),
            record.parent.join(&record.child).display()
        );
        let content_hash = format!("{:x}", Sha256::digest(&bytes));
        let id = tree_digest(&("archive-preparation-v1", source, &name, content_hash))?;
        if candidate
            .replace((name, Retirement { id, summary }))
            .is_some()
        {
            return Err(invalid(
                "multiple legacy preparations match the selected package",
            ));
        }
    }
    let (name, review) = candidate
        .ok_or_else(|| invalid("no active replacement or legacy publication for this package"))?;
    if let Some(reviewed) = reviewed {
        if reviewed != review.id {
            return Err(invalid("preparation changed; review archival again"));
        }
        check()?;
        let archive = format!("{}.archived-preparation", review.id);
        platform::rename_new(state, name.as_os_str(), state, archive.as_ref())?;
        sync_dir(state)?;
    }
    Ok(review)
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

pub(super) fn recover(
    state: &Dir,
    state_path: &Path,
    roots: &[Root],
    check: &Check<'_>,
) -> io::Result<bool> {
    let mut cleaned = false;
    for entry in state.entries()? {
        let name = entry?.file_name();
        let name = Path::new(&name);
        if !matches!(
            name.extension().and_then(|s| s.to_str()),
            Some("preparing" | "publishing" | "published" | "cleanup")
        ) {
            continue;
        }
        let record: Preparation = context(
            serde_json::from_reader(state.open(name)?).map_err(io::Error::from),
            &name.display().to_string(),
        )?;
        if roots.iter().any(|r| record.sources.contains(&r.existing)) {
            if matches!(
                name.extension().and_then(|s| s.to_str()),
                Some("publishing" | "published")
            ) {
                let dest = record.destination.as_ref().ok_or_else(|| {
                    invalid(
                        "legacy preparation has no recorded destination; review it for archival",
                    )
                })?;
                context(
                    record.finish_publication(
                        dest,
                        roots,
                        state,
                        state_path,
                        name.extension().is_some_and(|ext| ext == "publishing"),
                        check,
                    ),
                    &format!(
                        "{} -> {}",
                        record.parent.join(&record.child).display(),
                        dest.path.display()
                    ),
                )?;
            }
            context(
                record.cleanup(state, name, roots),
                &record.parent.join(&record.child).display().to_string(),
            )?;
            cleaned = true;
        }
    }
    Ok(cleaned)
}
