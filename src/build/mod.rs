//! Build an inactive local bundle from an approved Aggressive preview.
mod platform;
pub mod replacement;

use crate::converter::{Converter, ConverterInput, ResizeSource};
use crate::formats::dds::Dds;
use crate::formats::ktx2::Ktx2;
use crate::inventory::{self, InventoryError, Root};
use crate::models::{
    BuildReport, FileKind, Inventory, Plan, Progress, SCHEMA_VERSION, SourceFile, TextureAction,
};
use crate::planning::snapshot_from_roots;
use crate::validation;
use crate::workflow::collection::Guard;
use cap_tempfile::cap_std::fs::{Dir, OpenOptions};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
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

#[derive(Debug)]
pub(crate) struct PackageRequirements {
    pub minimum: Option<(Vec<u32>, String)>,
    pub order_hint: Option<&'static str>,
}

// An optional manifest field can be absent, but a present value must be a string.
pub(crate) fn present_string<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<Option<String>, D::Error> {
    String::deserialize(de).map(Some)
}

fn invalid_manifest(reason: &'static str) -> InventoryError {
    InventoryError::at(reason, "manifest.json")
}

pub(crate) fn package_requirements(
    root: &Root,
    inventory: &crate::models::SourceFile,
    read_order_hint: bool,
) -> inventory::Result<PackageRequirements> {
    let file = root.source_file("manifest.json")?;
    let mut bytes = Vec::new();
    file.take(inventory.size.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| invalid_manifest("cannot read source manifest"))?;
    if format!("{:x}", Sha256::digest(&bytes)) != inventory.sha256 {
        return Err(invalid_manifest("manifest.json changed since preview"));
    }
    #[derive(Deserialize)]
    struct Manifest {
        #[serde(default, deserialize_with = "present_string")]
        minimum_game_version: Option<String>,
    }
    let text = inventory::source_manifest_text(&bytes)?;
    let manifest: Manifest = serde_json::from_str(text)
        .map_err(|_| invalid_manifest("invalid JSON or invalid minimum_game_version"))?;
    let minimum = manifest
        .minimum_game_version
        .map(|text| {
            text.split('.')
                .map(str::parse)
                .collect::<Result<Vec<u32>, _>>()
                .map(|numbers| (numbers, text))
                .map_err(|_| invalid_manifest("invalid minimum_game_version"))
        })
        .transpose()?;
    let order_hint = if read_order_hint {
        source_order_hint(text)?
    } else {
        None
    };
    Ok(PackageRequirements {
        minimum,
        order_hint,
    })
}

fn source_order_hint(text: &str) -> inventory::Result<Option<&'static str>> {
    #[derive(Deserialize)]
    struct ContentType {
        #[serde(default, deserialize_with = "present_string")]
        content_type: Option<String>,
    }
    #[derive(Deserialize)]
    struct OrderHint {
        #[serde(default, deserialize_with = "present_string")]
        package_order_hint: Option<String>,
    }
    let content: ContentType =
        serde_json::from_str(text).map_err(|_| invalid_manifest("invalid content_type"))?;
    let hint: OrderHint =
        serde_json::from_str(text).map_err(|_| invalid_manifest("invalid package_order_hint"))?;
    // SDK Package Tool XML Properties: use only patch hints flagged for third parties.
    Ok(match hint.package_order_hint.as_deref() {
        Some("BESPOKE_AIRPORT") => Some("BESPOKE_AIRPORT_PATCH"),
        Some("CUSTOM_AIRPORT") => Some("CUSTOM_AIRPORT_PATCH"),
        Some("CUSTOM_INSTRUMENT") => Some("CUSTOM_INSTRUMENT_PATCH"),
        Some("CUSTOM_MATERIAL_LIB") => Some("CUSTOM_MATERIAL_LIB_PATCH"),
        Some("CUSTOM_MODELLIB") => Some("CUSTOM_MODELLIB_PATCH"),
        Some("CUSTOM_NAVDATA") => Some("CUSTOM_NAVDATA_PATCH"),
        Some("CUSTOM_POI") => Some("CUSTOM_POI_PATCH"),
        Some("CUSTOM_WORLD_SCENERY" | "CUSTOM_LOCAL_SCENERY") => Some("CUSTOM_SCENERY_PATCH"),
        Some("CUSTOM_SIMATTACHMENT_LIB") => Some("CUSTOM_SIMATTACHMENT_LIB_PATCH"),
        Some("CUSTOM_SIMOBJECTS") => Some("CUSTOM_SIMOBJECTS_PATCH"),
        Some("CUSTOM_SIMPROPCONTAINER_LIB") => Some("CUSTOM_SIMPROPCONTAINER_LIB_PATCH"),
        Some("CUSTOM_TEXTURELIB") => Some("CUSTOM_TEXTURELIB_PATCH"),
        Some("GENERIC_AIRPORT") => Some("GENERIC_AIRPORT_PATCH"),
        Some("GENERIC_MODELLIB") => Some("GENERIC_MODELLIB_PATCH"),
        Some("GENERIC_NAVDATA") => Some("GENERIC_NAVDATA_PATCH"),
        Some("GENERIC_SCENERY") => Some("GENERIC_SCENERY_PATCH"),
        Some("MATERIAL_LIB") => Some("MATERIAL_LIB_PATCH"),
        Some("PANEL") => Some("PANEL_PATCH"),
        Some("POI") => Some("POI_PATCH"),
        Some("SIMATTACHMENT_LIB") => Some("SIMATTACHMENT_LIB_PATCH"),
        Some("SIMOBJECTS") => Some("SIMOBJECTS_PATCH"),
        Some("SIMPROPCONTAINER_LIB") => Some("SIMPROPCONTAINER_LIB_PATCH"),
        Some("UI") => Some("UI PATCH"),
        None if content
            .content_type
            .as_deref()
            .is_none_or(|t| t.trim().eq_ignore_ascii_case("AIRCRAFT")) =>
        {
            Some("CUSTOM_SIMOBJECTS_PATCH")
        }
        _ => None,
    })
}

pub(crate) fn common_order_hint(
    hints: &std::collections::BTreeSet<Option<&'static str>>,
) -> Option<&'static str> {
    if hints.len() == 1 {
        hints.first().copied().flatten()
    } else {
        None
    }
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
            if let TextureAction::Resize { mip_count, .. } = row.action {
                bytes = bytes.saturating_add(u64::from(mip_count) * 24 + 16);
                // One source level and all result levels coexist in two DX10 DDS files.
                let input_bytes = payload
                    .resize_input_bytes
                    .ok_or_else(|| invalid("missing resize source mip estimate"))?;
                scratch = scratch.max(
                    input_bytes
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
    platform::check_directory(&dir, root)?;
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
    let logs = log_directory()?;
    let (held_sources, _) = prepare_roots(sources, destination, work, &logs, None)?;
    replacement::guard_overlay(
        &held_sources,
        &[destination.into(), work.into(), logs],
        false,
        None,
    )
    .map(|_| ())
}

fn prepare_roots(
    sources: &[PathBuf],
    destination: &Path,
    work: &Path,
    logs: &Path,
    protected: Option<&Guard<'_>>,
) -> io::Result<(Vec<Root>, [Root; 3])> {
    let held_sources =
        inventory::source_roots(sources).map_err(|e| invalid_input(e.local_detail()))?;
    let writable = prepare_writable_roots(&held_sources, destination, work, logs, protected)?;
    Ok((held_sources, writable))
}

fn prepare_writable_roots(
    sources: &[Root],
    destination: &Path,
    work: &Path,
    logs: &Path,
    protected: Option<&Guard<'_>>,
) -> io::Result<[Root; 3]> {
    let open = |p| Root::open(p, true).map_err(|e| invalid_input(e.local_detail()));
    let writable = [open(destination)?, open(work)?, open(logs)?];
    inventory::check_disjoint(sources, &writable).map_err(|e| invalid_input(e.local_detail()))?;
    if let Some(guard) = protected {
        guard.check_external_writes(&writable)?;
    }
    let [output, work, _] = &writable;
    let absolute = &output.spelling;
    if sources
        .iter()
        .filter_map(|s| s.spelling.file_name())
        .any(|source| {
            absolute
                .file_name()
                .is_some_and(|name| source.eq_ignore_ascii_case(name))
        })
    {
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
    #[cfg(target_os = "linux")]
    for root in [&parent, &work, &logs] {
        platform::check_writable_ancestry(&root.existing, &root.dir).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("check writable path {}: {e}", root.spelling.display()),
            )
        })?;
    }
    Ok([parent, work, logs])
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
    build_with_protected_sources(
        (sources, None),
        (max_dimension, expected_id),
        destination,
        work,
        || ConverterInput::detect(texconv),
        checkpoint,
        platform::available,
    )
}

pub(crate) fn build_in_collection(
    sources: &[PathBuf],
    protected: &Guard<'_>,
    approved: (u32, &str),
    destination: &Path,
    work: &Path,
    checkpoint: impl Fn(BuildPhase) -> bool,
) -> io::Result<BuildReport> {
    build_with_protected_sources(
        (sources, Some(protected)),
        approved,
        destination,
        work,
        || ConverterInput::detect(None),
        checkpoint,
        platform::available,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BuildPhase {
    CheckingPlan,
    Staging(Progress),
    Verifying,
    CheckingSourceStamp,
    BeforePublish,
}

fn build_with_protected_sources(
    (sources, protected): (&[PathBuf], Option<&Guard<'_>>),
    (max_dimension, expected_id): (u32, &str),
    destination: &Path,
    work: &Path,
    load: impl FnOnce() -> io::Result<ConverterInput>,
    cancelled: impl Fn(BuildPhase) -> bool,
    available: impl Fn(&Dir) -> io::Result<u64>,
) -> io::Result<BuildReport> {
    let log_path = log_directory()?;
    let (held_sources, [parent_root, work_root, logs_root]) =
        prepare_roots(sources, destination, work, &log_path, protected)?;
    let writable = [destination.to_owned(), work.to_owned(), log_path.clone()];
    let protected_roots = protected.map_or(&held_sources, |guard| &guard.protected);
    if protected.is_some()
        && held_sources.iter().any(|r| {
            !protected_roots
                .iter()
                .any(|p| r.existing.starts_with(&p.existing))
        })
    {
        return Err(invalid_input(
            "package link changed; preview the collection again",
        ));
    }
    let name = destination
        .file_name()
        .ok_or_else(|| invalid("missing destination name"))?;
    let recheck_roots = || -> io::Result<()> {
        let writable = inventory::writable_roots(&writable).map_err(local)?;
        if let Some(guard) = protected {
            for root in &held_sources {
                root.check_location().map_err(local)?;
            }
            return guard.check_external_writes(&writable);
        }
        inventory::check_writes(protected_roots, &writable).map_err(local)
    };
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
    let (fresh, inventory) = snapshot_from_roots(&held_sources, max_dimension, on_chunk)
        .map_err(|e| invalid_input(e.local_detail()))?;
    let (required, scratch) = required_space(&fresh, &inventory)?;
    if plan_id(&fresh)? != expected_id {
        return Err(invalid_input(
            "plan ID differs; run preview again and review its changes",
        ));
    }
    let mut manifest = planned_manifest(&held_sources, &fresh, &inventory)
        .map_err(|e| invalid_input(e.local_detail()))?;
    manifest["description"] = manifest_description(&fresh)?.into();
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
    let total_textures = fresh
        .packages
        .values()
        .flat_map(|rows| rows.values())
        .filter(|row| row.action.writes_texture())
        .count() as u64;
    let staging = |completed_textures| {
        check(BuildPhase::Staging(Progress {
            schema_version: SCHEMA_VERSION,
            completed_textures,
            total_textures,
        }))
    };
    staging(0)?;
    recheck_roots()?;
    let _backup_guard = replacement::guard_overlay(protected_roots, &writable, true, protected)?;
    let work = materialize(&work_root)?;
    let parent = materialize(&parent_root)?;
    recheck_roots()?;
    check_publish_volume(&work, &parent)?;
    let output_space = Space {
        path: &writable[1],
        required,
        available: available(&work)?,
    };
    let converter = if let Some(input) = converter {
        Some(input.prepare(&held_sources, protected, &work, |dir, exe| {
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
                platform::capacity_id(dir)? == platform::capacity_id(&work)?,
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
        let (total, resized) = write_textures(
            &held_sources,
            &fresh,
            &inventory,
            &output,
            &stage,
            converter.as_ref(),
            staging,
        )?;
        manifest["total_package_size"] = total.to_string().into();
        if !resized.is_empty() {
            manifest["msfs_downscale_resized_sha256"] = resized_digest(&resized)?.into();
        }
        write_json(&output, "manifest.json", &manifest)?;
        Ok((stage, output, resized))
    })();
    let cleanup = converter.map_or(Ok(()), Converter::close);
    let (stage, output, resized) = staged.map_err(|build| match &cleanup {
        Err(cleanup) => io::Error::new(build.kind(), format!("{build}; {cleanup}")),
        Ok(()) => build,
    })?;
    cleanup?;
    let (mut report, verified_sources) =
        validation::verify_stage(&held_sources, &fresh, &inventory, &output, || {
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
        recheck_roots()?;
        let logs = materialize(&logs_root)?;
        recheck_roots()?;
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
        platform::check_directory(&work, &work_root)?;
        platform::check_directory(&logs, &logs_root)?;
        platform::check_directory(&parent, &parent_root)?;
        recheck_roots()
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
) -> io::Result<ResizeSource> {
    validation::check_source_content(&mut input, expected, check)?;
    // Both readers retain the verified handle through conversion.
    match expected.kind {
        FileKind::Dds => Dds::read(input).map(ResizeSource::Dds),
        FileKind::Ktx2 => Ktx2::read(input).map(ResizeSource::Ktx2),
        _ => Err(invalid("unexpected resize source kind")),
    }
}

fn source_id(source: &Root) -> inventory::Result<&str> {
    source
        .spelling
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| InventoryError::new("missing package identifier"))
}

fn write_textures(
    sources: &[Root],
    fresh: &Plan,
    inventory: &Inventory,
    output: &Dir,
    stage: &Dir,
    converter: Option<&Converter>,
    check: impl Fn(u64) -> io::Result<()>,
) -> io::Result<(u64, BTreeMap<String, String>)> {
    let (layout, resized) =
        stage_textures(sources, fresh, inventory, output, stage, converter, check)?;
    let total = layout.iter().map(|e| e.size).sum();
    write_json(output, "layout.json", &json!({ "content": layout }))?;
    Ok((total, resized))
}

fn stage_textures<'a>(
    sources: &[Root],
    fresh: &'a Plan,
    inventory: &'a Inventory,
    output: &Dir,
    stage: &Dir,
    converter: Option<&Converter>,
    checkpoint: impl Fn(u64) -> io::Result<()>,
) -> io::Result<(Vec<LayoutEntry<'a>>, BTreeMap<String, String>)> {
    let mut resized = BTreeMap::new();
    let mut layout = Vec::new();
    let mut completed = 0;
    for source in sources {
        let id = source_id(source).map_err(local)?;
        let package = inventory
            .packages
            .get(id)
            .ok_or_else(|| invalid("selected package changed"))?;
        for (path, row) in &fresh.packages[id] {
            if !row.action.writes_texture() {
                continue;
            }
            let check = || checkpoint(completed);
            check()?;
            let item = stage_file(source, output, path, |input, file| match row.action {
                TextureAction::RetainMipTail { first_level, .. } => {
                    if package.files[path].kind == FileKind::Dds {
                        Dds::read(input)?.write_mip_tail(first_level, file)
                    } else {
                        Ktx2::read(input)?.write_mip_tail(first_level, file)
                    }
                }
                TextureAction::Resize { .. } => {
                    let src = read_resize_source(input, &package.files[path], &check)?;
                    let hash = converter
                        .ok_or_else(|| invalid("missing resize backend"))?
                        .resize(src, &row.action, stage, file, &check)?;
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
            completed += 1;
            checkpoint(completed)?;
        }
    }
    layout.sort_unstable_by_key(|e| e.path);
    Ok((layout, resized))
}

pub(crate) fn planned_manifest(
    sources: &[Root],
    plan: &Plan,
    inventory: &Inventory,
) -> inventory::Result<serde_json::Value> {
    let mut dependencies = BTreeMap::new();
    let mut minimum = None;
    let mut hints = std::collections::BTreeSet::new();
    for source in sources {
        let id = source_id(source)?;
        let package = &inventory.packages[id];
        let contributes = plan.packages[id]
            .values()
            .any(|row| row.action.writes_texture());
        if package.required_dependency || contributes {
            dependencies.insert(id.to_owned(), &package.package_version);
            let requirements =
                package_requirements(source, &package.files["manifest.json"], contributes)
                    .map_err(|e| e.in_package(id))?;
            minimum = minimum.max(requirements.minimum);
            if contributes {
                hints.insert(requirements.order_hint);
            }
        }
    }
    let deps: Vec<_> = dependencies
        .into_iter()
        .map(|(name, version)| json!({"name": name, "package_version": version}))
        .collect();
    let mut manifest = json!({
        "dependencies": deps, "content_type": "MISC", "package_version": validation::OVERLAY_PACKAGE_VERSION,
        "title": format!("Local texture overlay ({} px resolution cap)", plan.max_dimension),
        "creator": "MSFS Downscale Tool",
    });
    if let Some(hint) = common_order_hint(&hints) {
        manifest["package_order_hint"] = hint.into();
    }
    if let Some((_, version)) = minimum {
        manifest["minimum_game_version"] = version.into();
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests;
