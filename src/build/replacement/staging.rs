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
    originals: Option<StagedOriginals>,
    #[serde(default)]
    destination: Option<Destination>,
}

#[derive(Serialize, Deserialize)]
struct StagedOriginals {
    id: String,
    packages: BTreeMap<String, String>,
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

pub(super) struct Cleanup {
    record: Preparation,
    name: PathBuf,
    pub(super) state_path: PathBuf,
}

impl Cleanup {
    pub(super) fn verify_published(&self, roots: &[Root], check: &Check<'_>) -> io::Result<()> {
        self.record
            .check_publication(roots, None, false, None, check)
    }

    pub(super) fn finish<T>(
        self,
        result: io::Result<T>,
        state: &Dir,
        roots: &[Root],
    ) -> io::Result<T> {
        if let Err(cleanup) = self
            .record
            .cleanup(state, &self.state_path, &self.name, roots, None)
        {
            let location = self.record.parent.join(&self.record.child);
            let warning = format!(
                "staging cleanup pending at {}: {cleanup}",
                location.display()
            );
            return Err(match result {
                Err(error) => io::Error::new(error.kind(), format!("{error}; {warning}")),
                Ok(_) => io::Error::other(warning),
            });
        }
        result
    }
}

pub(super) fn prepare<T>(
    (state, state_path): (&Dir, &Path),
    name: &str,
    roots: &[Root],
    (work, parent): (&Dir, PathBuf),
    (backup_path, backup_parent, tree_sha256): (&Path, &Dir, String),
    package_names: &[String],
    operation: impl FnOnce(&Dir, BTreeMap<String, Dir>, &Check<'_>) -> io::Result<T>,
) -> io::Result<(T, Cleanup)> {
    check_unmarked_directory(state, state_path)?;
    check_unmarked_directory(work, &parent)?;
    let temp = private_temp_dir(work)?;
    #[cfg(unix)]
    rustix::fs::mkdirat(&*temp, "package", rustix::fs::Mode::RWXU)?;
    #[cfg(not(unix))]
    temp.create_dir("package")?;
    temp.create_dir("textures")?;
    let backup = directory(&temp, "package")?;
    backup.create_dir("originals")?;
    let originals = directory(&backup, "originals")?;
    let mut copies = BTreeMap::new();
    let mut packages = BTreeMap::new();
    for name in package_names {
        originals.create_dir(name)?;
        let copy = directory(&originals, name)?;
        packages.insert(name.clone(), identity(&copy)?);
        copies.insert(name.clone(), copy);
    }
    sync_dir(&originals)?;
    sync_dir(&backup)?;
    let record = Preparation {
        sources: roots.iter().map(|r| r.existing.clone()).collect(),
        parent,
        parent_id: identity(work)?,
        child: swap::scratch_name(&temp)?,
        child_id: identity(&temp)?,
        backup_id: identity(&backup)?,
        textures_id: identity(&temp.open_dir("textures")?)?,
        originals: Some(StagedOriginals {
            id: identity(&originals)?,
            packages,
        }),
        destination: Some(Destination {
            path: backup_path.to_owned(),
            parent_id: identity(backup_parent)?,
            tree_sha256: Some(tree_sha256),
        }),
    };
    drop(originals);
    drop(backup);
    sync_dir(&temp)?;
    sync_dir(work)?;
    check_unmarked_directory(state, state_path)?;
    write_record(state, name, &record)?;
    #[cfg(windows)]
    temp.persist();
    #[cfg(not(windows))]
    drop(temp.into_dir()?);
    let result = record
        .open_child(work)
        .and_then(|dir| operation(&dir, copies, &|| record.check_rename_source(work, &dir)));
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
    let cleanup = Cleanup {
        record,
        name: name.to_owned(),
        state_path: state_path.to_owned(),
    };
    match result {
        Ok(value) => Ok((value, cleanup)),
        Err(error) => cleanup.finish(Err(error), state, roots),
    }
}

// After recording intent, recovery can finish the no-overwrite rename but
// must never recursively delete the verified package.
pub(super) fn publish(
    state: &Dir,
    name: &Path,
    check_paths: &Check<'_>,
    operation: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let intent = name.with_extension("publishing");
    check_paths()?;
    state.rename(name, state, &intent)?;
    sync_dir(state)?;
    operation()?;
    check_paths()?;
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
    fn check_rename_source(&self, work: &Dir, child: &Dir) -> io::Result<()> {
        drop(self.open_child(work)?);
        check_unmarked_directory(child, &self.parent.join(&self.child))
    }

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

    fn open_work(&self, roots: &[Root], protected: Option<&Guard<'_>>) -> io::Result<Root> {
        let work = Root::open(&self.parent, true).map_err(local)?;
        inventory::check_disjoint(roots, std::slice::from_ref(&work)).map_err(local)?;
        if let Some(guard) = protected {
            guard.check_external_writes(std::slice::from_ref(&work))?;
        }
        if !work.missing.as_os_str().is_empty() || identity(&work.dir)? != self.parent_id {
            return Err(invalid("staging parent changed; leaving it untouched"));
        }
        #[cfg(target_os = "linux")]
        platform::check_writable_ancestry(&work.existing, &work.dir)?;
        Ok(work)
    }

    // Archive review verifies the same candidate as recovery, without publishing it.
    fn check_publication(
        &self,
        roots: &[Root],
        pending_rename: Option<(&Dir, &Path)>,
        recover: bool,
        protected: Option<&Guard<'_>>,
        check: &Check<'_>,
    ) -> io::Result<()> {
        let dest = self
            .destination
            .as_ref()
            .ok_or_else(|| invalid("legacy preparation has no recorded destination"))?;
        let Some(expected) = &dest.tree_sha256 else {
            return Err(invalid("legacy publication record has no backup digest"));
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
        if let Some((state, state_path)) = pending_rename
            && !dir_entry_exists(&parent.dir, Path::new(name))?
        {
            let work = self.open_work(roots, protected)?;
            let child = self.open_child(&work.dir)?;
            let package = directory(&child, "package")?;
            verify(&package)?;
            check_backup_destination(&dest.path)?;
            let writable =
                prepare_writable_roots(roots, &dest.path, &self.parent, state_path, protected)?;
            let writes = [
                dest.path.clone(),
                self.parent.clone(),
                state_path.to_owned(),
            ];
            #[cfg(target_os = "linux")]
            validate_retention(roots, &writes, protected)?;
            protect_backups(state, &writes, roots)?;
            let check_rename = || {
                check()?;
                let [target, stage, records] = &writable;
                platform::check_directory(&parent.dir, target)?;
                platform::check_directory(&work.dir, stage)?;
                platform::check_directory(state, records)?;
                self.check_rename_source(&work.dir, &child)?;
                crate::workflow::collection::reject_backup_writes(&writable[1..])?;
                check_backup_destination(&dest.path)
            };
            if !recover {
                return check_rename();
            }
            platform::publish(&child, package, &parent.dir, name.as_ref(), check_rename)?;
            sync_dir(&child)?;
        }
        let published = directory(&parent.dir, name)?;
        verify(&published)?;
        platform::check_directory(&parent.dir, &parent)?;
        if identity(&directory(&parent.dir, name)?)? != self.backup_id {
            return Err(invalid("published backup moved during verification"));
        }
        if recover {
            sync_dir(&parent.dir)?;
        }
        Ok(())
    }

    fn cleanup(
        &self,
        state: &Dir,
        state_path: &Path,
        name: &Path,
        roots: &[Root],
        protected: Option<&Guard<'_>>,
    ) -> io::Result<()> {
        let work = self.open_work(roots, protected)?;
        // Check both before removing either the workspace or its retry record.
        check_unmarked_directory(state, state_path)?;
        crate::workflow::collection::reject_backup_writes(std::slice::from_ref(&work))?;
        match self.open_child(&work.dir) {
            Ok(dir) => {
                if self.originals.is_none() {
                    return Err(invalid(format!(
                        "legacy preparation cannot identify its staged copies; move the entire workspace {} to a safe location and retry Restore originals",
                        self.parent.join(&self.child).display()
                    )));
                }
                let published = matches!(
                    name.extension().and_then(|s| s.to_str()),
                    Some("publishing" | "published" | "cleanup")
                ) || dir_entry_exists(state, &name.with_extension("json"))?;
                // Inspect both trees before deleting from either. Reopen and check again
                // during deletion; a preparation may be retried after a partial cleanup.
                for remove in [false, true] {
                    self.check_rename_source(&work.dir, &dir)?;
                    check_unmarked_directory(state, state_path)?;
                    for entry in dir.entries()? {
                        let name = entry?.file_name();
                        let child = name
                            .to_str()
                            .ok_or_else(|| invalid("invalid staging name"))?;
                        let owned_backup = child == "package" && !published;
                        let expected = match child {
                            "package" if owned_backup => &self.backup_id,
                            "textures" => &self.textures_id,
                            _ => {
                                return Err(invalid(format!(
                                    "unexpected directory in staging: {child}; leaving it untouched"
                                )));
                            }
                        };
                        let contents = directory(&dir, child)?;
                        if identity(&contents)? != *expected {
                            return Err(invalid(format!("staging directory replaced: {child}")));
                        }
                        walk_cleanup_tree(&contents, self, owned_backup, remove)?;
                        if remove {
                            drop(contents);
                            dir.remove_dir(child)?;
                        }
                    }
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
        check_unmarked_directory(state, state_path)?;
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
pub(super) fn archive_unverified_preparation(
    source: &Path,
    roots: &[Root],
    discovered: &[Root],
    state: &Dir,
    state_path: &Path,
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
        if !roots.iter().any(|r| record.sources.contains(&r.existing)) {
            continue;
        }
        if dir_entry_exists(state, &name.with_extension("json"))?
            || dir_entry_exists(state, &name.with_extension("json.swap"))?
        {
            return Err(invalid(
                "an active transaction or unfinished swap exists; cannot archive the preparation",
            ));
        }
        let reason = match record.check_publication(
            discovered,
            name.extension()
                .is_some_and(|ext| ext == "publishing")
                .then_some((state, state_path)),
            false,
            None,
            check,
        ) {
            Ok(()) => continue,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
            Err(error) => error.to_string(),
        };
        let destination = record
            .destination
            .as_ref()
            .map(|d| d.path.display().to_string())
            .unwrap_or_else(|| "not recorded".into());
        let summary = format!(
            "Selected package: {}\nBackup destination: {destination}\nStaging workspace: {}\nCannot complete publication or verification: {reason}.\nArchive only the preparation record. All files remain in place. Preview again with an unused backup destination.",
            source.display(),
            record.parent.join(&record.child).display()
        );
        let content_hash = format!("{:x}", Sha256::digest(&bytes));
        let id = tree_digest(&(
            "archive-preparation-v2",
            source,
            &name,
            content_hash,
            reason,
        ))?;
        if candidate
            .replace((name, Retirement { id, summary }))
            .is_some()
        {
            return Err(invalid(
                "multiple unverified preparations match the selected package",
            ));
        }
    }
    let (name, review) = candidate.ok_or_else(|| {
        invalid("no active replacement or unverified preparation to archive for this package")
    })?;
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

fn check_cleanup_marker(dir: &Dir, owned_backup: bool) -> io::Result<()> {
    let name = "BACKUP-COMPLETE";
    if dir_entry_exists(dir, Path::new(name))? {
        if owned_backup {
            let mut marker = Vec::new();
            regular(dir, name)?
                .take(BACKUP_COMPLETE.len() as u64 + 1)
                .read_to_end(&mut marker)?;
            if marker == BACKUP_COMPLETE {
                return Ok(());
            }
        }
        return Err(invalid(
            "staging contains a retained backup; leaving it untouched",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum CleanupDir {
    Backup,
    StagedOriginals,
    OtherOriginals,
    Other,
}

impl Preparation {
    fn cleanup_child(&self, parent: CleanupDir, name: &str, child: &Dir) -> io::Result<CleanupDir> {
        let id = identity(child)?;
        let originals = self.originals.as_ref();
        match parent {
            CleanupDir::Backup if name == "originals" => {
                if originals.is_some_and(|o| o.id != id) {
                    return Err(invalid("staged originals directory replaced"));
                }
                return Ok(CleanupDir::StagedOriginals);
            }
            CleanupDir::Backup => return Err(invalid(format!("unexpected backup entry: {name}"))),
            CleanupDir::StagedOriginals => {
                if originals.and_then(|o| o.packages.get(name)) != Some(&id) {
                    return Err(invalid(format!(
                        "unverified staged copy originals/{name}; move it out of staging and retry Restore originals"
                    )));
                }
            }
            _ if id == self.backup_id
                || originals
                    .is_some_and(|o| o.id == id || o.packages.values().any(|p| p == &id)) =>
            {
                return Err(invalid("backup moved inside staging; leaving it untouched"));
            }
            CleanupDir::OtherOriginals
                if dir_entry_exists(child, Path::new("manifest.json"))?
                    || dir_entry_exists(child, Path::new("layout.json"))? =>
            {
                return Err(invalid(
                    "staging contains a possible retained backup in originals; leaving it untouched",
                ));
            }
            _ => {}
        }
        Ok(if name.eq_ignore_ascii_case("originals") {
            CleanupDir::OtherOriginals
        } else {
            CleanupDir::Other
        })
    }
}

fn walk_cleanup_tree(
    dir: &Dir,
    record: &Preparation,
    owned_backup: bool,
    remove: bool,
) -> io::Result<()> {
    // Reopen directories relative to held parents without crossing mounts or reparse points.
    // Use an explicit stack: a package can supply deeply nested virtual paths.
    check_cleanup_marker(dir, owned_backup)?;
    let root_kind = if owned_backup {
        CleanupDir::Backup
    } else {
        CleanupDir::Other
    };
    let mut stack = vec![(dir.try_clone()?, dir.entries()?, String::new(), root_kind)];
    while let Some((parent, entries, _, parent_kind)) = stack.last_mut() {
        if let Some(entry) = entries.next() {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| invalid("invalid staging filename"))?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                let child = directory(parent, &name)?;
                let kind = record.cleanup_child(*parent_kind, &name, &child)?;
                check_cleanup_marker(&child, false)?;
                let entries = child.entries()?;
                stack.push((child, entries, name, kind));
            } else if kind.is_file() {
                if matches!(parent_kind, CleanupDir::StagedOriginals)
                    || (matches!(parent_kind, CleanupDir::Backup) && name != "BACKUP-COMPLETE")
                {
                    return Err(invalid(format!("unexpected file in staged backup: {name}")));
                }
                drop(regular(parent, &name)?);
                if remove {
                    parent.remove_file(name)?;
                }
            } else {
                return Err(invalid("unexpected link or special file in staging"));
            }
        } else if let Some((dir, _, name, _)) = stack.pop() {
            drop(dir);
            if remove && let Some((parent, ..)) = stack.last() {
                parent.remove_dir(name)?;
            }
        }
    }
    Ok(())
}

// Older builds could prepare a common or expansion package on its own.
pub(super) fn has_single_source(state: &Dir, source: &Root) -> io::Result<bool> {
    for entry in state.entries()? {
        let name = PathBuf::from(entry?.file_name());
        if matches!(
            name.extension().and_then(|ext| ext.to_str()),
            Some("preparing" | "publishing" | "published" | "cleanup")
        ) {
            let record: Preparation = serde_json::from_reader(state.open(name)?)?;
            if record.sources == std::slice::from_ref(&source.existing) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(super) fn recover(
    state: &Dir,
    state_path: &Path,
    roots: &[Root],
    discovered: &[Root],
    check: &Check<'_>,
    protected: Option<&Guard<'_>>,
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
            if let Some(guard) = protected {
                let mut writes = vec![record.parent.clone(), state_path.to_owned()];
                if let Some(destination) = &record.destination {
                    writes.push(destination.path.clone());
                }
                let writable = inventory::writable_roots(&writes).map_err(local)?;
                guard.outside_library(&writable).map_err(local)?;
                // An existing destination is only verified. A pending rename checks
                // the destination against the full guard in prepare_writable_roots.
                guard.check_external_writes(&writable[..2])?;
            }
            if matches!(
                name.extension().and_then(|s| s.to_str()),
                Some("publishing" | "published")
            ) {
                context(
                    record.check_publication(
                        discovered,
                        name.extension()
                            .is_some_and(|ext| ext == "publishing")
                            .then_some((state, state_path)),
                        true,
                        protected,
                        check,
                    ),
                    &format!(
                        "Review previous replacement or preparation if verification fails. {} -> {}",
                        record.parent.join(&record.child).display(),
                        record
                            .destination
                            .as_ref()
                            .map(|d| d.path.display().to_string())
                            .unwrap_or_else(|| "destination not recorded".into())
                    ),
                )?;
            }
            context(
                record.cleanup(state, state_path, name, discovered, protected),
                &record.parent.join(&record.child).display().to_string(),
            )?;
            cleaned = true;
        }
    }
    Ok(cleaned)
}
