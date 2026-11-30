//! Read-only verification against the caller's approved plan and inventory.
#[cfg(test)]
mod tests;
use crate::build::{filetime, game_version, local};
use crate::formats::ktx2::Ktx2;
use crate::inventory::{
    self, GuardedScan, InventoryError, open_source_file, validate_virtual_path,
};
use crate::models::{
    BuildReport, Dimensions, Inventory, Plan, SCHEMA_VERSION, TextureAction, Validation,
    ValidationStatus,
};
use cap_tempfile::{ambient_authority, cap_std::fs::Dir};
use serde::{Deserialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

pub(crate) fn package_name(plan: &Plan) -> io::Result<String> {
    let hash = &plan.source_fingerprint;
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid("invalid source fingerprint"));
    }
    Ok(format!(
        "msfs-downscale-{}-{}",
        plan.max_dimension,
        &hash[..16]
    ))
}

fn read_json<T: DeserializeOwned>(dir: &Dir, path: &str) -> io::Result<T> {
    let file = dir.open(path)?;
    serde_json::from_reader(BufReader::new(file)).map_err(|e| invalid(format!("{path}: {e}")))
}

// Descend only into expected directories. Unlisted entries are errors even
// when absent from both layout.json and the manifest's total size.
fn check_tree(dir: &Dir, files: BTreeSet<String>) -> io::Result<()> {
    // Windows may keep the casing of the first texture's parent directory
    // even when a later planned path spells the same directory differently.
    #[cfg(windows)]
    let key = inventory::folded;
    #[cfg(not(windows))]
    let key = str::to_owned;
    let mut remaining = BTreeMap::new();
    for path in files {
        if remaining.insert(key(&path), path).is_some() {
            return Err(invalid("duplicate case-insensitive bundle path"));
        }
    }
    let dirs: BTreeSet<String> = remaining
        .keys()
        .flat_map(|p| p.match_indices('/').map(|(i, _)| p[..i].to_owned()))
        .collect();
    let mut pending = vec![String::new()];
    while let Some(parent) = pending.pop() {
        let entries = if parent.is_empty() {
            dir.entries()?
        } else {
            dir.read_dir(&parent)?
        };
        for item in entries {
            let item = item?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| invalid("non-Unicode bundle entry"))?;
            let path = if parent.is_empty() {
                name
            } else {
                format!("{parent}/{name}")
            };
            let ty = item.file_type()?;
            #[cfg(windows)]
            {
                use cap_tempfile::cap_std::fs::MetadataExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
                if dir.symlink_metadata(&path)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT
                    != 0
                {
                    return Err(invalid(format!("unexpected reparse point: {path}")));
                }
            }
            let spelling = key(&path);
            if ty.is_dir() && dirs.contains(&spelling) {
                pending.push(path);
            } else if !ty.is_file() || remaining.remove(&spelling).is_none() {
                return Err(invalid(format!("unexpected bundle entry: {path}")));
            }
        }
    }
    if let Some(path) = remaining.values().next() {
        return Err(invalid(format!("missing bundle file: {path}")));
    }
    Ok(())
}

#[derive(Deserialize)]
struct Layout {
    content: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    path: String,
    size: u64,
    date: u64,
}

#[derive(Deserialize)]
struct Manifest {
    dependencies: Vec<Dependency>,
    package_order_hint: String,
    minimum_game_version: Option<String>,
    total_package_size: String,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    package_version: String,
}

fn verify_manifest(
    output: &Dir,
    mut dependencies: BTreeMap<String, String>,
    minimum: Option<String>,
    total: u64,
) -> io::Result<()> {
    let manifest: Manifest = read_json(output, "manifest.json")?;
    for dep in manifest.dependencies {
        if dependencies.remove(&dep.name) != Some(dep.package_version) {
            return Err(invalid(format!(
                "manifest.json: incorrect or duplicate dependency {}",
                dep.name
            )));
        }
    }
    if let Some(id) = dependencies.keys().next() {
        return Err(invalid(format!("manifest.json: missing dependency {id}")));
    }
    if manifest.package_order_hint != "CUSTOM_SIMOBJECTS_PATCH" {
        return Err(invalid("manifest.json: incorrect package_order_hint"));
    }
    if manifest.minimum_game_version != minimum {
        return Err(invalid("manifest.json: incorrect minimum_game_version"));
    }
    if manifest.total_package_size != total.to_string() {
        return Err(invalid("manifest.json: incorrect total_package_size"));
    }
    Ok(())
}

// None denotes a texture; sidecars carry their source digest.
fn verify_layout(
    output: &Dir,
    mut files: BTreeMap<&str, Option<&str>>,
    report: &mut BuildReport,
) -> io::Result<u64> {
    let layout: Layout = read_json(output, "layout.json")?;
    let mut total = 0u64;
    for row in layout.content {
        let path = row.path.as_str();
        let (path, hash) = files
            .remove_entry(path)
            .ok_or_else(|| invalid(format!("layout.json: unexpected or duplicate path {path}")))?;
        let meta = output.metadata(path)?;
        if row.size != meta.len() {
            return Err(invalid(format!("layout.json: size differs for {path}")));
        }
        if let Some(expected) = hash {
            let mut hash = Sha256::new();
            io::copy(&mut output.open(path)?, &mut hash)?;
            if format!("{:x}", hash.finalize()) != expected {
                return Err(invalid(format!("{path}: sidecar differs from source")));
            }
        } else {
            report.written_textures += 1;
            report.written_texture_bytes = report
                .written_texture_bytes
                .checked_add(meta.len())
                .ok_or_else(|| invalid("texture size overflow"))?;
        }
        if row.date != filetime(&meta)? {
            return Err(invalid(format!("layout.json: date differs for {path}")));
        }
        total = total
            .checked_add(meta.len())
            .ok_or_else(|| invalid("package size overflow"))?;
    }
    if let Some(path) = files.keys().next() {
        return Err(invalid(format!("layout.json: missing {path}")));
    }
    Ok(total)
}

fn verify_bundle<T>(
    sources: &[PathBuf],
    plan: &Plan,
    inventory: &Inventory,
    bundle: &Dir,
    completed: bool,
    verify_payloads: impl FnOnce(&Dir) -> io::Result<T>,
) -> io::Result<(BuildReport, T)> {
    let name = package_name(plan)?;
    let mut tree = BTreeSet::from([
        "plan.json".into(),
        "README.txt".into(),
        format!("{name}/layout.json"),
        format!("{name}/manifest.json"),
    ]);
    if completed {
        tree.insert("build-report.json".into());
    }
    let mut files = BTreeMap::new();
    let mut dependencies = BTreeMap::new();
    let mut minimum = None;
    let mut ids = BTreeSet::new();
    for root in sources {
        let absolute = std::path::absolute(root)?;
        let id = absolute
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid("invalid package ID"))?;
        let rows = plan
            .packages
            .get(id)
            .ok_or_else(|| invalid(format!("missing plan for {id}")))?;
        let package = inventory
            .packages
            .get(id)
            .ok_or_else(|| invalid(format!("missing inventory for {id}")))?;
        if !ids.insert(id.to_owned()) {
            return Err(invalid(format!("duplicate package ID: {id}")));
        }
        let previous = files.len();
        for (path, row) in rows {
            match row.action {
                TextureAction::Blocked => return Err(invalid(format!("blocked: {id}/{path}"))),
                TextureAction::RetainMipTail { .. } => (),
                _ => continue,
            }
            let source = package
                .files
                .get(path)
                .ok_or_else(|| invalid(format!("missing inventory for {id}/{path}")))?;
            let mut add = |path, hash| {
                validate_virtual_path(path).map_err(local)?;
                if files.insert(path, hash).is_some() {
                    return Err(invalid(format!("multiple outputs at {path}")));
                }
                tree.insert(format!("{name}/{path}"));
                Ok(())
            };
            add(path, None)?;
            if let Some(path) = &source.sidecar {
                let file = package
                    .files
                    .get(path)
                    .ok_or_else(|| invalid(format!("missing inventory for {id}/{path}")))?;
                add(path, Some(file.sha256.as_str()))?;
            }
        }
        if files.len() != previous {
            dependencies.insert(id.to_owned(), package.package_version.clone());
            let manifest = package
                .files
                .get("manifest.json")
                .ok_or_else(|| invalid(format!("{id}: missing manifest inventory")))?;
            minimum = minimum.max(game_version(root, manifest)?);
        }
    }
    if files.is_empty() || ids.len() != inventory.packages.len() || ids.len() != plan.packages.len()
    {
        return Err(invalid(
            "empty overlay or selected package set differs from approved snapshot",
        ));
    }
    check_tree(bundle, tree)?;
    if read_json::<Plan>(bundle, "plan.json")? != *plan {
        return Err(invalid("plan.json differs from approved plan"));
    }
    let output = bundle.open_dir(&name)?;
    let guard = verify_payloads(&output)?;
    let mut report = BuildReport {
        schema_version: SCHEMA_VERSION,
        source_fingerprint: plan.source_fingerprint.clone(),
        written_textures: 0,
        written_texture_bytes: 0,
        validation: Validation::default(),
    };
    let total = verify_layout(&output, files, &mut report)?;
    verify_manifest(
        &output,
        dependencies,
        minimum.map(|(_, version)| version),
        total,
    )?;
    report.validation.structural = ValidationStatus::Passed;
    Ok((report, guard))
}

fn compare(
    output: &Dir,
    path: &str,
    source: &File,
    first: u32,
    target: Dimensions,
    check: &impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    let compare = || {
        let mut src = Ktx2::read(source)?;
        let mut dst = Ktx2::read(output.open(path)?)?;
        src.verify_tail(&mut dst, first, target, check)
    };
    compare().map_err(|e: io::Error| io::Error::new(e.kind(), format!("{path}: {e}")))
}

fn verify_guarded(
    sources: &[PathBuf],
    plan: &Plan,
    output: &Dir,
    check: &impl Fn() -> io::Result<()>,
) -> io::Result<GuardedScan> {
    // Compare using the very source handle being hashed and guarded through publication.
    let mut detail = None;
    let scan = inventory::scan_guarded(
        sources,
        |path, _| check().map_err(|_| InventoryError::at("verification cancelled", path)),
        |id, path, _, input| {
            if let Some(row) = plan.packages.get(id).and_then(|rows| rows.get(path))
                && let TextureAction::RetainMipTail {
                    first_level,
                    target,
                } = row.action
                && let Err(e) = compare(output, path, input, first_level, target, check)
            {
                detail = Some(e);
                return Err(InventoryError::at("retained mip verification failed", path));
            }
            Ok(())
        },
    )
    .map_err(|e| detail.unwrap_or_else(|| local(e)))?;
    if scan.fingerprint != plan.source_fingerprint {
        return Err(invalid("source fingerprint differs from approved snapshot"));
    }
    Ok(scan)
}

pub(crate) fn verify_stage(
    sources: &[PathBuf],
    plan: &Plan,
    inventory: &Inventory,
    bundle: &Dir,
    check: impl Fn() -> io::Result<()>,
) -> io::Result<(BuildReport, GuardedScan)> {
    check()?;
    let (mut report, scan) = verify_bundle(sources, plan, inventory, bundle, false, |output| {
        verify_guarded(sources, plan, output, &check)
    })?;
    report.validation.full_source_hashes = ValidationStatus::Passed;
    Ok((report, scan))
}

/// Verify an existing bundle without writing to it. Supply the original inventory
/// and approved plan. Full verification additionally rehashes every inventoried input.
pub fn verify_completed(
    sources: &[PathBuf],
    approved: &Plan,
    inventory: &Inventory,
    bundle: &Path,
    full_source_hashes: bool,
) -> io::Result<BuildReport> {
    inventory::validate_roots(sources, &[bundle.to_owned()]).map_err(local)?;
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &inventory.packages)?;
    if inventory.source_fingerprint != approved.source_fingerprint
        || format!("{:x}", hash.finalize()) != approved.source_fingerprint
    {
        return Err(invalid("inventory differs from approved snapshot"));
    }
    let mut replacements = Vec::new();
    for (id, rows) in &approved.packages {
        for (path, row) in rows {
            if matches!(row.action, TextureAction::RetainMipTail { .. }) {
                replacements.push((id.as_str(), path.as_str()));
            }
        }
    }
    inventory::validate_overlay_mapping(inventory, &replacements).map_err(local)?;
    let bundle = Dir::open_ambient_dir(bundle, ambient_authority())?;
    let (mut report, scan) =
        verify_bundle(sources, approved, inventory, &bundle, true, |output| {
            if full_source_hashes {
                return verify_guarded(sources, approved, output, &|| Ok(())).map(Some);
            }
            for root in sources {
                let absolute = std::path::absolute(root)?;
                let id = absolute
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| invalid("invalid package ID"))?;
                let rows = approved
                    .packages
                    .get(id)
                    .ok_or_else(|| invalid(format!("missing plan for {id}")))?;
                for (path, row) in rows {
                    if let TextureAction::RetainMipTail {
                        first_level,
                        target,
                    } = row.action
                    {
                        let src = open_source_file(root, path).map_err(local)?;
                        compare(output, path, &src, first_level, target, &|| Ok(()))?;
                    }
                }
            }
            Ok(None)
        })?;
    if let Some(scan) = scan {
        scan.check_stamps(|| false).map_err(local)?;
        report.validation.full_source_hashes = ValidationStatus::Passed;
    }
    let saved: BuildReport = read_json(&bundle, "build-report.json")?;
    if saved.source_fingerprint != report.source_fingerprint
        || saved.written_textures != report.written_textures
        || saved.written_texture_bytes != report.written_texture_bytes
        || saved.validation.native_converter != ValidationStatus::NotRun
        || saved.validation.simulator != ValidationStatus::NotRun
    {
        return Err(invalid(
            "build-report.json differs from verified mip-only output",
        ));
    }
    Ok(report)
}
