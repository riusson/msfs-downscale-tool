//! Discover add-on groups without walking into packages or following a directory view twice.
use super::*;
use crate::build::local;
use crate::inventory::{self, Root};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

#[derive(Debug, PartialEq, Eq)]
pub struct Collection {
    groups: BTreeMap<PathBuf, Vec<PathBuf>>,
    pub skipped: Vec<String>,
    sources: BTreeSet<PathBuf>,
    retained: BTreeMap<PathBuf, DirectoryId>,
    // Bind confirmation to directory identities as well as package contents.
    identities: BTreeMap<PathBuf, DirectoryId>,
}

#[cfg(unix)]
type DirectoryId = (u64, u64);
#[cfg(windows)]
type DirectoryId = (u64, [u8; 16]);

fn directory_id(path: &Path) -> io::Result<DirectoryId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(path)?;
        Ok((m.dev(), m.ino()))
    }
    #[cfg(windows)]
    {
        use crate::inventory::windows::{directory, identity};
        identity(&directory(path)?)
    }
}

fn held_id(root: &Root) -> io::Result<DirectoryId> {
    #[cfg(unix)]
    {
        use cap_tempfile::cap_std::fs::MetadataExt;
        let metadata = root.dir.dir_metadata()?;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(windows)]
    {
        inventory::windows::identity(&root.dir.try_clone()?.into_std_file())
    }
}

fn check_candidate(retained: &[Root], paths: &[PathBuf]) -> io::Result<()> {
    if !retained.is_empty() {
        let candidate = inventory::source_roots(paths).map_err(local)?;
        inventory::check_writes(retained, &candidate).map_err(|e| {
            io::Error::other(format!("cannot separate package from retained backup: {e}"))
        })?;
    }
    Ok(())
}

fn has_marker(path: &Path, name: &str) -> io::Result<bool> {
    entry_exists(&path.join(name))
}

fn entry_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

enum Reserved {
    Workspace,
    Completed,
    Originals,
}

fn private_workspace(name: &std::ffi::OsStr) -> bool {
    name.eq_ignore_ascii_case(".msfs-downscale-staging")
        || name.eq_ignore_ascii_case(".msfs-downscale-retained")
}

// A Community link can point directly inside a backup, bypassing its top directory.
fn reserved_ancestor(
    resolved: &Path,
    include_workspaces: bool,
) -> io::Result<Option<(PathBuf, Reserved)>> {
    #[cfg(target_os = "linux")]
    let ancestry = || {
        inventory::linux::Mounts::read()
            .and_then(|mounts| mounts.backup_ancestors(resolved))
            .map_err(local)
    };
    #[cfg(target_os = "linux")]
    let paths = ancestry()?;
    #[cfg(not(target_os = "linux"))]
    let paths = [resolved];
    let mut originals = BTreeSet::new();
    for path in &paths {
        for parent in path.ancestors() {
            let private = include_workspaces && parent.file_name().is_some_and(private_workspace);
            if has_marker(parent, "BACKUP-COMPLETE")? {
                return Ok(Some((parent.to_owned(), Reserved::Completed)));
            }
            if private {
                return Ok(Some((parent.to_owned(), Reserved::Workspace)));
            }
            if parent
                .file_name()
                .is_some_and(|s| s.eq_ignore_ascii_case("originals"))
            {
                originals.insert(parent);
            }
        }
    }
    // A markerless backup and an originals category containing package copies
    // have the same layout. Protect that subtree, without excluding its siblings.
    for parent in originals {
        for entry in fs::read_dir(parent)? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && (has_marker(&entry.path(), "manifest.json")?
                    || has_marker(&entry.path(), "layout.json")?)
            {
                return Ok(Some((parent.to_owned(), Reserved::Originals)));
            }
        }
    }
    // A bind stays readable if its backing directory moves during the marker lookup.
    #[cfg(target_os = "linux")]
    if paths.len() > 1 && ancestry()? != paths {
        return Err(io::Error::other(
            "bind mount ancestry changed during validation",
        ));
    }
    Ok(None)
}

pub(crate) fn check_output_destination(existing: &Path, missing: &Path) -> io::Result<()> {
    if let Some((reserved, _)) = reserved_ancestor(existing, true)? {
        return Err(io::Error::other(format!(
            "destination inside retained backup or private workspace {}",
            reserved.display()
        )));
    }
    if missing.iter().any(private_workspace) {
        return Err(io::Error::other(format!(
            "destination inside private workspace {}",
            existing.join(missing).display()
        )));
    }
    Ok(())
}

pub(crate) fn reject_backup_writes(writable: &[Root]) -> io::Result<()> {
    for root in writable {
        if let Some((parent, _)) = reserved_ancestor(&root.existing, false)? {
            return Err(io::Error::other(format!(
                "destination inside retained backup {}",
                parent.display()
            )));
        }
    }
    Ok(())
}

pub fn discover(library: &Path, cancelled: impl Fn() -> bool) -> io::Result<Collection> {
    discover_inner(library, None, cancelled)
}

pub fn discover_for_preview(
    library: &Selection,
    replace: bool,
    cancelled: impl Fn() -> bool,
) -> io::Result<Collection> {
    discover_inner(&library.source, replace.then_some(library.cap), cancelled)
}

struct Candidate {
    source: PathBuf,
    roots: Vec<PathBuf>,
    named: bool,
    writable: BTreeSet<DirectoryId>,
    skip_note: Option<String>,
}

fn discover_inner(
    library: &Path,
    _replacement_cap: Option<u32>,
    cancelled: impl Fn() -> bool,
) -> io::Result<Collection> {
    let mut found = Collection {
        groups: BTreeMap::new(),
        skipped: vec![],
        sources: BTreeSet::new(),
        retained: BTreeMap::new(),
        identities: BTreeMap::new(),
    };
    let mut pending = vec![library.to_owned()];
    let mut visited = BTreeSet::new();
    let mut candidates = Vec::new();
    let check = || {
        if cancelled() {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "discovery cancelled",
            ))
        } else {
            Ok(())
        }
    };
    while let Some(path) = pending.pop() {
        check()?;
        let mut inspect = || -> io::Result<_> {
            let actual = fs::canonicalize(&path)?;
            found.check_discovered_path(&actual)?;
            let manifest = has_marker(&path, "manifest.json")?;
            let layout = has_marker(&path, "layout.json")?;
            if manifest || layout {
                let identity = directory_id(&actual)?;
                found.sources.insert(actual.clone());
                found.identities.insert(actual.clone(), identity);
                found.identities.insert(path.clone(), identity);
            }
            if manifest && layout {
                let resolved = discover_packages(&path)
                    .map_err(local)?
                    .iter()
                    .map(fs::canonicalize)
                    .collect::<io::Result<Vec<_>>>()?;
                for root in &resolved {
                    if root != &actual {
                        found.check_discovered_path(root)?;
                    }
                    found.identities.insert(root.clone(), directory_id(root)?);
                }
                found.sources.extend(resolved.iter().cloned());
                #[cfg(target_os = "linux")]
                let writable = resolved
                    .iter()
                    .filter(|root| crate::build::replacement::has_writable_retention_parent(root))
                    .map(|root| found.identities[root])
                    .collect();
                #[cfg(not(target_os = "linux"))]
                let writable = BTreeSet::new();
                candidates.push(Candidate {
                    source: path.clone(),
                    roots: resolved,
                    named: path.file_name() == actual.file_name(),
                    writable,
                    skip_note: None,
                });
                return Ok(());
            }
            // Bind views of the same category can expose different packages below it.
            #[cfg(target_os = "linux")]
            let view = inventory::linux::directory_view(&actual).map_err(local)?;
            #[cfg(not(target_os = "linux"))]
            let view = directory_id(&actual)?;
            if !visited.insert(view) {
                return Err(io::Error::other(format!(
                    "already visited {} (duplicate or cycle)",
                    actual.display()
                )));
            }
            if manifest || layout {
                found.skipped.push(format!(
                    "{}: missing {}",
                    path.display(),
                    if layout {
                        "manifest.json"
                    } else {
                        "layout.json"
                    }
                ));
            }
            let mut dirs = Vec::new();
            for entry in fs::read_dir(&path)? {
                check()?;
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        found
                            .skipped
                            .push(format!("{}: directory entry: {error}", path.display()));
                        continue;
                    }
                };
                match fs::metadata(entry.path()) {
                    Ok(m) if m.is_dir() => dirs.push(entry.path()),
                    Ok(_) => (),
                    Err(error) => found
                        .skipped
                        .push(format!("{}: {error}", entry.path().display())),
                }
            }
            dirs.sort_unstable_by(|a, b| b.cmp(a));
            pending.extend(dirs);
            Ok(())
        };
        if let Err(error) = inspect() {
            check()?;
            if path == library {
                return Err(error);
            }
            found.skipped.push(format!("{}: {error}", path.display()));
        }
    }
    // Claim families first, then prefer views that can retain displaced files beside each package.
    candidates.sort_by_cached_key(|candidate| {
        (
            std::cmp::Reverse(candidate.roots.len()),
            candidate.writable.len() != candidate.roots.len(),
            !candidate.named,
            candidate.source.clone(),
        )
    });
    let retained = found.retained_roots()?;
    // Applying the nested-path check to every spelling also claims bind aliases.
    let mut views = BTreeMap::<DirectoryId, BTreeSet<PathBuf>>::new();
    for candidate in &candidates {
        for root in &candidate.roots {
            views
                .entry(found.identities[root])
                .or_default()
                .insert(root.clone());
        }
    }
    let mut claimed = BTreeSet::<&PathBuf>::new();
    let mut groups = BTreeMap::<Vec<DirectoryId>, Vec<Candidate>>::new();
    for candidate in candidates {
        check()?;
        if let Err(error) = check_candidate(&retained, &candidate.roots) {
            found
                .skipped
                .push(format!("{}: {error}", candidate.source.display()));
            continue;
        }
        let members: Vec<_> = candidate
            .roots
            .iter()
            .map(|root| found.identities[root])
            .collect();
        if let Some(group) = groups.get_mut(&members) {
            group.push(candidate);
            continue;
        }
        let spellings = members.iter().flat_map(|id| &views[id]);
        if spellings.clone().any(|r| {
            claimed
                .iter()
                .any(|other| other.starts_with(r) || r.starts_with(other))
        }) {
            found.skipped.push(duplicate(&candidate.source));
        } else {
            claimed.extend(spellings);
            groups.insert(members, vec![candidate]);
        }
    }
    for mut views in groups.into_values() {
        check()?;
        views.sort_by_key(|view| std::cmp::Reverse(view.writable.len()));
        #[cfg(target_os = "linux")]
        if let Some(cap) = _replacement_cap
            && views
                .iter()
                .any(|view| !view.writable.is_subset(&views[0].writable))
        {
            // Only incomparable mount views need a cap-aware plan; their nested mounts can differ.
            for index in 0..views.len() {
                check()?;
                let fits = crate::build::replacement::covers_affected_members(
                    &views[index].source,
                    cap,
                    &cancelled,
                );
                check()?;
                match fits {
                    Ok(true) => {
                        views.swap(0, index);
                        break;
                    }
                    Ok(false) => (),
                    Err(error) => {
                        views[index].skip_note =
                            Some(format!("{}; {error}", duplicate(&views[index].source)));
                    }
                }
            }
        }
        let selected = views.swap_remove(0);
        found.groups.insert(selected.source, selected.roots);
        found.skipped.extend(
            views
                .into_iter()
                .map(|view| view.skip_note.unwrap_or_else(|| duplicate(&view.source))),
        );
    }
    found.skipped.sort();
    Ok(found)
}

impl Collection {
    fn check_discovered_path(&mut self, resolved: &Path) -> io::Result<()> {
        if let Some((reserved, reason)) = reserved_ancestor(resolved, true)? {
            if matches!(reason, Reserved::Completed | Reserved::Originals) {
                self.retained
                    .insert(reserved.clone(), directory_id(&reserved)?);
            }
            if matches!(reason, Reserved::Originals) {
                return Err(io::Error::other(format!(
                    "possible retained backup: {} contains an originals package layout; if this is a user category, rename it before scanning",
                    reserved.display()
                )));
            }
            return Err(io::Error::other(format!(
                "inside backup or private workspace {}",
                reserved.display()
            )));
        }
        Ok(())
    }

    pub fn selections(&self, library: &Selection) -> Vec<Selection> {
        self.groups
            .keys()
            .map(|source| {
                let name = source.file_name().unwrap_or_default().to_string_lossy();
                // Equal names in different categories need distinct, stable destinations.
                let relative = source.strip_prefix(&library.source).unwrap_or(source);
                let key = format!(
                    "{:x}",
                    Sha256::digest(relative.as_os_str().as_encoded_bytes())
                );
                let suffix = format!("-{}-{}", library.cap, &key[..16]);
                let prefix = &name[..name.floor_char_boundary(255 - suffix.len())];
                Selection {
                    source: source.clone(),
                    output: library.output.join(format!("{prefix}{suffix}")),
                    cap: library.cap,
                }
            })
            .collect()
    }

    fn retained_roots(&self) -> io::Result<Vec<Root>> {
        self.retained
            .iter()
            .map(|(path, id)| {
                let root = Root::open(path, false).map_err(local)?;
                if held_id(&root)? != *id {
                    return Err(io::Error::other("retained backup changed; preview again"));
                }
                Ok(root)
            })
            .collect()
    }

    fn protected_sources(&self, writable: &[Root]) -> io::Result<Vec<Root>> {
        let mut by_directory = BTreeMap::<_, Vec<Root>>::new();
        for path in self
            .sources
            .iter()
            .filter(|p| !p.ancestors().skip(1).any(|a| self.sources.contains(a)))
        {
            let root = Root::open(path, false).map_err(local)?;
            let id = held_id(&root)?;
            if self.identities.get(path) != Some(&id) {
                return Err(io::Error::other("source folder changed; preview again"));
            }
            by_directory.entry(id).or_default().push(root);
        }
        let (single, aliased): (Vec<_>, Vec<_>) = by_directory
            .into_values()
            .partition(|views| views.len() == 1);
        let mut protected: Vec<_> = single.into_iter().flatten().collect();
        inventory::check_root_pairs(&protected, writable).map_err(local)?;
        for views in aliased {
            // Bind views can expose different nested mounts. Check every view against
            // writes and all distinct sources, then keep its handle for later checks.
            for view in &views {
                inventory::check_writes(&protected, std::slice::from_ref(view)).map_err(local)?;
            }
            inventory::check_writes(&views, writable).map_err(local)?;
            protected.extend(views);
        }
        let retained = self.retained_roots()?;
        if !retained.is_empty() {
            for paths in self.groups.values() {
                check_candidate(&retained, paths)?;
            }
            inventory::check_writes(&retained, writable).map_err(local)?;
            protected.extend(retained);
        }
        Ok(protected)
    }

    pub fn guard(&self, library: &Selection) -> io::Result<Guard<'_>> {
        let logs = crate::build::log_directory()?;
        let writes = [
            library.output.clone(),
            logs.with_file_name("replacements"),
            logs,
        ];
        let library_root = Root::open(&library.source, false).map_err(local)?;
        let writable = inventory::writable_roots(&writes).map_err(local)?;
        inventory::check_writes(std::slice::from_ref(&library_root), &writable).map_err(local)?;
        for root in &writable {
            check_output_destination(&root.existing, &root.missing)?;
        }
        let protected = self.protected_sources(&writable)?;
        Ok(Guard {
            collection: self,
            library_root,
            protected,
        })
    }

    pub(crate) fn check_group(&self, selection: &Selection) -> io::Result<()> {
        let current = selection
            .sources()?
            .iter()
            .map(fs::canonicalize)
            .collect::<io::Result<Vec<_>>>()?;
        if self.groups.get(&selection.source) != Some(&current) {
            return Err(io::Error::other(
                "package links or related packages changed; preview again",
            ));
        }
        for root in current {
            if let Some((reserved, _)) = reserved_ancestor(&root, true)? {
                return Err(io::Error::other(format!(
                    "package inside backup or private workspace {}",
                    reserved.display()
                )));
            }
            if self.identities.get(&root) != Some(&directory_id(&root)?) {
                return Err(io::Error::other(
                    "package folder was replaced; preview again",
                ));
            }
        }
        Ok(())
    }
}

fn duplicate(source: &Path) -> String {
    format!(
        "{}: duplicate, nested, or already included by related package discovery",
        source.display()
    )
}

/// Hold resolved source directories throughout a preview or a confirmed run.
pub struct Guard<'a> {
    pub(crate) collection: &'a Collection,
    library_root: Root,
    pub(crate) protected: Vec<Root>,
}

impl Guard<'_> {
    pub(crate) fn outside_library(&self, writable: &[Root]) -> inventory::Result<()> {
        inventory::check_writes(std::slice::from_ref(&self.library_root), writable)
    }

    pub(crate) fn check_external_writes(&self, writable: &[Root]) -> io::Result<()> {
        self.outside_library(writable).map_err(local)?;
        reject_backup_writes(writable)?;
        inventory::check_writes(&self.protected, writable).map_err(local)
    }

    pub fn build(
        &self,
        selection: &Selection,
        reviewed: &str,
        checkpoint: impl Fn(crate::build::BuildPhase) -> bool,
    ) -> io::Result<BuildReport> {
        self.collection.check_group(selection)?;
        crate::build::build_in_collection(
            &selection.sources()?,
            self,
            (selection.cap, reviewed),
            &selection.output,
            &selection.output.with_file_name(".msfs-downscale-staging"),
            checkpoint,
        )
    }

    /// Cache shared directory checks only for the read-only preview. Building
    /// and replacing validate the actual writable handles against all sources.
    pub fn preview_paths(&self, replace: bool) -> impl FnMut(&Selection) -> io::Result<()> {
        let mut directories = BTreeMap::new();
        let mut check = move |path: PathBuf, external: bool| {
            directories
                .entry((path, external))
                .or_insert_with_key(|(path, external)| {
                    let result = || -> io::Result<()> {
                        let root = Root::open(path, true).map_err(local)?;
                        let writable = std::slice::from_ref(&root);
                        if *external {
                            return self.check_external_writes(writable);
                        }
                        reject_backup_writes(writable)?;
                        inventory::check_writes(&self.protected, writable).map_err(local)
                    };
                    result().map_err(|error| error.to_string())
                })
                .clone()
                .map_err(io::Error::other)
        };
        move |selection| {
            self.collection.check_group(selection)?;
            // The common output parent was checked by Collection::guard; only
            // an existing destination can redirect its last component.
            if entry_exists(&selection.output)? {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("output already exists: {}", selection.output.display()),
                ));
            }
            check(
                selection.output.with_file_name(".msfs-downscale-staging"),
                true,
            )?;
            if replace {
                crate::build::replacement::check_collection_paths(
                    selection,
                    &self.collection.groups[&selection.source],
                    &mut |retention| check(retention, false),
                )?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic_package::Fixture;

    #[test]
    fn long_package_names_leave_space_for_the_stable_suffix() {
        let fixture = Fixture::new();
        let library = Selection {
            source: fixture.0.join("library"),
            output: fixture.0.join("output"),
            cap: 2048,
        };
        let stem = "é".repeat(125);
        for id in ["a", "b"] {
            fixture.package(&format!("library/{stem}{id}"), &[]);
        }
        let groups = discover(&library.source, || false)
            .unwrap()
            .selections(&library);
        assert_eq!(groups.len(), 2);
        assert_ne!(groups[0].output, groups[1].output);
        for group in groups {
            fs::create_dir_all(group.output).unwrap();
        }
    }

    #[test]
    fn a_discovered_family_claims_its_members_once_and_binds_the_preview_to_them() {
        let fixture = Fixture::new();
        let library = fixture.0.join("library");
        let base = fixture.package("library/category/fnx-aircraft-320", &[]);
        let common = fixture.package("library/category/fnx-aircraft-a32x-common", &[]);
        fixture.package("library/category/fnx-aircraft-319-321", &[]);
        fixture.package("library/category/fnx-aircraft-320/nested", &[]);
        let found = discover(&library, || false).unwrap();
        let selection = Selection {
            source: base.clone(),
            output: fixture.0.join("out"),
            cap: 2048,
        };
        assert_eq!(found.groups.len(), 1);
        assert_eq!(found.groups[&base].len(), 3);
        assert_eq!(found.skipped.len(), 2);
        found.check_group(&selection).unwrap();
        fs::rename(&common, library.join("old-common")).unwrap();
        fixture.package("library/category/fnx-aircraft-a32x-common", &[]);
        assert!(found.check_group(&selection).is_err());
        assert_eq!(
            discover(&library, || true).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
    }
}
