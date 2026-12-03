//! Confirmed, recoverable installed-file replacement. Overlay builds never enter here.
mod files;
mod retire;
pub use retire::{Retirement, retire_previous, review_retirement};
mod swap;
#[cfg(test)]
mod tests;
use super::*;
use crate::workflow::Selection;
use files::{Content, Tree, copy_hash, directory, ensure_tree, identity, regular, sync_dir, tree};
use std::time::SystemTime;

type Check<'a> = dyn Fn() -> io::Result<()> + 'a;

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
    packages: BTreeMap<String, Package>,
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

fn review(roots: &[Root], backup: &Path, cap: u32, check: &Check<'_>) -> io::Result<Review> {
    let (plan, inventory) = crate::planning::snapshot(
        roots,
        cap,
        |path, _| check().map_err(|_| InventoryError::at("preview cancelled", path)),
        false,
    )
    .map_err(|e| invalid(e.local_detail()))?;
    let mut transaction = Transaction {
        backup: backup.to_owned(),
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
        platform::check_writable_ancestry(root)?;
        preview.packages.push(id.to_owned());
        preview.rows.push(format!("Update {id}/layout.json"));
        let manifest = read_json(
            root,
            "manifest.json",
            &inventory.packages[id].files["manifest.json"],
        )?;
        if manifest.get("total_package_size").is_some() {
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
    let work = selection.output.with_file_name(".msfs-downscale-staging");
    let sources = selection.sources()?;
    let result = prepare_roots(&sources, &selection.output, &work, state)?;
    #[cfg(target_os = "linux")]
    validate_retention(
        &result.0,
        &[selection.output.clone(), work, state.to_owned()],
    )?;
    if result.1[2].missing.as_os_str().is_empty() {
        protect_backups(&result.1[2].dir, &replacement_paths(&result.0, selection))?;
    }
    Ok(result)
}

#[cfg(target_os = "linux")]
fn validate_retention(roots: &[Root], other: &[PathBuf]) -> io::Result<()> {
    let mut paths = retention_paths(roots);
    paths.extend_from_slice(other);
    inventory::check_disjoint(roots, &inventory::writable_roots(&paths).map_err(local)?)
        .map_err(local)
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
    #[cfg(target_os = "linux")]
    paths.extend(retention_paths(roots));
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
    let (roots, [parent, _, _]) = paths(selection, &state_path()?)?;
    let backup = parent.existing.join(parent.missing).join(
        selection
            .output
            .file_name()
            .ok_or_else(|| invalid("missing backup name"))?,
    );
    Ok(review(&roots, &backup, selection.cap, &checked(&cancelled))?.preview)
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

fn protect_backups(state: &Dir, writes: &[PathBuf]) -> io::Result<()> {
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
        let mut paths = writes.to_vec();
        paths.push(record.backup.clone());
        inventory::check_root_pairs(&[], &inventory::writable_roots(&paths).map_err(local)?)
            .map_err(|e| {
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
    sources: &[PathBuf],
    writes: &[PathBuf],
    building: bool,
) -> io::Result<Option<File>> {
    let state = Root::open(&state_path()?, true).map_err(local)?;
    let mut writable = writes.to_vec();
    writable.push(state.spelling.clone());
    inventory::validate_roots(sources, &writable).map_err(local)?;
    #[cfg(target_os = "linux")]
    platform::check_writable_ancestry(&state)?;
    if building {
        let dir = materialize(&state)?;
        let guard = lock(&dir, true)?;
        protect_backups(&dir, writes)?;
        Ok(Some(guard))
    } else {
        if state.missing.as_os_str().is_empty() {
            protect_backups(&state.dir, writes)?;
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

pub fn apply(
    selection: &Selection,
    reviewed: &str,
    cancelled: impl Fn() -> bool,
    progress: impl Fn(&'static str),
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
    progress: impl Fn(&'static str),
    state_path: &Path,
    available: impl Fn(&Dir) -> io::Result<u64>,
) -> io::Result<()> {
    let check = checked(&cancelled);
    let (roots, [parent, work, state]) = paths(selection, state_path)?;
    let state_root = state;
    let state = materialize(&state_root)?;
    let _lock = lock(&state, false)?;
    protect_backups(&state, &replacement_paths(&roots, selection))?;
    if active(&state, &roots)?.is_some() {
        return Err(invalid(
            "restore the existing replacement before starting another",
        ));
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
    } = review(&roots, &backup_path, selection.cap, &check)?;
    if preview.id != reviewed {
        return Err(invalid(
            "replacement selection or source changed; preview again",
        ));
    }
    if let Some(blocker) = preview.blockers.first() {
        return Err(invalid(blocker));
    }
    let parent_root = parent;
    let parent = materialize(&parent_root)?;
    let work_root = work;
    let work = materialize(&work_root)?;
    Space {
        path: &backup_path,
        required: preview.backup_bytes.saturating_add(preview.staging_bytes),
        available: available(&parent)?,
    }
    .check("full backups and staging")?;
    progress("Backing up every file in the affected package folders…");
    let pending = private_temp_dir(&work)?;
    #[cfg(unix)]
    rustix::fs::mkdirat(&*pending, "package", rustix::fs::Mode::RWXU)?;
    #[cfg(not(unix))]
    pending.create_dir("package")?;
    let backup = pending.open_dir("package")?;
    backup.create_dir("originals")?;
    let originals = backup.open_dir("originals")?;
    for root in &roots {
        let id = source_id(root).map_err(local)?;
        if let Some(pkg) = transaction.packages.get(id) {
            originals.create_dir(id)?;
            context(
                ensure_tree(
                    &root.dir,
                    &pkg.originals,
                    Some(&originals.open_dir(id)?),
                    &check,
                ),
                id,
            )?;
        }
    }
    progress("Verifying all full-folder backups…");
    for (id, pkg) in &transaction.packages {
        context(
            ensure_tree(&originals.open_dir(id)?, &pkg.originals, None, &check),
            id,
        )?;
    }
    write_bytes(
        &backup,
        "BACKUP-COMPLETE",
        b"All original package folders verified.\n",
    )?;
    sync_dir(&originals)?;
    drop(originals);
    sync_dir(&backup)?;
    progress("Staging and validating the replacement files…");
    let stage = private_temp_dir(&work)?;
    let output_space = Space {
        path: &backup_path,
        required: preview.staging_bytes,
        available: available(&work)?,
    };
    output_space.check("staged replacement files")?;
    let converter = if preview.converter_bytes > 0 {
        Some(
            ConverterInput::detect(None)?.prepare(&roots, &work, |dir, exe| {
                check_resize_space(
                    &output_space,
                    Space {
                        path: &backup_path,
                        required: preview.converter_bytes,
                        available: platform::available(dir)?,
                    },
                    exe,
                    platform::volume_id(dir)? == platform::volume_id(&work)?,
                )
            })?,
        )
    } else {
        None
    };
    let staged = (|| {
        for root in &roots {
            let id = source_id(root).map_err(local)?;
            if let Some(pkg) = transaction.packages.get_mut(id) {
                stage.create_dir(id)?;
                stage_package(
                    root,
                    &plan,
                    &inventory,
                    &stage.open_dir(id)?,
                    converter.as_ref(),
                    &check,
                    pkg,
                )?;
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
    if selection.sources()? != roots.iter().map(|r| r.spelling.clone()).collect::<Vec<_>>() {
        return Err(invalid("selected packages changed; preview again"));
    }
    // The full-tree check covers unlisted files too. Only unchanged packages
    // still need their layout inventory rechecked at this boundary.
    for root in &roots {
        let id = source_id(root).map_err(local)?;
        if !transaction.packages.contains_key(id) {
            let fresh = inventory::scan_with_inspection(
                std::slice::from_ref(root),
                |path, _| check().map_err(|_| InventoryError::at("replacement cancelled", path)),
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
    platform::publish(&pending, backup, &parent, name, || {
        check()?;
        for root in &roots {
            root.check_location().map_err(local)?;
        }
        platform::check_directory(&work, &work_root)?;
        platform::check_directory(&state, &state_root)?;
        platform::check_directory(&parent, &parent_root)
    })?;
    sync_dir(&parent)?;
    let record_name = format!("{}.json", preview.id);
    write_record(&state, &record_name, &transaction)?;
    progress("Applying verified files. If interrupted, use Restore originals.");
    install(
        &roots,
        &transaction,
        Some(&stage),
        &check,
        &state,
        &record_name,
    )
}

fn stage_package(
    root: &Root,
    plan: &Plan,
    inventory: &Inventory,
    output: &Dir,
    converter: Option<&Converter>,
    check: &Check<'_>,
    package: &mut Package,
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
        check,
    )?;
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
    if let Some(field) = manifest.get_mut("total_package_size") {
        let total = field
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| field.as_u64())
            .ok_or_else(|| invalid("invalid manifest total_package_size"))?;
        let updated = u64::try_from(i128::from(total) - reduction)
            .map_err(|_| invalid("invalid updated package size"))?;
        *field = if let Some(s) = field.as_str() {
            format!("{updated:0width$}", width = s.len()).into()
        } else {
            updated.into()
        };
        stage_json(root, output, "manifest.json", &manifest, package, check)?;
        if let Some(row) = rows.iter_mut().find(|r| r["path"] == "manifest.json") {
            row["size"] = package.writes["manifest.json"].applied.size.into();
        }
    }
    stage_json(root, output, "layout.json", &layout, package, check)
}

fn stage_json(
    root: &Root,
    output: &Dir,
    path: &str,
    value: &serde_json::Value,
    package: &mut Package,
    check: &Check<'_>,
) -> io::Result<()> {
    write_json(output, path, value)?;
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

fn install(
    roots: &[Root],
    record: &Transaction,
    stage: Option<&Dir>,
    check: &Check<'_>,
    state: &Dir,
    record_name: &str,
) -> io::Result<()> {
    let mut jobs = vec![];
    let backups = Root::open(&record.backup, false).map_err(local)?;
    let journal = swap::Journal {
        state,
        name: format!("{record_name}.swap"),
    };
    for (id, pkg) in &record.packages {
        installed_root(roots, id, pkg)?;
        if stage.is_none() {
            context(
                ensure_tree(
                    &directory(&backups.dir, &format!("originals/{id}"))?,
                    &pkg.originals,
                    None,
                    check,
                ),
                id,
            )?;
        }
    }
    journal.recover(roots, record, check)?;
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
                    .and_then(|file| copy_hash(file, io::sink(), check)),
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
    // Restore can grow multiple files on the same volume before the last swap.
    let mut growth = BTreeMap::new();
    for job in &jobs {
        let used = growth
            .entry(platform::volume_id(&job.root.dir)?)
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
        let input = match stage {
            Some(stage) => stage
                .open_dir(job.package)?
                .open(job.staged_path)?
                .into_std(),
            None => {
                let pkg = directory(&backups.dir, &format!("originals/{}", job.package))?;
                regular(&directory(&pkg, parent_path)?, name)?
            }
        };
        context(
            journal.replace(&job, input, stage.is_none(), check),
            &format!("{}/{}", job.package, job.installed_path),
        )?;
    }
    Ok(())
}

pub fn restore(source: &Path, cancelled: impl Fn() -> bool) -> io::Result<PathBuf> {
    restore_with_state(source, cancelled, &state_path()?)
}

fn restore_with_state(
    source: &Path,
    cancelled: impl Fn() -> bool,
    state_path: &Path,
) -> io::Result<PathBuf> {
    with_active(source, state_path, |roots, state, name, record| {
        #[cfg(target_os = "linux")]
        protect_backups(state, &retention_paths(roots))?;
        install(roots, &record, None, &checked(&cancelled), state, name)?;
        state.remove_file(name)?;
        sync_dir(state)?;
        Ok(record.backup)
    })
}

fn with_active<T>(
    source: &Path,
    state_path: &Path,
    run: impl FnOnce(&[Root], &Dir, &str, Transaction) -> io::Result<T>,
) -> io::Result<T> {
    let sources = inventory::discover_packages(source).map_err(local)?;
    let state = Root::open(state_path, true).map_err(local)?;
    let roots =
        inventory::checked_sources(&sources, std::slice::from_ref(&state)).map_err(local)?;
    if !state.missing.as_os_str().is_empty() {
        return Err(invalid("no active replacement for this package"));
    }
    #[cfg(target_os = "linux")]
    platform::check_writable_ancestry(&state)?;
    let _lock = lock(&state.dir, false)?;
    let (name, record) = active(&state.dir, &roots)?
        .ok_or_else(|| invalid("no active replacement for this package"))?;
    inventory::validate_roots(&sources, &[state.spelling.clone(), record.backup.clone()])
        .map_err(local)?;
    #[cfg(target_os = "linux")]
    validate_retention(&roots, &[state.spelling.clone(), record.backup.clone()])?;
    run(&roots, &state.dir, &name, record)
}
