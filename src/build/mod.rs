//! Build an inactive local bundle from an approved Aggressive preview.
mod platform;

use crate::converter::{Converter, ConverterInput};
use crate::formats::ktx2::{Ktx2, mip_payload_bytes};
use crate::inventory::{self, InventoryError, Root, open_source_file, validate_roots};
use crate::models::{BuildReport, Inventory, Plan, SourceFile, TextureAction};
use crate::planning::aggressive_snapshot;
use crate::validation;
use cap_tempfile::cap_std::fs::{Dir, OpenOptions};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

pub(crate) fn local(error: InventoryError) -> io::Error {
    invalid(error.local_detail())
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

#[cfg(windows)]
use crate::converter::private_temp_dir;

#[cfg(not(windows))]
fn private_temp_dir(parent: &Dir) -> io::Result<cap_tempfile::TempDir> {
    let dir = cap_tempfile::TempDir::new_in(parent)?;
    #[cfg(unix)]
    rustix::fs::chmodat(
        &*dir,
        ".",
        rustix::fs::Mode::RWXU,
        rustix::fs::AtFlags::empty(),
    )?;
    Ok(dir)
}

#[derive(Serialize)]
struct LayoutEntry<'a> {
    path: &'a str,
    size: u64,
    date: u64,
}

fn entry<'a>(dir: &Dir, path: &'a str) -> io::Result<LayoutEntry<'a>> {
    let meta = dir.metadata(path)?;
    Ok(LayoutEntry {
        path,
        size: meta.len(),
        date: filetime(&meta)?,
    })
}

pub(crate) fn filetime(meta: &cap_tempfile::cap_std::fs::Metadata) -> io::Result<u64> {
    let age = meta
        .modified()?
        .into_std()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    u64::try_from(age.as_nanos() / 100 + 116_444_736_000_000_000)
        .map_err(|_| invalid("layout FILETIME out of range"))
}

// Use the contributing manifests' highest declared minimum, comparing version
// components numerically. Do not copy vendor metadata into the overlay.
pub(crate) fn game_version(
    root: &Path,
    inventory: &crate::models::SourceFile,
) -> io::Result<Option<(Vec<u32>, String)>> {
    read_game_version(
        open_source_file(root, "manifest.json").map_err(local)?,
        inventory,
    )
}

fn read_game_version(
    file: File,
    inventory: &crate::models::SourceFile,
) -> io::Result<Option<(Vec<u32>, String)>> {
    let mut bytes = Vec::new();
    file.take(inventory.size.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if format!("{:x}", Sha256::digest(&bytes)) != inventory.sha256 {
        return Err(invalid("manifest.json changed since preview"));
    }
    #[derive(Deserialize)]
    struct Manifest {
        #[serde(default, deserialize_with = "present_version")]
        minimum_game_version: Option<String>,
    }
    // Only an absent field is optional. A present null must fail like any other non-string.
    fn present_version<'de, D: serde::Deserializer<'de>>(
        de: D,
    ) -> Result<Option<String>, D::Error> {
        String::deserialize(de).map(Some)
    }
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let text = std::str::from_utf8(bytes).map_err(|_| invalid("manifest.json: invalid UTF-8"))?;
    if !text.trim_start().starts_with('{') {
        return Err(invalid("manifest.json: expected a JSON object"));
    }
    let manifest: Manifest = serde_json::from_str(text)
        .map_err(|_| invalid("manifest.json: invalid JSON or invalid minimum_game_version"))?;
    let Some(text) = manifest.minimum_game_version else {
        return Ok(None);
    };
    let numbers = text
        .split('.')
        .map(str::parse)
        .collect::<Result<Vec<u32>, _>>()
        .map_err(|_| invalid("manifest.json: invalid minimum_game_version"))?;
    Ok(Some((numbers, text)))
}

fn required_space(plan: &Plan, inventory: &Inventory) -> io::Result<(u64, u64)> {
    let mut bytes = 64 * 1024u64;
    let mut changed = false;
    let mut scratch = 0u64;
    for (id, rows) in &plan.packages {
        let package = &inventory.packages[id];
        bytes = bytes.saturating_add(package.files["manifest.json"].size);
        for (path, row) in rows {
            if row.action == TextureAction::Blocked {
                return Err(invalid_input(format!(
                    "blocked: {id}/{path}: {}",
                    row.reason
                )));
            }
            if !row.action.writes_texture() {
                continue;
            }
            changed = true;
            let file = &package.files[path];
            let payload = row
                .payload_estimate
                .as_ref()
                .ok_or_else(|| invalid("missing mip estimate"))?;
            if let TextureAction::Resize {
                mip_count,
                source_level,
                ..
            } = row.action
            {
                bytes = bytes.saturating_add(u64::from(mip_count) * 24 + 16);
                // One source level and all result levels coexist in two DX10 DDS files.
                scratch = scratch.max(
                    mip_payload_bytes(&package.textures[path], source_level)?
                        .saturating_add(payload.result_payload_bytes)
                        .saturating_add(2 * crate::formats::dds::HEADER_BYTES as u64 + 8192),
                );
            }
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
        return Err(invalid_input("no textures to replace"));
    }
    Ok((bytes, scratch))
}

struct Space<'a> {
    path: &'a Path,
    required: u64,
    available: u64,
}

impl Space<'_> {
    fn check(&self, purpose: &str) -> io::Result<()> {
        if self.required > self.available {
            return Err(io::Error::new(
                io::ErrorKind::StorageFull,
                format!(
                    "{purpose} at {} requires {} bytes; {} bytes available",
                    self.path.display(),
                    self.required,
                    self.available
                ),
            ));
        }
        Ok(())
    }
}

fn check_resize_space(
    output: &Space,
    mut scratch: Space,
    exe: u64,
    shared: bool,
) -> io::Result<()> {
    scratch.required = scratch.required.saturating_add(exe);
    if shared {
        scratch.required = scratch.required.saturating_add(output.required);
        scratch.available = scratch.available.min(output.available);
        scratch.check("output and converter scratch on shared volume")
    } else {
        output.check("staged output")?;
        scratch.check("converter scratch")
    }
}

fn materialize(root: &Root) -> io::Result<Dir> {
    root.check_location().map_err(local)?;
    let mut dir = root.dir.try_clone()?;
    for name in root.missing.iter() {
        dir = platform::create_or_open_child(&dir, name)?;
    }
    platform::check_directory(&dir, &root.spelling)?;
    Ok(dir)
}

fn check_publish_volume(work: &Dir, parent: &Dir) -> io::Result<()> {
    if platform::volume_id(work)? != platform::volume_id(parent)? {
        return Err(io::Error::new(
            io::ErrorKind::CrossesDevices,
            "choose a work directory and destination parent on the same filesystem (same mount on Linux)",
        ));
    }
    Ok(())
}

pub fn log_directory() -> io::Result<PathBuf> {
    let absolute_env = |key| {
        std::env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    #[cfg(windows)]
    let state = absolute_env("LOCALAPPDATA");
    #[cfg(not(windows))]
    let state = absolute_env("XDG_STATE_HOME")
        .or_else(|| absolute_env("HOME").map(|p| p.join(".local/state")));
    state
        .map(|p| p.join("msfs-downscale/logs"))
        .ok_or_else(|| invalid_input("cannot locate the per-user msfs-downscale log directory"))
}

/// Check the proposed build paths without creating them or reading package contents.
pub fn preflight_build(sources: &[PathBuf], destination: &Path, work: &Path) -> io::Result<()> {
    prepare_roots(sources, destination, work, &log_directory()?).map(|_| ())
}

fn prepare_roots(
    sources: &[PathBuf],
    destination: &Path,
    work: &Path,
    logs: &Path,
) -> io::Result<(Vec<Root>, [Root; 3])> {
    let open = |p| Root::open(p, true).map_err(|e| invalid_input(e.local_detail()));
    let writable = [open(destination)?, open(work)?, open(logs)?];
    let held_sources = inventory::checked_sources(sources, &writable)
        .map_err(|e| invalid_input(e.local_detail()))?;
    let [output, work, _] = &writable;
    let absolute = &output.spelling;
    if sources.iter().filter_map(|s| s.file_name()).any(|source| {
        absolute
            .file_name()
            .is_some_and(|name| source.eq_ignore_ascii_case(name))
    }) {
        return Err(invalid_input(
            "choose an output package name different from the source packages",
        ));
    }
    for path in [absolute, &output.existing.join(&output.missing)] {
        if path
            .ancestors()
            .skip(1)
            .filter_map(Path::file_name)
            .any(|s| {
                [
                    "Community",
                    "Community2024",
                    "Official",
                    "Official2020",
                    "Official2024",
                ]
                .iter()
                .any(|name| s.eq_ignore_ascii_case(name))
            })
        {
            return Err(invalid_input(
                "choose a save location outside simulator-managed folders so the pack stays inactive",
            ));
        }
    }
    if output.missing.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "output already exists: {}; choose a new bundle directory",
                destination.display()
            ),
        ));
    }
    check_publish_volume(&work.dir, &output.dir)?;
    // Publication creates the last output component with a no-replace rename.
    let [mut parent, work, logs] = writable;
    parent.spelling.pop();
    parent.missing.pop();
    Ok((held_sources, [parent, work, logs]))
}

/// SHA-256 of the compact, deterministically ordered plan JSON used by preview.
pub fn plan_id(plan: &Plan) -> io::Result<String> {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, plan)?;
    Ok(format!("{:x}", hash.finalize()))
}

pub(crate) fn resized_digest(hashes: &BTreeMap<String, String>) -> io::Result<String> {
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, hashes)?;
    Ok(format!("{:x}", digest.finalize()))
}

pub(crate) fn manifest_description(plan: &Plan) -> io::Result<String> {
    Ok(format!("MSFS Downscale Tool plan: {}", plan_id(plan)?))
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
    build_aggressive_by_id(
        sources,
        approved.max_dimension,
        &plan_id(approved)?,
        destination,
        work,
        cancelled,
    )
}

/// Build only if the fresh pre-stage snapshot matches the ID reviewed in preview.
pub fn build_aggressive_by_id(
    sources: &[PathBuf],
    max_dimension: u32,
    expected_id: &str,
    destination: &Path,
    work: &Path,
    cancelled: impl Fn() -> bool,
) -> io::Result<BuildReport> {
    build_with_progress(
        sources,
        max_dimension,
        expected_id,
        destination,
        work,
        None,
        |_| cancelled(),
    )
}

/// Query the pinned backend without launching it. Each vkFormat is supported as
/// both input and output; the planner also checks the texture's transfer/alpha flags.
pub fn converter_formats(texconv: Option<&Path>) -> io::Result<&'static [u32]> {
    ConverterInput::detect(texconv)?;
    Ok(&[133, 137, 139, 142, 145])
}

/// The explicit converter path is only inspected if the approved plan needs a resize.
pub fn build_with_texconv(
    sources: &[PathBuf],
    max_dimension: u32,
    expected_id: &str,
    destination: &Path,
    work: &Path,
    texconv: Option<&Path>,
    cancelled: impl Fn() -> bool,
) -> io::Result<BuildReport> {
    build_with_progress(
        sources,
        max_dimension,
        expected_id,
        destination,
        work,
        texconv,
        |_| cancelled(),
    )
}

pub(crate) fn build_with_progress(
    sources: &[PathBuf],
    max_dimension: u32,
    expected_id: &str,
    destination: &Path,
    work: &Path,
    texconv: Option<&Path>,
    checkpoint: impl Fn(BuildPhase) -> bool,
) -> io::Result<BuildReport> {
    build(
        sources,
        (max_dimension, expected_id),
        destination,
        work,
        || ConverterInput::detect(texconv),
        checkpoint,
        platform::available,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BuildPhase {
    CheckingPlan,
    Staging,
    Verifying,
    CheckingSourceStamp,
    BeforePublish,
}

fn build(
    sources: &[PathBuf],
    (max_dimension, expected_id): (u32, &str),
    destination: &Path,
    work: &Path,
    load: impl FnOnce() -> io::Result<ConverterInput>,
    cancelled: impl Fn(BuildPhase) -> bool,
    available: impl Fn(&Dir) -> io::Result<u64>,
) -> io::Result<BuildReport> {
    let log_path = log_directory()?;
    let (held_sources, [parent_root, work_root, logs_root]) =
        prepare_roots(sources, destination, work, &log_path)?;
    let writable = [destination.to_owned(), work.to_owned(), log_path.clone()];
    let name = destination
        .file_name()
        .ok_or_else(|| invalid("missing destination name"))?;
    let parent_path = &parent_root.spelling;
    let check = |checkpoint| {
        if cancelled(checkpoint) {
            Err(io::Error::other("build cancelled"))
        } else {
            Ok(())
        }
    };
    let on_chunk = |path: &str, _: usize| {
        if cancelled(BuildPhase::CheckingPlan) {
            Err(InventoryError::at("build cancelled", path))
        } else {
            Ok(())
        }
    };

    check(BuildPhase::CheckingPlan)?;
    let (fresh, inventory) =
        aggressive_snapshot(sources, max_dimension, on_chunk).map_err(|e| match e {
            crate::planning::PlanError::Scan(e) => invalid_input(e.local_detail()),
            _ => invalid_input(e.to_string()),
        })?;
    let (required, scratch) = required_space(&fresh, &inventory)?;
    if plan_id(&fresh)? != expected_id {
        return Err(invalid_input(
            "plan ID differs; run preview again and review its changes",
        ));
    }
    let mut converter = None;
    if let Some((path, _)) = fresh
        .packages
        .values()
        .flatten()
        .find(|(_, row)| matches!(row.action, TextureAction::Resize { .. }))
    {
        converter =
            Some(load().map_err(|e| io::Error::new(e.kind(), format!("blocked: {path}: {e}")))?);
    }
    check(BuildPhase::Staging)?;
    validate_roots(sources, &writable).map_err(local)?;
    let work = materialize(&work_root)?;
    let parent = materialize(&parent_root)?;
    validate_roots(sources, &writable).map_err(local)?;
    check_publish_volume(&work, &parent)?;
    let output_space = Space {
        path: &writable[1],
        required,
        available: available(&work)?,
    };
    let converter = if let Some(input) = converter {
        Some(input.prepare(sources, &work, |dir, exe| {
            #[cfg(windows)]
            let path = crate::inventory::windows::final_path(
                &dir.try_clone()?.into_std_file(),
                windows_sys::Win32::Storage::FileSystem::VOLUME_NAME_DOS,
            )?;
            #[cfg(not(windows))]
            let path = &writable[1]; // Only the test converter runs here, under work.
            check_resize_space(
                &output_space,
                Space {
                    path: path.as_path(),
                    required: scratch,
                    available: available(dir)?,
                },
                exe,
                platform::volume_id(dir)? == platform::volume_id(&work)?,
            )
        })?)
    } else {
        output_space.check("staged output")?;
        None
    };

    let converter_id = converter.as_ref().map(|c| c.id().into());
    // A fresh capability-owned directory scopes writes and cleanup. The marker
    // stays in its parent throughout publication, even if the process crashes.
    let staged: io::Result<_> = (|| {
        let stage = private_temp_dir(&work)?;
        write_bytes(&stage, "INCOMPLETE", b"Staging only. Do not install.\n")?;
        stage.create_dir("package")?;
        let output = stage.open_dir("package")?;
        let resized = write_package(
            &held_sources,
            &fresh,
            &inventory,
            &output,
            &stage,
            converter.as_ref(),
            || check(BuildPhase::Staging),
        )?;
        Ok((stage, output, resized))
    })();
    let cleanup = converter.map_or(Ok(()), Converter::close);
    let (stage, output, resized) = staged.map_err(|build| match &cleanup {
        Err(cleanup) => io::Error::new(build.kind(), format!("{build}; {cleanup}")),
        Ok(()) => build,
    })?;
    cleanup?;
    let (mut report, verified_sources) =
        validation::verify_stage(sources, &fresh, &inventory, &output, || {
            check(BuildPhase::Verifying)
        })?;
    if report.resized_sha256 != resized {
        return Err(invalid("resized output changed during staging"));
    }
    report.converter = converter_id;
    if report.converter.as_deref() == Some(crate::converter::PIN) {
        report.validation.native_converter = crate::models::ValidationStatus::Passed;
    }
    let save_records = || -> io::Result<_> {
        validate_roots(sources, &writable).map_err(local)?;
        let logs = materialize(&logs_root)?;
        validate_roots(sources, &writable).map_err(local)?;
        let records = private_temp_dir(&logs)?;
        write_json(&records, "plan.json", &fresh)?;
        write_json(&records, "build-report.json", &report)?;
        Ok((logs, records))
    };
    let (logs, records) = save_records().map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("save build records in {}: {e}", log_path.display()),
        )
    })?;
    check(BuildPhase::Verifying)?;
    verified_sources
        .check_stamps(|| cancelled(BuildPhase::CheckingSourceStamp))
        .map_err(local)?;
    platform::publish(&stage, output, &parent, name, || {
        check(BuildPhase::BeforePublish)?;
        validate_roots(sources, &writable).map_err(local)?;
        platform::check_directory(&work, &writable[1])?;
        platform::check_directory(&logs, &log_path)?;
        platform::check_directory(&parent, parent_path)
    })
    .map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("cannot publish new bundle (same filesystem required): {e}"),
        )
    })?;
    drop(verified_sources);
    #[cfg(not(windows))]
    records.into_dir()?;
    #[cfg(windows)]
    records.persist();
    Ok(report)
}

fn stage_file<'a>(
    source: &Root,
    output: &Dir,
    path: &'a str,
    write: impl FnOnce(File, &mut File) -> io::Result<()>,
) -> io::Result<LayoutEntry<'a>> {
    let input = source.source_file(path).map_err(local)?;
    let stage = || {
        let mut file = new_file(output, path)?;
        write(input, &mut file)?;
        file.sync_all()?;
        drop(file);
        entry(output, path)
    };
    stage().map_err(|e| io::Error::new(e.kind(), format!("stage {path}: {e}")))
}

fn read_resize_source(
    mut input: File,
    expected: &SourceFile,
    check: &impl Fn() -> io::Result<()>,
) -> io::Result<Ktx2<File>> {
    if input.metadata()?.len() != expected.size {
        return Err(invalid("resize source size changed since preview"));
    }
    input.rewind()?;
    let mut hash = Sha256::new();
    let mut remaining = expected.size;
    let mut buf = [0; 64 * 1024];
    while remaining > 0 {
        check()?;
        let len = remaining.min(buf.len() as u64) as usize;
        input.read_exact(&mut buf[..len])?;
        hash.update(&buf[..len]);
        remaining -= len as u64;
    }
    if input.read(&mut buf[..1])? != 0 || format!("{:x}", hash.finalize()) != expected.sha256 {
        return Err(invalid("resize source SHA-256 changed since preview"));
    }
    // Ktx2 rewinds and owns this handle, retaining its Windows lock through DDS export.
    Ktx2::read(input)
}

fn write_package(
    sources: &[Root],
    fresh: &Plan,
    inventory: &Inventory,
    output: &Dir,
    stage: &Dir,
    converter: Option<&Converter>,
    check: impl Fn() -> io::Result<()>,
) -> io::Result<BTreeMap<String, String>> {
    let mut resized = BTreeMap::new();
    let mut layout = Vec::new();
    let mut dependencies = BTreeMap::new();
    let mut minimum = None;
    for source in sources {
        let id = source
            .spelling
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| invalid("missing package identifier"))?;
        let package = inventory
            .packages
            .get(id)
            .ok_or_else(|| invalid("selected package changed"))?;
        let previous_count = layout.len();
        for (path, row) in &fresh.packages[id] {
            if !row.action.writes_texture() {
                continue;
            }
            check()?;
            let item = stage_file(source, output, path, |input, file| match row.action {
                TextureAction::RetainMipTail { first_level, .. } => {
                    Ktx2::read(input)?.write_mip_tail(first_level, file)
                }
                TextureAction::Resize {
                    source_level,
                    target,
                    mip_count,
                } => {
                    let src = read_resize_source(input, &package.files[path], &check)?;
                    let surface = src.surface(target, mip_count)?;
                    let hash = converter
                        .ok_or_else(|| invalid("missing resize backend"))?
                        .resize(src, source_level, surface, stage, file, &check)?;
                    resized.insert(path.clone(), hash);
                    Ok(())
                }
                _ => Err(invalid("unexpected replacement method")),
            })?;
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
        if package.required_dependency || layout.len() != previous_count {
            dependencies.insert(id.to_owned(), &package.package_version);
            minimum = minimum.max(read_game_version(
                source.source_file("manifest.json").map_err(local)?,
                &package.files["manifest.json"],
            )?);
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
        "dependencies": deps, "content_type": "MISC", "package_version": validation::OVERLAY_PACKAGE_VERSION,
        "title": format!("Local texture overlay ({} px resolution cap)", fresh.max_dimension),
        "description": manifest_description(fresh)?,
        "creator": "MSFS Downscale Tool", "package_order_hint": "CUSTOM_SIMOBJECTS_PATCH",
        "total_package_size": total.to_string()
    });
    if let Some((_, version)) = minimum {
        manifest["minimum_game_version"] = version.into();
    }
    if !resized.is_empty() {
        manifest["msfs_downscale_resized_sha256"] = resized_digest(&resized)?.into();
    }
    write_json(output, "manifest.json", &manifest)?;
    Ok(resized)
}

#[cfg(test)]
mod tests;
