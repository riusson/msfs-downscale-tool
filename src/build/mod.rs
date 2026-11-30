//! Build an inactive local bundle from an approved Aggressive preview.
mod platform;

use crate::formats::ktx2::Ktx2;
use crate::inventory::{self, InventoryError, open_source_file, validate_roots};
use crate::models::{BuildReport, Inventory, Plan, SCHEMA_VERSION, TextureAction};
use crate::planning::aggressive_snapshot;
use cap_tempfile::{
    TempDir, ambient_authority,
    cap_std::fs::{Dir, OpenOptions},
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn local(error: InventoryError) -> io::Error {
    let detail = match (&error.local_package, &error.local_path) {
        (Some(id), Some(path)) => format!("{id}/{path}: {error}"),
        (_, Some(path)) => format!("{path}: {error}"),
        _ => error.to_string(),
    };
    invalid(detail)
}

fn new_file(dir: &Dir, path: &str) -> io::Result<File> {
    if let Some(parent) = Path::new(path)
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
    {
        dir.create_dir_all(parent)?;
    }
    Ok(dir
        .open_with(path, OpenOptions::new().write(true).create_new(true))?
        .into_std())
}

fn write_bytes(dir: &Dir, path: &str, bytes: &[u8]) -> io::Result<()> {
    let mut file = new_file(dir, path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn write_json(dir: &Dir, path: &str, value: &impl Serialize) -> io::Result<()> {
    let mut file = io::BufWriter::new(new_file(dir, path)?);
    serde_json::to_writer_pretty(&mut file, value)?;
    file.flush()?;
    file.get_ref().sync_all()
}

#[derive(Serialize)]
struct LayoutEntry<'a> {
    path: &'a str,
    size: u64,
    date: u64,
}

fn entry<'a>(dir: &Dir, path: &'a str) -> io::Result<LayoutEntry<'a>> {
    let meta = dir.metadata(path)?;
    let age = meta
        .modified()?
        .into_std()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    let date = u64::try_from(age.as_nanos() / 100 + 116_444_736_000_000_000)
        .map_err(|_| invalid("layout FILETIME out of range"))?;
    Ok(LayoutEntry {
        path,
        size: meta.len(),
        date,
    })
}

// Use the contributing manifests' highest declared minimum, comparing version
// components numerically. Do not copy vendor metadata into the overlay.
fn game_version(
    root: &Path,
    inventory: &crate::models::SourceFile,
) -> io::Result<Option<(Vec<u32>, String)>> {
    let mut bytes = Vec::new();
    open_source_file(root, "manifest.json")
        .map_err(local)?
        .take(inventory.size + 1)
        .read_to_end(&mut bytes)?;
    if format!("{:x}", Sha256::digest(&bytes)) != inventory.sha256 {
        return Err(invalid("manifest.json changed since preview"));
    }
    let manifest: Value =
        serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))?;
    let Some(value) = manifest.get("minimum_game_version") else {
        return Ok(None);
    };
    let text = value
        .as_str()
        .ok_or_else(|| invalid("invalid minimum_game_version"))?;
    let numbers = text
        .split('.')
        .map(str::parse)
        .collect::<Result<Vec<u32>, _>>()
        .map_err(|_| invalid("invalid minimum_game_version"))?;
    Ok(Some((numbers, text.into())))
}

fn required_space(plan: &Plan, inventory: &Inventory) -> io::Result<u64> {
    // Include the saved preview, metadata, layout paths and per-entry slack.
    let mut bytes = 64 * 1024 + serde_json::to_vec_pretty(plan)?.len() as u64;
    let mut changed = false;
    for (id, rows) in &plan.packages {
        let package = &inventory.packages[id];
        bytes = bytes.saturating_add(package.files["manifest.json"].size);
        for (path, row) in rows {
            if row.action == TextureAction::Blocked {
                return Err(invalid(format!("blocked: {id}/{path}: {}", row.reason)));
            }
            if !matches!(row.action, TextureAction::RetainMipTail { .. }) {
                continue;
            }
            changed = true;
            let file = &package.files[path];
            let payload = row
                .payload_estimate
                .as_ref()
                .ok_or_else(|| invalid("missing mip estimate"))?;
            // The retained container needs no larger index or metadata than its source.
            let size = file.size - payload.source_payload_bytes + payload.result_payload_bytes;
            bytes = bytes
                .saturating_add(size)
                .saturating_add(path.len() as u64 + 8192);
            if let Some(sidecar) = &file.sidecar {
                bytes = bytes
                    .saturating_add(package.files[sidecar].size)
                    .saturating_add(sidecar.len() as u64 + 8192);
            }
        }
    }
    if !changed {
        return Err(invalid("no textures to replace"));
    }
    Ok(bytes)
}

fn digest(dir: &Dir, path: &str) -> io::Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut dir.open(path)?, &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

// Anchor creation to the existing, resolved prefix. If a missing component
// appears concurrently, fail instead of following a newly installed link.
fn materialize(path: &Path) -> io::Result<Dir> {
    let (existing, missing) = inventory::resolved_root(path, true).map_err(local)?;
    let mut dir = Dir::open_ambient_dir(existing, ambient_authority())?;
    for name in missing.iter() {
        dir.create_dir(name)?;
        dir = dir.open_dir(name)?;
    }
    platform::check_directory(&dir, path)?;
    Ok(dir)
}

/// The destination is a new bundle directory. Its parent and `work` must
/// be on the same local filesystem for an atomic, no-replace publication.
/// `cancelled` is checked during scans, between writes and before publication.
pub fn build_aggressive(
    sources: &[PathBuf],
    approved: &Plan,
    destination: &Path,
    work: &Path,
    cancelled: impl Fn() -> bool,
) -> io::Result<BuildReport> {
    build(
        sources,
        approved,
        destination,
        work,
        |_| cancelled(),
        platform::available,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Checkpoint {
    Building,
    CheckingSourceStamp,
    BeforePublish,
}

fn build(
    sources: &[PathBuf],
    approved: &Plan,
    destination: &Path,
    work: &Path,
    cancelled: impl Fn(Checkpoint) -> bool,
    available: impl FnOnce(&Dir) -> io::Result<u64>,
) -> io::Result<BuildReport> {
    let writable = [destination.to_owned(), work.to_owned()];
    validate_roots(sources, &writable).map_err(local)?;
    let destination = std::path::absolute(destination)?;
    let name = destination
        .file_name()
        .ok_or_else(|| invalid("missing destination name"))?;
    let parent_path = destination
        .parent()
        .ok_or_else(|| invalid("missing destination parent"))?;
    match fs::symlink_metadata(&destination) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    let check = |checkpoint| {
        if cancelled(checkpoint) {
            Err(io::Error::other("build cancelled"))
        } else {
            Ok(())
        }
    };
    let on_chunk = |path: &str, _: usize| {
        if cancelled(Checkpoint::Building) {
            Err(InventoryError::at("build cancelled", path))
        } else {
            Ok(())
        }
    };

    check(Checkpoint::Building)?;
    let (fresh, inventory) = aggressive_snapshot(sources, approved.max_dimension, on_chunk)
        .map_err(|e| match e {
            crate::planning::PlanError::Scan(e) => local(e),
            _ => invalid(e.to_string()),
        })?;
    if fresh != *approved {
        return Err(invalid(
            "approved plan differs from current Aggressive preview",
        ));
    }
    let required = required_space(&fresh, &inventory)?;
    validate_roots(sources, &writable).map_err(local)?;
    let work = materialize(&std::path::absolute(work)?)?;
    let parent = materialize(parent_path)?;
    validate_roots(sources, &writable).map_err(local)?;
    if platform::volume_id(&work)? != platform::volume_id(&parent)? {
        return Err(io::Error::new(
            io::ErrorKind::CrossesDevices,
            "choose a work directory and destination parent on the same filesystem",
        ));
    }
    let available = available(&work)?;
    if required > available {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            format!("build requires {required} bytes; {available} available"),
        ));
    }

    // A fresh capability-owned directory scopes writes and cleanup. The marker
    // stays in its parent throughout publication, even if the process crashes.
    let stage = TempDir::new_in(&work)?;
    #[cfg(unix)]
    rustix::fs::chmodat(
        &*stage,
        ".",
        rustix::fs::Mode::RWXU,
        rustix::fs::AtFlags::empty(),
    )?;
    write_bytes(&stage, "INCOMPLETE", b"Staging only. Do not install.\n")?;
    stage.create_dir("bundle")?;
    let bundle = stage.open_dir("bundle")?;
    let package_name = format!(
        "msfs-downscale-{}-{}",
        fresh.max_dimension,
        &fresh.source_fingerprint[..16]
    );
    if inventory
        .packages
        .keys()
        .any(|id| id.eq_ignore_ascii_case(&package_name))
    {
        return Err(invalid("generated package identifier matches a source"));
    }
    bundle.create_dir(&package_name)?;
    let output = bundle.open_dir(&package_name)?;
    let report = write_package(sources, &fresh, &inventory, &output, || {
        check(Checkpoint::Building)
    })?;
    write_json(&bundle, "build-report.json", &report)?;
    write_json(&bundle, "plan.json", &fresh)?;
    write_bytes(
        &bundle,
        "README.txt",
        format!(
            "Close MSFS. Keep the base packages enabled. Disable competing texture overlays.\n\
        Use your add-on manager to enable the {package_name} folder, then restart MSFS.\n\
        To roll back, close MSFS, disable this overlay and restart. Rebuild after source updates.\n\
        See plan.json for changes and exclusions. Simulator loading has not been verified.\n"
        )
        .as_bytes(),
    )?;

    let verified_sources = verify_staged(sources, &fresh, &inventory, &output, on_chunk)?;
    check(Checkpoint::Building)?;
    verified_sources
        .check_stamps(|| cancelled(Checkpoint::CheckingSourceStamp))
        .map_err(local)?;
    drop(output);
    platform::publish(&stage, bundle, &parent, name, || {
        check(Checkpoint::BeforePublish)?;
        validate_roots(sources, &writable).map_err(local)?;
        platform::check_directory(&work, &writable[1])?;
        platform::check_directory(&parent, parent_path)
    })
    .map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("cannot publish new bundle (same filesystem required): {e}"),
        )
    })?;
    drop(verified_sources);
    Ok(report)
}

fn stage_file<'a>(
    source: &Path,
    output: &Dir,
    path: &'a str,
    write: impl FnOnce(File, &mut File) -> io::Result<()>,
) -> io::Result<LayoutEntry<'a>> {
    let input = open_source_file(source, path).map_err(local)?;
    let stage = || {
        let mut file = new_file(output, path)?;
        write(input, &mut file)?;
        file.sync_all()?;
        drop(file);
        entry(output, path)
    };
    stage().map_err(|e| io::Error::new(e.kind(), format!("stage {path}: {e}")))
}

fn write_package(
    sources: &[PathBuf],
    fresh: &Plan,
    inventory: &Inventory,
    output: &Dir,
    check: impl Fn() -> io::Result<()>,
) -> io::Result<BuildReport> {
    let mut report = BuildReport {
        schema_version: SCHEMA_VERSION,
        source_fingerprint: fresh.source_fingerprint.clone(),
        written_textures: 0,
        written_texture_bytes: 0,
    };
    let mut layout = Vec::new();
    let mut dependencies = BTreeMap::new();
    let mut minimum = None;
    for source in sources {
        let absolute = std::path::absolute(source)?;
        let id = absolute
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid("missing package identifier"))?;
        let package = inventory
            .packages
            .get(id)
            .ok_or_else(|| invalid("selected package changed"))?;
        let previous_count = report.written_textures;
        for (path, row) in &fresh.packages[id] {
            let TextureAction::RetainMipTail { first_level, .. } = row.action else {
                continue;
            };
            check()?;
            let item = stage_file(source, output, path, |input, file| {
                Ktx2::read(input)?.write_mip_tail(first_level, file)
            })?;
            report.written_textures += 1;
            report.written_texture_bytes += item.size;
            layout.push(item);
            if let Some(sidecar) = &package.files[path].sidecar {
                layout.push(stage_file(source, output, sidecar, |input, file| {
                    let size = package.files[sidecar].size;
                    if io::copy(&mut input.take(size.saturating_add(1)), file)? != size {
                        return Err(invalid("sidecar size changed"));
                    }
                    Ok(())
                })?);
            }
        }
        if report.written_textures != previous_count {
            dependencies.insert(id.to_owned(), &package.package_version);
            minimum = minimum.max(game_version(source, &package.files["manifest.json"])?);
        }
    }
    layout.sort_unstable_by_key(|e| e.path);
    let total: u64 = layout.iter().map(|e| e.size).sum();
    write_json(output, "layout.json", &json!({ "content": layout }))?;
    let deps: Vec<_> = dependencies
        .into_iter()
        .map(|(name, version)| json!({"name": name, "package_version": version}))
        .collect();
    let mut manifest = json!({
        "dependencies": deps, "content_type": "MISC", "package_version": "1.0.0",
        "title": format!("Local Aggressive {} texture overlay", fresh.max_dimension),
        "creator": "MSFS Downscale Tool", "package_order_hint": "CUSTOM_SIMOBJECTS_PATCH",
        "total_package_size": total.to_string()
    });
    if let Some((_, version)) = minimum {
        manifest["minimum_game_version"] = version.into();
    }
    write_json(output, "manifest.json", &manifest)?;
    Ok(report)
}

fn verify_staged(
    sources: &[PathBuf],
    fresh: &Plan,
    inventory: &Inventory,
    output: &Dir,
    on_chunk: impl FnMut(&str, usize) -> inventory::Result<()>,
) -> io::Result<inventory::GuardedScan> {
    // Compare the actual staged bytes to the mip tail regenerated from the
    // handle being fingerprinted. A transient source swap cannot mix versions.
    let snapshot = inventory::scan_guarded(sources, on_chunk, |id, path, _, input| {
        let Some(row) = fresh.packages.get(id).and_then(|p| p.get(path)) else {
            return Ok(());
        };
        let TextureAction::RetainMipTail { first_level, .. } = row.action else {
            return Ok(());
        };
        let mut expected = Sha256::new();
        Ktx2::read(input)
            .and_then(|mut k| k.write_mip_tail(first_level, &mut expected))
            .map_err(|_| InventoryError::at("cannot verify source mip tail", path))?;
        let actual = digest(output, path)
            .map_err(|_| InventoryError::at("cannot read staged texture", path))?;
        if actual != format!("{:x}", expected.finalize()) {
            return Err(InventoryError::at(
                "staged mip tail differs from source",
                path,
            ));
        }
        let files = &inventory.packages[id].files;
        if let Some(sidecar) = &files[path].sidecar {
            let actual = digest(output, sidecar)
                .map_err(|_| InventoryError::at("cannot read staged sidecar", sidecar))?;
            if actual != files[sidecar].sha256 {
                return Err(InventoryError::at(
                    "staged sidecar differs from source",
                    sidecar,
                ));
            }
        }
        Ok(())
    })
    .map_err(local)?;
    if snapshot.fingerprint != fresh.source_fingerprint {
        return Err(invalid("source changed during build"));
    }
    Ok(snapshot)
}

#[cfg(test)]
mod tests;
