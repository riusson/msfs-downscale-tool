//! Confirmed, recoverable installed-file replacement. Overlay builds never enter here.
//!
//! Here [`Selection::output`] names the backup destination. The review binds it
//! to the selected package roots and their contents. Apply holds the per-user
//! operation lock, publishes verified full-folder backups and records the
//! transaction before swapping installed files. In a collection the backup
//! check covers every reviewed group before the first installed write.
mod files;
mod retire;
use retire::OptionalMember;
pub use retire::{Retirement, retire_previous, review_retirement};
mod staging;
mod swap;
#[cfg(test)]
mod tests;
use super::*;
use crate::workflow::Selection;
use files::{Content, Tree, copy_hash, directory, ensure_tree, identity, regular, sync_dir, tree};
use std::time::SystemTime;

type Check<'a> = dyn Fn() -> io::Result<()> + 'a;

const BACKUP_COMPLETE: &[u8] = b"All original package folders verified.\n";

#[cfg(target_os = "linux")]
pub(crate) fn has_writable_retention_parent(package: &Path) -> bool {
    Dir::open_ambient_dir(package, cap_tempfile::ambient_authority())
        .and_then(|dir| swap::writable_retention_parent(&dir, package))
        .is_ok()
}

pub struct ReplacementPreview {
    pub id: String,
    pub rows: Vec<String>,
    pub blockers: Vec<String>,
    pub packages: Vec<String>,
    pub backup_bytes: u64,
    pub staging_bytes: u64,
    pub converter_bytes: u64,
    pub retention: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Package {
    root: PathBuf,
    identity: String,
    originals: Tree,
    writes: BTreeMap<String, Target>,
}

#[derive(Serialize, Deserialize)]
struct Target {
    applied: Content,
    modified: SystemTime,
}

#[derive(Serialize, Deserialize)]
struct Transaction {
    backup: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backup_identity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    optional_member: Option<OptionalMember>,
    packages: BTreeMap<String, Package>,
}

impl Transaction {
    fn check_locations(&self, roots: &[Root]) -> io::Result<()> {
        for root in roots {
            root.check_location().map_err(local)?;
            #[cfg(target_os = "linux")]
            if self.packages.contains_key(source_id(root).map_err(local)?) {
                swap::writable_retention_parent(&root.dir, &root.existing)?;
            }
        }
        Ok(())
    }
}

fn state_path() -> io::Result<PathBuf> {
    Ok(log_directory()?.with_file_name("replacements"))
}

fn context<T>(result: io::Result<T>, path: &str) -> io::Result<T> {
    result.map_err(|e| io::Error::new(e.kind(), format!("{path}: {e}")))
}

fn checked(cancelled: &impl Fn() -> bool) -> impl Fn() -> io::Result<()> {
    || {
        if cancelled() {
            Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"))
        } else {
            Ok(())
        }
    }
}

fn read_json(root: &Root, path: &str, expected: &SourceFile) -> io::Result<serde_json::Value> {
    let mut bytes = Vec::new();
    root.source_file(path)
        .map_err(local)?
        .take(expected.size.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != expected.size
        || format!("{:x}", Sha256::digest(&bytes)) != expected.sha256
    {
        return Err(invalid(format!("{path}: changed since inventory")));
    }
    Ok(serde_json::from_slice(
        bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
    )?)
}

struct Review {
    preview: ReplacementPreview,
    plan: Plan,
    inventory: Inventory,
    transaction: Transaction,
}

fn review(
    roots: &[Root],
    backup: &Path,
    cap: u32,
    check: &Check<'_>,
    observe_dds: impl FnMut(&str, &str, crate::models::Dimensions),
) -> io::Result<Review> {
    let (plan, inventory) = crate::planning::snapshot(
        roots,
        cap,
        |path, _| check().map_err(|_| InventoryError::at("preview cancelled", path)),
        false,
        observe_dds,
    )
    .map_err(|e| invalid(e.local_detail()))?;
    let mut transaction = Transaction {
        backup: backup.to_owned(),
        backup_identity: None,
        optional_member: OptionalMember::record(roots)?,
        packages: BTreeMap::new(),
    };
    let mut preview = ReplacementPreview {
        id: String::new(),
        rows: vec![],
        blockers: vec![],
        packages: vec![],
        backup_bytes: 0,
        staging_bytes: 0,
        converter_bytes: 0,
        retention: Vec::new(),
    };
    let mut target_roots = Vec::new();
    for root in roots {
        let id = source_id(root).map_err(local)?;
        let check_target = |path: &str| {
            context(
                root.source_file(path)
                    .map_err(local)
                    .and_then(|f| files::single_link(&f)),
                &format!("{id}/{path}"),
            )
        };
        target_roots.push((&root.spelling, &root.existing, identity(&root.dir)?));
        let mut affected = false;
        for (path, row) in &plan.packages[id] {
            if row.action == TextureAction::Blocked {
                preview
                    .blockers
                    .push(format!("{id}/{path}: {}", row.reason));
            }
            if !row.action.writes_texture() {
                continue;
            }
            affected = true;
            check_target(path)?;
            preview
                .rows
                .push(format!("Replace {id}/{path} — {}", row.reason));
            if let Some(sidecar) = &inventory.packages[id].files[path].sidecar {
                preview.rows.push(format!("Preserve {id}/{sidecar}"));
            }
        }
        if !affected {
            continue;
        }
        #[cfg(target_os = "linux")]
        {
            swap::retention_parent(root)?;
            platform::check_writable_ancestry(&root.existing, &root.dir)?;
        }
        preview.packages.push(id.to_owned());
        check_target("layout.json")?;
        preview.rows.push(format!("Update {id}/layout.json"));
        let manifest = read_json(
            root,
            "manifest.json",
            &inventory.packages[id].files["manifest.json"],
        )?;
        if manifest.get("total_package_size").is_some() {
            check_target("manifest.json")?;
            preview
                .rows
                .push(format!("Update {id}/manifest.json (package size)"));
        }
        let originals = tree(&root.dir, None, check)?;
        let by_name: BTreeMap<_, _> = originals
            .iter()
            .map(|(path, entry)| (inventory::folded(path), entry.as_ref()))
            .collect();
        let info = &inventory.packages[id];
        for (path, file) in &info.files {
            if !matches!(by_name.get(&inventory::folded(path)), Some(Some(f)) if f.size == file.size && f.hash == file.sha256)
            {
                return Err(invalid(format!(
                    "{id}/{path}: changed during full-folder scan"
                )));
            }
        }
        if info
            .missing
            .iter()
            .any(|p| by_name.contains_key(&inventory::folded(p)))
        {
            return Err(invalid(format!(
                "{id}: missing layout entry appeared during scan"
            )));
        }
        preview.backup_bytes = originals
            .values()
            .flatten()
            .fold(preview.backup_bytes, |total, f| {
                total.saturating_add(f.size)
            });
        transaction.packages.insert(
            id.to_owned(),
            Package {
                root: root.existing.clone(),
                identity: identity(&root.dir)?,
                originals,
                writes: BTreeMap::new(),
            },
        );
    }
    if preview.packages.is_empty() && preview.blockers.is_empty() {
        preview
            .blockers
            .push("No textures need replacement.".into());
    }
    if preview.blockers.is_empty() {
        (preview.staging_bytes, preview.converter_bytes) = required_space(&plan, &inventory)?;
        for id in &preview.packages {
            preview.staging_bytes = preview
                .staging_bytes
                .saturating_add(inventory.packages[id].files["layout.json"].size);
            #[cfg(target_os = "linux")]
            {
                let info = &inventory.packages[id];
                let size = plan.packages[id]
                    .iter()
                    .filter(|(_, row)| row.action.writes_texture())
                    .fold(
                        info.files["layout.json"]
                            .size
                            .saturating_add(info.files["manifest.json"].size),
                        |sum, (path, _)| sum.saturating_add(info.files[path].size),
                    );
                let root = &transaction.packages[id].root;
                preview.retention.push(format!("{id}: keep up to {size} displaced bytes on apply in {}. Restore also retains the displaced files. Remove manually only after all writers close.", swap::retention_path(root).display()));
            }
        }
        if preview.converter_bytes > 0
            && let Err(e) = converter_formats(None)
        {
            preview.blockers.push(e.to_string());
        }
    }
    let mut hash = Sha256::new();
    serde_json::to_writer(
        &mut hash,
        &("replace-v1", target_roots, &plan, &transaction),
    )?;
    preview.id = format!("{:x}", hash.finalize());
    Ok(Review {
        preview,
        plan,
        inventory,
        transaction,
    })
}

fn paths(selection: &Selection, state: &Path) -> io::Result<(Vec<Root>, [Root; 3])> {
    paths_with_protected_sources(selection, state, None)
}

fn paths_with_protected_sources(
    selection: &Selection,
    state: &Path,
    protected: Option<&Guard<'_>>,
) -> io::Result<(Vec<Root>, [Root; 3])> {
    let roots = inventory::source_roots(&selection.sources()?).map_err(local)?;
    let writable = replacement_writable_roots(&roots, selection, state, protected)?;
    Ok((roots, writable))
}

fn check_backup_destination(path: &Path) -> io::Result<()> {
    let output = Root::open(path, true).map_err(local)?;
    crate::workflow::collection::check_output_destination(&output.existing, &output.missing)
}

fn replacement_writable_roots(
    roots: &[Root],
    selection: &Selection,
    state: &Path,
    protected: Option<&Guard<'_>>,
) -> io::Result<[Root; 3]> {
    let work = selection.output.with_file_name(".msfs-downscale-staging");
    let writable = prepare_writable_roots(roots, &selection.output, &work, state, protected)?;
    check_backup_destination(&selection.output)?;
    #[cfg(target_os = "linux")]
    validate_retention(
        roots,
        &[selection.output.clone(), work, state.to_owned()],
        protected,
    )?;
    if writable[2].missing.as_os_str().is_empty() {
        protect_backups(
            &writable[2].dir,
            &replacement_paths(roots, selection),
            roots,
        )?;
    }
    if protected.is_none() {
        crate::workflow::collection::reject_backup_writes(&writable)?;
    }
    Ok(writable)
}

#[cfg(target_os = "linux")]
fn validate_retention(
    roots: &[Root],
    other: &[PathBuf],
    protected: Option<&Guard<'_>>,
) -> io::Result<()> {
    let writable = inventory::writable_roots(other).map_err(local)?;
    let retention = inventory::writable_roots(&retention_paths(roots)).map_err(local)?;
    inventory::check_disjoint(roots, &writable).map_err(local)?;
    inventory::check_retention_writes(roots, &writable, &retention).map_err(local)?;
    if let Some(guard) = protected {
        inventory::check_retention_writes(&guard.protected, &writable, &retention)
            .map_err(local)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn retention_paths(roots: &[Root]) -> Vec<PathBuf> {
    let mut paths: Vec<_> = roots
        .iter()
        .map(|r| swap::retention_path(&r.existing))
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

fn replacement_paths(roots: &[Root], selection: &Selection) -> Vec<PathBuf> {
    let mut paths: Vec<_> = roots.iter().map(|r| r.spelling.clone()).collect();
    paths.extend([
        selection.output.clone(),
        selection.output.with_file_name(".msfs-downscale-staging"),
    ]);
    paths
}
pub fn preview(
    selection: &Selection,
    cancelled: impl Fn() -> bool,
) -> io::Result<ReplacementPreview> {
    Ok(preview_with_plan(selection, cancelled, |_, _, _| {})?.0)
}

pub fn preview_with_plan(
    selection: &Selection,
    cancelled: impl Fn() -> bool,
    observe_dds: impl FnMut(&str, &str, crate::models::Dimensions),
) -> io::Result<(ReplacementPreview, Plan, Inventory)> {
    let (roots, [parent, _, _]) = paths(selection, &state_path()?)?;
    let backup = parent.existing.join(parent.missing).join(
        selection
            .output
            .file_name()
            .ok_or_else(|| invalid("missing backup name"))?,
    );
    let review = review(
        &roots,
        &backup,
        selection.cap,
        &checked(&cancelled),
        observe_dds,
    )?;
    Ok((review.preview, review.plan, review.inventory))
}

// Each user's active records and OS lock live outside the selectable backup.
// A backup, or a JSON document supplied alongside one, is never write authority.
fn lock(state: &Dir, shared: bool) -> io::Result<File> {
    let file = state
        .open_with(
            "lock",
            OpenOptions::new().read(true).write(true).create(true),
        )?
        .into_std();
    (if shared {
        file.try_lock_shared()
    } else {
        file.try_lock()
    })
    .map_err(|e| invalid(format!("another replacement or restore is running: {e}")))?;
    Ok(file)
}

fn protect_backups(state: &Dir, writes: &[PathBuf], _packages: &[Root]) -> io::Result<()> {
    #[derive(Deserialize)]
    struct Backup {
        backup: PathBuf,
    }
    for entry in state.entries()? {
        let name = entry?.file_name();
        if Path::new(&name).extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let record: Backup = serde_json::from_reader(io::BufReader::new(state.open(name)?))?;
        let mut writable = inventory::writable_roots(writes).map_err(local)?;
        writable.push(Root::open(&record.backup, true).map_err(local)?);
        #[cfg(target_os = "linux")]
        let result = inventory::check_retention_writes(
            &[],
            &writable,
            &inventory::writable_roots(&retention_paths(_packages)).map_err(local)?,
        );
        #[cfg(not(target_os = "linux"))]
        let result = inventory::check_root_pairs(&[], &writable);
        result.map_err(|e| {
            invalid(format!(
                "protect active backup {}: {}",
                record.backup.display(),
                e.local_detail()
            ))
        })?;
    }
    Ok(())
}

pub(super) fn guard_overlay(
    sources: &[Root],
    writes: &[PathBuf],
    building: bool,
    collection: Option<&Guard<'_>>,
) -> io::Result<Option<File>> {
    let mut writable = vec![Root::open(&state_path()?, true).map_err(local)?];
    writable.extend(inventory::writable_roots(writes).map_err(local)?);
    if let Some(guard) = collection {
        guard.check_external_writes(&writable)?;
    } else {
        inventory::check_writes(sources, &writable).map_err(local)?;
    }
    let state = &writable[0];
    #[cfg(target_os = "linux")]
    platform::check_writable_ancestry(&state.existing, &state.dir)?;
    if building {
        let dir = if collection.is_some() {
            materialize_unmarked(state)?
        } else {
            materialize(state)?
        };
        let guard = lock(&dir, true)?;
        protect_backups(&dir, writes, &[])?;
        Ok(Some(guard))
    } else {
        if state.missing.as_os_str().is_empty() {
            protect_backups(&state.dir, writes, &[])?;
        }
        Ok(None)
    }
}
fn active(state: &Dir, roots: &[Root]) -> io::Result<Option<(String, Transaction)>> {
    let mut found = None;
    for item in state.entries()? {
        let name = item?.file_name();
        let Some(name) = name.to_str().filter(|n| n.ends_with(".json")) else {
            continue;
        };
        let record: Transaction = serde_json::from_reader(io::BufReader::new(state.open(name)?))?;
        let mut overlaps = false;
        for package in record.packages.values() {
            for root in roots {
                overlaps |=
                    package.root == root.existing || package.identity == identity(&root.dir)?;
            }
        }
        if let Some(optional) = &record.optional_member {
            overlaps |= optional.matches_family(roots)?;
        }
        if overlaps && found.replace((name.to_owned(), record)).is_some() {
            return Err(invalid(
                "multiple active replacements; select the original package set",
            ));
        }
    }
    Ok(found)
}

fn write_record(state: &Dir, name: &str, record: &impl Serialize) -> io::Result<()> {
    let mut tmp = cap_tempfile::TempFile::new(state)?;
    serde_json::to_writer(&mut tmp, record)?;
    tmp.as_file().sync_all()?;
    tmp.replace(name)?;
    sync_dir(state)
}

// A preflight Root can refer to an ancestor if this directory did not exist yet.
fn check_unmarked_directory(dir: &Dir, path: &Path) -> io::Result<()> {
    let current = Root::open(path, true).map_err(local)?;
    platform::check_directory(dir, &current)?;
    crate::workflow::collection::reject_backup_writes(std::slice::from_ref(&current))
}

fn materialize_unmarked(root: &Root) -> io::Result<Dir> {
    // Part of the formerly missing path may now exist inside a retained backup.
    let current = Root::open(&root.spelling, true).map_err(local)?;
    crate::workflow::collection::reject_backup_writes(std::slice::from_ref(&current))?;
    let dir = materialize(root)?;
    check_unmarked_directory(&dir, &root.spelling)?;
    Ok(dir)
}

pub fn apply(
    selection: &Selection,
    reviewed: &str,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(&'static str),
) -> io::Result<()> {
    apply_with_progress(selection, reviewed, cancelled, |phase, writes| {
        if writes.is_none() {
            progress(phase);
        }
    })
}

pub fn apply_with_progress(
    selection: &Selection,
    reviewed: &str,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(&'static str, Option<Progress>),
) -> io::Result<()> {
    apply_with_state(
        selection,
        reviewed,
        cancelled,
        progress,
        &state_path()?,
        platform::available,
    )
}

fn apply_with_state(
    selection: &Selection,
    reviewed: &str,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(&'static str, Option<Progress>),
    state_path: &Path,
    available: impl Fn(&Dir) -> io::Result<u64>,
) -> io::Result<()> {
    let check = checked(&cancelled);
    let (roots, writable) = paths(selection, state_path)?;
    let state = materialize_unmarked(&writable[2])?;
    let _lock = lock(&state, false)?;
    let prepared = prepare(
        (selection, reviewed),
        (roots, writable),
        &check,
        &progress,
        (state_path, &state),
        available,
        None,
    )?;
    prepared.finish(&state, &check, &|phase| progress(phase, None), &|_| Ok(()))
}

struct Prepared {
    roots: Vec<Root>,
    backup: Dir,
    stage: Dir,
    transaction: Transaction,
    record_name: String,
    cleanup: staging::Cleanup,
}

impl Prepared {
    fn check_originals(&self, check: &Check<'_>) -> io::Result<()> {
        self.transaction.check_locations(&self.roots)?;
        for (id, pkg) in &self.transaction.packages {
            let root = installed_root(&self.roots, id, pkg)?;
            context(ensure_tree(&root.dir, &pkg.originals, None, check), id)?;
        }
        Ok(())
    }

    fn finish(
        self,
        state: &Dir,
        check: &Check<'_>,
        progress: &dyn Fn(&'static str),
        check_collection: &dyn Fn(&Prepared) -> io::Result<()>,
    ) -> io::Result<()> {
        progress("Checking the published backup and installed targets…");
        let result = install(
            &self.roots,
            &self.transaction,
            &self.backup,
            Some(Installation {
                stage: &self.stage,
                progress,
                before_activation: &|| {
                    check_collection(&self)?;
                    self.cleanup.verify_published(&self.roots, check)
                },
            }),
            check,
            (state, &self.cleanup.state_path),
            &self.record_name,
        );
        let installed = result.is_ok();
        drop(self.stage);
        self.cleanup
            .finish(result, state, &self.roots)
            .map_err(|error| {
                if installed {
                    io::Error::new(
                        error.kind(),
                        format!("installed replacement completed; {error}"),
                    )
                } else {
                    error
                }
            })
    }

    fn discard(self, state: &Dir, result: io::Result<()>) -> io::Result<()> {
        drop(self.stage);
        self.cleanup.finish(result, state, &self.roots)
    }
}

pub(crate) fn check_collection_paths(
    selection: &Selection,
    _resolved: &[PathBuf],
    _check_directory: &mut impl FnMut(PathBuf) -> io::Result<()>,
) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    for path in _resolved {
        _check_directory(swap::retention_path(path))?;
    }
    let state = Root::open(&state_path()?, true).map_err(local)?;
    if state.missing.as_os_str().is_empty() {
        let roots = inventory::source_roots(&selection.sources()?).map_err(local)?;
        if active(&state.dir, &roots)?.is_some() {
            return Err(invalid(
                "restore the existing replacement before starting another",
            ));
        }
    }
    Ok(())
}

fn check_group_writes(
    guard: &Guard<'_>,
    _roots: &[Root],
    selection: &Selection,
    state: &Path,
) -> io::Result<()> {
    let external = [
        selection.output.clone(),
        selection.output.with_file_name(".msfs-downscale-staging"),
        state.to_owned(),
    ];
    let writable = inventory::writable_roots(&external).map_err(local)?;
    guard.outside_library(&writable).map_err(local)?;
    // At activation the first path is the group's own published backup.
    // Its identity and contents are checked separately before installation.
    crate::workflow::collection::reject_backup_writes(&writable[1..])?;
    #[cfg(target_os = "linux")]
    {
        // Retention deliberately lives beside the installed package.
        let retention = inventory::writable_roots(&retention_paths(_roots)).map_err(local)?;
        crate::workflow::collection::reject_backup_writes(&retention)?;
        inventory::check_retention_writes(&guard.protected, &writable, &retention).map_err(local)
    }
    #[cfg(not(target_os = "linux"))]
    inventory::check_writes(&guard.protected, &writable).map_err(local)
}

/// Prepare independent restore records under one lock. The first install's
/// pre-write checkpoint also verifies every other group's published backup.
pub fn apply_collection(
    guard: &crate::workflow::collection::Guard<'_>,
    jobs: &[(Selection, String)],
    cancelled: impl Fn() -> bool,
    progress: impl Fn(usize, &str),
) -> io::Result<Vec<String>> {
    apply_collection_with_progress(guard, jobs, cancelled, |i, phase, writes| {
        if writes.is_none() {
            progress(i, phase);
        }
    })
}

pub fn apply_collection_with_progress(
    guard: &crate::workflow::collection::Guard<'_>,
    jobs: &[(Selection, String)],
    cancelled: impl Fn() -> bool,
    progress: impl Fn(usize, &str, Option<Progress>),
) -> io::Result<Vec<String>> {
    let check = checked(&cancelled);
    check()?;
    let state_path = state_path()?;
    let state_root = Root::open(&state_path, true).map_err(local)?;
    guard.check_external_writes(std::slice::from_ref(&state_root))?;
    #[cfg(target_os = "linux")]
    platform::check_writable_ancestry(&state_root.existing, &state_root.dir)?;
    check()?;
    let state = materialize_unmarked(&state_root)?;
    let _lock = lock(&state, false)?;
    let mut pending = std::collections::VecDeque::new();
    let mut reports = vec![None; jobs.len()];
    let failed = |error: &io::Error| {
        format!(
            "{} — {error}",
            if cancelled() { "Cancelled" } else { "Failed" }
        )
    };
    let stop_reason = || {
        if cancelled() {
            "Cancelled"
        } else {
            "Skipped — another group failed"
        }
    };
    let mut stopped = None;
    for (i, (selection, id)) in jobs.iter().enumerate() {
        let result = check()
            .and_then(|_| guard.collection.check_group(selection))
            .and_then(|_| {
                let held = paths_with_protected_sources(selection, &state_path, Some(guard))?;
                prepare(
                    (selection, id),
                    held,
                    &check,
                    &|msg, writes| progress(i, msg, writes),
                    (&state_path, &state),
                    platform::available,
                    Some(guard),
                )
            });
        match result {
            Ok(group) => pending.push_back((i, group)),
            Err(error) => {
                reports[i] = Some(failed(&error));
                stopped = Some(stop_reason());
                break;
            }
        }
    }
    // Keep handles to every published backup until the first pre-write check.
    while let Some((i, group)) = pending.pop_front() {
        if cancelled() {
            stopped.get_or_insert("Cancelled");
        }
        let (selection, _) = &jobs[i];
        if let Some(reason) = stopped {
            let report = reports[i].get_or_insert_with(|| reason.to_string());
            if let Err(error) = group.discard(&state, Ok(())) {
                report.push_str(&format!("; {error}"));
            }
            report.push_str(&format!(
                "; backup destination: {}",
                selection.output.display()
            ));
            continue;
        }
        let barrier_failure = std::cell::Cell::new(None);
        let result = {
            let ready = guard.collection.check_group(selection);
            let barrier = |current: &Prepared| {
                if i == 0 {
                    for (n, later) in &pending {
                        progress(
                            *n,
                            "Verifying published full-folder backup before batch installation…",
                            None,
                        );
                        guard
                            .collection
                            .check_group(&jobs[*n].0)
                            .and_then(|_| later.check_originals(&check))
                            .and_then(|_| later.cleanup.verify_published(&later.roots, &check))
                            .map_err(|error| {
                                barrier_failure.set(Some((*n, failed(&error))));
                                io::Error::new(
                                    error.kind(),
                                    "another group did not pass the backup check",
                                )
                            })?;
                    }
                }
                guard.collection.check_group(selection)?;
                platform::check_directory(&state, &state_root)?;
                check_group_writes(guard, &current.roots, selection, &state_path)?;
                current.check_originals(&check)
            };
            match ready {
                Ok(()) => group
                    .finish(&state, &check, &|msg| progress(i, msg, None), &barrier)
                    .map(|_| {
                        reports[i] = Some(format!(
                            "Completed — backup: {}",
                            selection.output.display()
                        ));
                    }),
                Err(error) => group.discard(&state, Err(error)),
            }
        };
        if let Err(error) = result {
            stopped = Some(stop_reason());
            reports[i] = Some(if let Some((n, reason)) = barrier_failure.take() {
                reports[n] = Some(reason);
                format!(
                    "{} — {error}",
                    if cancelled() { "Cancelled" } else { "Skipped" }
                )
            } else {
                format!(
                    "{}. For interrupted installed writes, select the original package and Restore originals.",
                    failed(&error)
                )
            });
        }
    }
    Ok(reports
        .into_iter()
        .map(|r| r.unwrap_or_else(|| stopped.unwrap_or("Skipped").into()))
        .collect())
}

fn prepare(
    (selection, reviewed): (&Selection, &str),
    (roots, [parent, work, state_root]): (Vec<Root>, [Root; 3]),
    check: &Check<'_>,
    progress: &dyn Fn(&'static str, Option<Progress>),
    (state_path, state): (&Path, &Dir),
    available: impl Fn(&Dir) -> io::Result<u64>,
    protected: Option<&Guard<'_>>,
) -> io::Result<Prepared> {
    if let Some(all) = protected {
        check_group_writes(all, &roots, selection, state_path)?;
    }
    platform::check_directory(state, &state_root)?;
    protect_backups(state, &replacement_paths(&roots, selection), &roots)?;
    if active(state, &roots)?.is_some() {
        return Err(invalid(
            "restore the existing replacement before starting another",
        ));
    }
    if staging::recover(state, state_path, &roots, &roots, check, protected)? {
        // Recovery may just have published the backup at this selection's destination.
        replacement_writable_roots(&roots, selection, state_path, protected)?;
    }
    let name = selection
        .output
        .file_name()
        .ok_or_else(|| invalid("missing backup name"))?;
    let backup_path = parent.existing.join(&parent.missing).join(name);
    let Review {
        preview,
        plan,
        inventory,
        mut transaction,
    } = review(&roots, &backup_path, selection.cap, check, |_, _, _| {})?;
    if preview.id != reviewed {
        return Err(invalid(
            "replacement selection or source changed; preview again",
        ));
    }
    if let Some(blocker) = preview.blockers.first() {
        return Err(invalid(blocker));
    }
    let parent_root = parent;
    let parent = materialize_unmarked(&parent_root)?;
    let work_root = work;
    let work = materialize_unmarked(&work_root)?;
    Space {
        path: &backup_path,
        required: preview.backup_bytes.saturating_add(preview.staging_bytes),
        available: available(&parent)?,
    }
    .check("full backups and staging")?;
    progress(
        "Backing up every file in the affected package folders…",
        None,
    );
    let prep_name = format!("{}.preparing", preview.id);
    let ((published, stage), cleanup) = staging::prepare(
        (state, state_path),
        &prep_name,
        &roots,
        (&work, work_root.existing.join(&work_root.missing)),
        (
            &backup_path,
            &parent,
            staging::expected_digest(&transaction)?,
        ),
        &preview.packages,
        |pending, copies, check_child| {
            let backup = pending.open_dir("package")?;
            let originals = backup.open_dir("originals")?;
            for root in &roots {
                let id = source_id(root).map_err(local)?;
                if let Some(pkg) = transaction.packages.get(id) {
                    let copy = copies
                        .get(id)
                        .ok_or_else(|| invalid("missing staged copy"))?;
                    context(
                        ensure_tree(&root.dir, &pkg.originals, Some(copy), &check),
                        id,
                    )?;
                }
            }
            drop(copies);
            progress("Verifying all full-folder backups…", None);
            for (id, pkg) in &transaction.packages {
                context(
                    ensure_tree(&originals.open_dir(id)?, &pkg.originals, None, &check),
                    id,
                )?;
            }
            write_bytes(&backup, "BACKUP-COMPLETE", BACKUP_COMPLETE)?;
            sync_dir(&originals)?;
            drop(originals);
            sync_dir(&backup)?;
            progress("Staging and validating the replacement files…", None);
            let stage = pending.open_dir("textures")?;
            let output_space = Space {
                path: &backup_path,
                required: preview.staging_bytes,
                available: available(&work)?,
            };
            output_space.check("staged replacement files")?;
            let converter = if preview.converter_bytes > 0 {
                Some(ConverterInput::detect(None)?.prepare(
                    &roots,
                    protected,
                    &work,
                    |dir, exe| {
                        check_resize_space(
                            &output_space,
                            Space {
                                path: &backup_path,
                                required: preview.converter_bytes,
                                available: platform::available(dir)?,
                            },
                            exe,
                            platform::capacity_id(dir)? == platform::capacity_id(&work)?,
                        )
                    },
                )?)
            } else {
                None
            };
            let staged = (|| {
                let total_textures = plan.texture_write_count();
                let mut completed = 0;
                for root in &roots {
                    let id = source_id(root).map_err(local)?;
                    if let Some(pkg) = transaction.packages.get_mut(id) {
                        stage.create_dir(id)?;
                        let last = std::cell::Cell::new(None);
                        stage_package(
                            root,
                            (&plan, &inventory),
                            &stage.open_dir(id)?,
                            converter.as_ref(),
                            &check,
                            pkg,
                            |count| match count {
                                Some(n) if last.replace(Some(n)) != Some(n) => progress(
                                    "Writing replacement textures in staging…",
                                    Some(Progress {
                                        schema_version: SCHEMA_VERSION,
                                        completed_textures: completed + n,
                                        total_textures,
                                    }),
                                ),
                                None => progress(
                                    "Verifying staged textures and package metadata…",
                                    None,
                                ),
                                _ => (),
                            },
                        )?;
                        completed += last.get().unwrap_or_default();
                    }
                }
                Ok::<_, io::Error>(())
            })();
            let cleanup = converter.map_or(Ok(()), Converter::close);
            staged?;
            cleanup?;
            for root in &roots {
                if let Some(pkg) = transaction.packages.get(source_id(root).map_err(local)?) {
                    context(
                        ensure_tree(&root.dir, &pkg.originals, None, &check),
                        source_id(root).map_err(local)?,
                    )?;
                }
            }
            if selection.sources()? != roots.iter().map(|r| r.spelling.clone()).collect::<Vec<_>>()
            {
                return Err(invalid("selected packages changed; preview again"));
            }
            // The full-tree check covers unlisted files too. Only unchanged packages
            // still need their layout inventory rechecked at this boundary.
            for root in &roots {
                let id = source_id(root).map_err(local)?;
                if !transaction.packages.contains_key(id) {
                    let fresh = inventory::scan_with_inspection(
                        std::slice::from_ref(root),
                        |path, _| {
                            check().map_err(|_| InventoryError::at("replacement cancelled", path))
                        },
                        |_, _, _, _| Ok(()),
                    )
                    .map_err(local)?;
                    if fresh.packages[id].files != inventory.packages[id].files
                        || fresh.packages[id].missing != inventory.packages[id].missing
                    {
                        return Err(invalid(format!("{id}: package changed since preview")));
                    }
                }
            }
            check()?;
            transaction.backup_identity = Some(identity(&backup)?);
            let check_paths = || {
                transaction.check_locations(&roots)?;
                for (dir, root) in [
                    (&work, &work_root),
                    (state, &state_root),
                    (&parent, &parent_root),
                ] {
                    platform::check_directory(dir, root)?;
                    check_unmarked_directory(dir, &root.spelling)?;
                }
                check_child()
            };
            staging::publish(state, Path::new(&prep_name), &check_paths, || {
                platform::publish(pending, backup, &parent, name, || {
                    check()?;
                    check_paths()?;
                    check_backup_destination(&selection.output)
                })?;
                sync_dir(pending)?;
                sync_dir(&parent)?;
                check()
            })?;
            let published = directory(
                &parent,
                name.to_str()
                    .ok_or_else(|| invalid("invalid backup name"))?,
            )?;
            Ok((published, stage))
        },
    )?;
    Ok(Prepared {
        roots,
        backup: published,
        stage,
        transaction,
        record_name: format!("{}.json", preview.id),
        cleanup,
    })
}

fn stage_package(
    root: &Root,
    (plan, inventory): (&Plan, &Inventory),
    output: &Dir,
    converter: Option<&Converter>,
    check: &Check<'_>,
    package: &mut Package,
    report: impl Fn(Option<u64>),
) -> io::Result<()> {
    let id = source_id(root).map_err(local)?;
    let info = &inventory.packages[id];
    let (_, resized) = stage_textures(
        std::slice::from_ref(root),
        plan,
        inventory,
        output,
        output,
        converter,
        |count| {
            report(Some(count));
            check()
        },
    )?;
    report(None);
    let mut layout = read_json(root, "layout.json", &info.files["layout.json"])?;
    let rows = layout
        .get_mut("content")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or_else(|| invalid("layout.json: expected a named content array"))?;
    let mut reduction = 0i128;
    for row in rows.iter_mut() {
        let path = row["path"]
            .as_str()
            .ok_or_else(|| invalid("invalid layout path"))?
            .to_owned();
        if path == "layout.json" {
            return Err(invalid("cannot replace a self-listed layout.json"));
        }
        let Some(action) = plan.packages[id]
            .get(&path)
            .map(|d| &d.action)
            .filter(|a| a.writes_texture())
        else {
            continue;
        };
        validation::compare(
            output,
            &path,
            &root.source_file(&path).map_err(local)?,
            info.files[&path].kind,
            info.textures.get(&path),
            action,
            &check,
        )?;
        let applied = copy_hash(output.open(&path)?.into_std(), io::sink(), check)?;
        if resized
            .get(&path)
            .is_some_and(|expected| *expected != applied.hash)
        {
            return Err(invalid(format!("staged resize changed: {path}")));
        }
        reduction += i128::from(info.files[&path].size) - i128::from(applied.size);
        row["size"] = applied.size.into();
        let modified = root
            .source_file(&path)
            .map_err(local)?
            .metadata()?
            .modified()?;
        package.writes.insert(path, Target { applied, modified });
    }
    // Installed files retain their original mtimes, so existing layout dates remain valid.
    let mut manifest = read_json(root, "manifest.json", &info.files["manifest.json"])?;
    if let Some(field) = manifest.get("total_package_size") {
        let total = field
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| field.as_u64())
            .ok_or_else(|| invalid("invalid manifest total_package_size"))?;
        let width = field.as_str().map(str::len);
        let listed = rows.iter().position(|row| row["path"] == "manifest.json");
        let sum = |rows: &[serde_json::Value]| {
            rows.iter().try_fold(0u64, |sum, row| {
                row["size"]
                    .as_u64()
                    .and_then(|n| sum.checked_add(n))
                    .ok_or_else(|| invalid("invalid layout size total"))
            })
        };
        if let Some(i) = listed {
            rows[i]["size"] = 0.into();
        }
        let mut updated = if listed.is_some() {
            sum(rows)?
        } else {
            u64::try_from(i128::from(total) - reduction)
                .map_err(|_| invalid("invalid updated package size"))?
        };
        // Only the decimal width can change the serialized length. Start below
        // the final size so each iteration grows until the two totals agree.
        let bytes = loop {
            manifest["total_package_size"] = match width {
                Some(width) => format!("{updated:0width$}").into(),
                None => updated.into(),
            };
            let bytes = serde_json::to_vec_pretty(&manifest)?;
            if let Some(i) = listed {
                rows[i]["size"] = bytes.len().into();
                let actual = sum(rows)?;
                if updated != actual {
                    updated = actual;
                    continue;
                }
            }
            break bytes;
        };
        stage_json(root, output, "manifest.json", &bytes, package, check)?;
    }
    stage_json(
        root,
        output,
        "layout.json",
        &serde_json::to_vec_pretty(&layout)?,
        package,
        check,
    )
}

fn stage_json(
    root: &Root,
    output: &Dir,
    path: &str,
    bytes: &[u8],
    package: &mut Package,
    check: &Check<'_>,
) -> io::Result<()> {
    write_bytes(output, path, bytes)?;
    let applied = copy_hash(output.open(path)?.into_std(), io::sink(), check)?;
    let modified = root
        .source_file(path)
        .map_err(local)?
        .metadata()?
        .modified()?;
    package
        .writes
        .insert(path.into(), Target { applied, modified });
    Ok(())
}

// Restore also recovers a partial apply/restore: each file is atomically in one
// of the two recorded states. Preflight *all* targets before changing any.
struct Swap<'a> {
    package: &'a str,
    staged_path: &'a str,
    installed_path: &'a str,
    root: &'a Root,
    modified: SystemTime,
    before: &'a Content,
    after: &'a Content,
}

fn installed_root<'a>(roots: &'a [Root], id: &str, pkg: &Package) -> io::Result<&'a Root> {
    let root = roots
        .iter()
        .find(|r| r.spelling.file_name() == Some(id.as_ref()) && r.existing == pkg.root)
        .ok_or_else(|| invalid(format!("select the original package set, including {id}")))?;
    if identity(&root.dir)? != pkg.identity {
        return Err(invalid(format!("installed folder was replaced: {id}")));
    }
    Ok(root)
}

fn check_backup(backups: &Dir, record: &Transaction) -> io::Result<()> {
    if let Some(expected) = &record.backup_identity
        && &identity(backups)? != expected
    {
        return Err(invalid("published backup folder was replaced"));
    }
    if !inventory::same_directory(backups, &record.backup)? {
        return Err(invalid("published backup moved"));
    }
    Ok(())
}

fn verify_backup(backups: &Dir, record: &Transaction, check: &Check<'_>) -> io::Result<()> {
    check_backup(backups, record)?;
    for (id, pkg) in &record.packages {
        context(
            ensure_tree(
                &directory(backups, &format!("originals/{id}"))?,
                &pkg.originals,
                None,
                check,
            ),
            id,
        )?;
    }
    check_backup(backups, record)
}

struct Installation<'a> {
    stage: &'a Dir,
    progress: &'a dyn Fn(&'static str),
    before_activation: &'a Check<'a>,
}

fn install(
    roots: &[Root],
    record: &Transaction,
    backups: &Dir,
    stage: Option<Installation<'_>>,
    check: &Check<'_>,
    (state, state_path): (&Dir, &Path),
    record_name: &str,
) -> io::Result<()> {
    let mut jobs = vec![];
    let check_backup = || check_backup(backups, record);
    check_backup()?;
    let journal = swap::Journal {
        state,
        state_path,
        name: format!("{record_name}.swap"),
    };
    let verify_backup = || verify_backup(backups, record, check);
    if stage.is_none() {
        for (id, pkg) in &record.packages {
            installed_root(roots, id, pkg)?;
        }
        verify_backup()?;
        journal.recover(roots, record, check)?;
    }
    for (id, pkg) in &record.packages {
        let root = installed_root(roots, id, pkg)?;
        let original_names: BTreeMap<_, _> = pkg
            .originals
            .keys()
            .map(|p| (inventory::folded(p), p))
            .collect();
        if !pkg.writes.contains_key("manifest.json") {
            let expected = original_names
                .get(&inventory::folded("manifest.json"))
                .and_then(|path| pkg.originals[*path].as_ref())
                .ok_or_else(|| invalid("missing package manifest record"))?;
            if copy_hash(
                root.source_file("manifest.json").map_err(local)?,
                io::sink(),
                check,
            )? != *expected
            {
                return Err(invalid(format!("conflict: {id}/manifest.json has changed")));
            }
        }
        for (path, target) in &pkg.writes {
            let original_path = original_names
                .get(&inventory::folded(path))
                .ok_or_else(|| invalid("missing original file name"))?;
            let original = pkg
                .originals
                .get(*original_path)
                .and_then(Option::as_ref)
                .ok_or_else(|| invalid("missing original file record"))?;
            let (before, after) = if stage.is_some() {
                (original, &target.applied)
            } else {
                (&target.applied, original)
            };
            inventory::validate_virtual_path(path).map_err(local)?;
            let (parent, name) = original_path
                .rsplit_once('/')
                .unwrap_or(("", original_path));
            let current = context(
                directory(&root.dir, parent)
                    .and_then(|dir| regular(&dir, name))
                    .and_then(|file| {
                        let current = copy_hash(file.try_clone()?, io::sink(), check)?;
                        if stage.is_some() || (current != *after && current == *before) {
                            files::single_link(&file)?;
                        }
                        Ok(current)
                    }),
                &format!("{id}/{path}"),
            )?;
            if current == *after {
                continue;
            }
            if current != *before {
                return Err(invalid(format!("conflict: {id}/{path} has changed")));
            }
            jobs.push(Swap {
                package: id,
                staged_path: path,
                installed_path: original_path,
                root,
                modified: target.modified,
                before,
                after,
            });
        }
    }
    jobs.sort_by_key(|job| match job.staged_path {
        "layout.json" => 2,
        "manifest.json" => 1,
        _ => 0,
    });
    check_swap_space(&jobs)?;
    if let Some(installation) = &stage {
        (installation.progress)(
            "Preflight passed. Recording the replacement before installed writes…",
        );
        check()?;
        (installation.before_activation)()?;
        check_backup()?;
        journal.check_state()?;
        record.check_locations(roots)?;
        write_record(state, record_name, record)?;
        (installation.progress)("Applying verified files. If interrupted, use Restore originals.");
    }
    check()?;
    journal.check_state()?;
    for root in roots {
        if jobs.iter().any(|j| std::ptr::eq(j.root, root)) {
            #[cfg(target_os = "linux")]
            swap::probe(&swap::retention(root)?)?;
            #[cfg(not(target_os = "linux"))]
            swap::probe(&root.dir)?;
        }
    }
    for job in jobs {
        check()?;
        let (parent_path, name) = job
            .installed_path
            .rsplit_once('/')
            .unwrap_or(("", job.installed_path));
        let backed_up_file = || {
            let pkg = directory(backups, &format!("originals/{}", job.package))?;
            regular(&directory(&pkg, parent_path)?, name)
        };
        let input = match &stage {
            Some(installation) => installation
                .stage
                .open_dir(job.package)?
                .open(job.staged_path)?
                .into_std(),
            None => backed_up_file()?,
        };
        let check_swap_backup = || {
            let original = if stage.is_some() {
                let file = backed_up_file()?;
                if copy_hash(file.try_clone()?, io::sink(), check)? != *job.before
                    || files::file_identity(&file)? != files::file_identity(&backed_up_file()?)?
                {
                    return Err(invalid("backed-up original changed before replacement"));
                }
                Some(file)
            } else {
                None
            };
            check_backup()?;
            Ok(original)
        };
        context(
            journal.replace(&job, input, stage.is_none(), check, check_swap_backup),
            &format!("{}/{}", job.package, job.installed_path),
        )?;
    }
    if stage.is_some() {
        verify_backup()
    } else {
        check_backup()
    }
}

fn check_swap_space(jobs: &[Swap<'_>]) -> io::Result<()> {
    let mut growth = BTreeMap::new();
    for job in jobs {
        let used = growth
            .entry(platform::capacity_id(&job.root.dir)?)
            .or_insert(0_u64);
        Space {
            path: &job.root.existing.join(job.installed_path),
            required: job.after.size.saturating_add(*used),
            available: platform::available(&job.root.dir)?,
        }
        .check("atomic replacement")?;
        let growth = if cfg!(target_os = "linux") {
            job.after.size
        } else {
            job.after.size.saturating_sub(job.before.size)
        };
        *used = used.saturating_add(growth);
    }
    Ok(())
}

pub fn restore(source: &Path, cancelled: impl Fn() -> bool) -> io::Result<PathBuf> {
    match restore_with_report(source, cancelled)? {
        RestoreOutcome::Restored { backup, .. } => Ok(backup),
        RestoreOutcome::CleanedPreparation => Err(invalid(
            "interrupted preparation cleaned up; no installed files to restore",
        )),
    }
}

#[derive(Debug)]
pub enum RestoreOutcome {
    Restored {
        backup: PathBuf,
        cleanup_pending: Option<String>,
    },
    CleanedPreparation,
}

/// Recover using the active transaction for `source`, not a caller-supplied backup.
/// A cancellation can leave some files restored: on retry, original files are
/// skipped and unexpected contents are treated as conflicts. Interrupted staging
/// can instead yield [`RestoreOutcome::CleanedPreparation`] without an installed write.
pub fn restore_with_report(
    source: &Path,
    cancelled: impl Fn() -> bool,
) -> io::Result<RestoreOutcome> {
    restore_with_state(source, cancelled, &state_path()?)
}

fn restore_with_state(
    source: &Path,
    cancelled: impl Fn() -> bool,
    state_path: &Path,
) -> io::Result<RestoreOutcome> {
    let check = checked(&cancelled);
    with_recovery_state(source, state_path, |roots, discovered, state, active| {
        let Some((name, record)) = active else {
            return if staging::recover(state, state_path, roots, discovered, &check, None)? {
                Ok(RestoreOutcome::CleanedPreparation)
            } else {
                Err(invalid("no active replacement for this package"))
            };
        };
        #[cfg(target_os = "linux")]
        protect_backups(state, &[], roots)?;
        let backups = Root::open(&record.backup, false).map_err(local)?;
        install(
            roots,
            &record,
            &backups.dir,
            None,
            &check,
            (state, state_path),
            &name,
        )?;
        check_unmarked_directory(state, state_path)?;
        staging::mark_cleanup_only(state, &name)?;
        state.remove_file(&name)?;
        sync_dir(state)?;
        let cleanup_pending = staging::recover(state, state_path, roots, discovered, &check, None)
            .err()
            .map(|e| e.to_string());
        Ok(RestoreOutcome::Restored {
            backup: record.backup,
            cleanup_pending,
        })
    })
}

fn with_recovery_state<T>(
    source: &Path,
    state_path: &Path,
    run: impl FnOnce(&[Root], &[Root], &Dir, Option<(String, Transaction)>) -> io::Result<T>,
) -> io::Result<T> {
    let state = Root::open(state_path, true).map_err(local)?;
    let (sources, mut discovery_error) = inventory::discover_available(source).map_err(local)?;
    let source = std::path::absolute(source)?;
    let secondary = inventory::secondary_fenix_member(&source);
    let discovered =
        inventory::checked_sources(&sources, std::slice::from_ref(&state)).map_err(local)?;
    if !state.missing.as_os_str().is_empty() {
        return Err(invalid("no active replacement for this package"));
    }
    #[cfg(target_os = "linux")]
    platform::check_writable_ancestry(&state.existing, &state.dir)?;
    check_unmarked_directory(&state.dir, state_path)?;
    let _lock = lock(&state.dir, false)?;
    let mut roots = discovered.as_slice();
    if secondary {
        // Earlier versions let users replace common and expansion packages independently.
        let selected = roots
            .iter()
            .find(|r| {
                r.spelling
                    .file_name()
                    .zip(source.file_name())
                    .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            })
            .ok_or_else(|| invalid("selected Fenix package is missing"))?;
        let single = std::slice::from_ref(selected);
        let standalone = active(&state.dir, single)?.is_some_and(|(_, record)| {
            record.packages.len() == 1 && record.optional_member.is_none()
        }) || staging::has_single_source(&state.dir, selected)?;
        if standalone {
            roots = single;
            discovery_error = None;
        }
    }
    if let Some(error) = discovery_error {
        return Err(local(error));
    }
    let active = active(&state.dir, roots)?;
    if let Some((_, record)) = &active {
        let paths = [state.spelling.clone(), record.backup.clone()];
        #[cfg(target_os = "linux")]
        validate_retention(&discovered, &paths, None)?;
        #[cfg(not(target_os = "linux"))]
        inventory::check_disjoint(
            &discovered,
            &inventory::writable_roots(&paths).map_err(local)?,
        )
        .map_err(local)?;
    }
    run(roots, &discovered, &state.dir, active)
}
