//! Read-only verification against the caller's approved plan and inventory.
#[cfg(test)]
mod metadata_tests;
#[cfg(test)]
mod tests;
use crate::build::{common_order_hint, filetime, local, package_requirements};
use crate::formats::dds::Dds;
use crate::formats::ktx2::Ktx2;
use crate::inventory::{self, GuardedScan, InventoryError, Root, validate_virtual_path};
use crate::models::{
    BuildReport, FileKind, Inventory, Plan, SCHEMA_VERSION, SourceFile, TextureAction, Validation,
    ValidationStatus,
};
use cap_tempfile::cap_std::fs::{Dir, Metadata, OpenOptions, OpenOptionsExt};
use serde::de::{DeserializeSeed, Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, Write};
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

pub(crate) const OVERLAY_PACKAGE_VERSION: &str = "1.0.0";

// Covers the builder's fixed metadata fields, including the entire build report.
const FIXED_JSON_BYTES: u64 = 4096;

fn check_json_file(meta: &Metadata, path: &str) -> io::Result<()> {
    #[cfg(windows)]
    {
        use cap_tempfile::cap_std::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid(format!("unexpected reparse point: {path}")));
        }
    }
    if !meta.is_file() {
        return Err(invalid(format!("unexpected bundle entry: {path}")));
    }
    Ok(())
}

fn bounded_json<T>(
    dir: &Dir,
    path: &str,
    limit: u64,
    parse: impl FnOnce(&mut dyn Read) -> serde_json::Result<T>,
) -> io::Result<T> {
    let meta = dir.symlink_metadata(path).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => invalid(format!("missing bundle file: {path}")),
        _ => e,
    })?;
    check_json_file(&meta, path)?;
    let mut options = OpenOptions::new();
    options.read(true);
    // The entry can be replaced after the type check (including with a FIFO).
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    let file = dir.open_with(path, &options)?;
    let meta = file.metadata()?;
    check_json_file(&meta, path)?;
    let too_large = || invalid(format!("{path}: exceeds {limit} byte limit"));
    if meta.len() > limit {
        return Err(too_large());
    }
    // The open file may grow after the metadata check.
    let mut limited = file.take(limit.saturating_add(1));
    let result = parse(&mut BufReader::new(&mut limited));
    if limited.limit() == 0 {
        return Err(too_large());
    }
    result.map_err(|e| invalid(format!("{path}: {e}")))
}

fn plan_byte_limit(plan: &Plan) -> io::Result<u64> {
    struct Count(u64);
    impl Write for Count {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 = self.0.saturating_add(bytes.len() as u64);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(FIXED_JSON_BYTES);
    serde_json::to_writer_pretty(&mut count, plan)?;
    Ok(count.0)
}

// Per approved string: one pretty-printed row's keys, numbers and whitespace,
// plus the longest JSON escape (six bytes per input byte).
fn metadata_byte_limit<'a>(strings: impl Iterator<Item = &'a str>) -> u64 {
    strings.fold(FIXED_JSON_BYTES, |limit, text| {
        limit
            .saturating_add(128)
            .saturating_add((text.len() as u64).saturating_mul(6))
    })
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
struct Row {
    path: String,
    size: u64,
    date: u64,
}

#[derive(Deserialize)]
struct Manifest {
    content_type: String,
    description: Option<String>,
    msfs_downscale_resized_sha256: Option<String>,
    package_version: String,
    dependencies: Vec<Dependency>,
    #[serde(default, deserialize_with = "crate::build::present_string")]
    package_order_hint: Option<String>,
    minimum_game_version: Option<String>,
    total_package_size: String,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    package_version: String,
}

// This only selects between two locally reconstructed snapshots. Neither scope
// can pass without verifying its plan fingerprint, dependencies and contents.
pub(crate) fn standalone_overlay(bundle: &Path, selected: &str, cap: u32) -> io::Result<bool> {
    let dir = Root::open(bundle, false).map_err(local)?.dir;
    let output = match dir.symlink_metadata("manifest.json") {
        Ok(_) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Older bundles have one output directory beside the build report.
            let prefix = format!("msfs-downscale-{cap}-");
            let mut output = None;
            for entry in dir.entries()? {
                let entry = entry?;
                let name = entry.file_name();
                if entry.file_type()?.is_dir()
                    && name
                        .to_str()
                        .and_then(|n| n.strip_prefix(&prefix))
                        .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    if output.is_some() {
                        return Err(invalid("ambiguous nested output package"));
                    }
                    output = Some(dir.open_dir(name)?);
                }
            }
            output.ok_or_else(|| invalid("missing nested output package"))?
        }
        Err(e) => return Err(e),
    };
    #[derive(Deserialize)]
    struct Scope {
        dependencies: Vec<Dependency>,
    }
    let scope: Scope = bounded_json(&output, "manifest.json", inventory::METADATA_LIMIT, |r| {
        serde_json::from_reader(r)
    })?;
    Ok(matches!(scope.dependencies.as_slice(), [dep] if dep.name == selected))
}

struct ManifestObject;

impl<'de> Visitor<'de> for ManifestObject {
    type Value = Manifest;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a manifest object")
    }

    fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Manifest, A::Error> {
        Manifest::deserialize(serde::de::value::MapAccessDeserializer::new(map))
    }
}

fn verify_manifest(
    output: &Dir,
    mut dependencies: BTreeMap<String, String>,
    minimum: Option<String>,
    order_hint: Option<&str>,
    total: u64,
    approved_plan: Option<(&Plan, &BTreeMap<String, String>)>,
) -> io::Result<()> {
    let limit = metadata_byte_limit(
        dependencies
            .iter()
            .flat_map(|(id, version)| [id.as_str(), version.as_str()])
            .chain(minimum.as_deref()),
    );
    let manifest = bounded_json(output, "manifest.json", limit, |r| {
        let mut de = serde_json::Deserializer::from_reader(r);
        let manifest = (&mut de).deserialize_map(ManifestObject)?;
        de.end()?;
        Ok(manifest)
    })?;
    if let Some((plan, resized)) = approved_plan {
        let expected = if resized.is_empty() {
            None
        } else {
            Some(crate::build::resized_digest(resized)?)
        };
        if manifest.msfs_downscale_resized_sha256 != expected {
            return Err(invalid(
                "manifest.json: resized SHA-256 differs from verified output",
            ));
        }
        if manifest.description != Some(crate::build::manifest_description(plan)?) {
            return Err(invalid(
                "manifest.json: plan or source fingerprint differs; rerun preview and build a new bundle",
            ));
        }
    }
    if manifest.content_type != "MISC" {
        return Err(invalid("manifest.json: expected content_type MISC"));
    }
    if manifest.package_version != OVERLAY_PACKAGE_VERSION {
        return Err(invalid("manifest.json: incorrect package_version"));
    }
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
    if manifest.package_order_hint.as_deref() != order_hint {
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

// Stream the content array against the approved paths; an excess row is
// rejected before even deserializing its path.
struct LayoutRows<F> {
    remaining: usize,
    check: F,
    row_error: Option<io::Error>,
}

impl<'de, F: FnMut(&Row) -> io::Result<()>> Visitor<'de> for &mut LayoutRows<F> {
    type Value = ();

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a layout with a content array")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        let mut found = false;
        while let Some(key) = map.next_key::<String>()? {
            if key == "content" {
                if found {
                    return Err(A::Error::duplicate_field("content"));
                }
                found = true;
                map.next_value_seed(&mut *self)?;
            } else {
                map.next_value::<IgnoredAny>()?;
            }
        }
        if !found {
            return Err(A::Error::missing_field("content"));
        }
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while let Some(row) = seq.next_element_seed(NextRow(self.remaining))? {
            if let Err(e) = (self.check)(&row) {
                self.row_error = Some(io::Error::new(e.kind(), format!("{}: {e}", row.path)));
                return Err(A::Error::custom("layout row check failed"));
            }
            self.remaining -= 1;
        }
        Ok(())
    }
}

impl<'de, F: FnMut(&Row) -> io::Result<()>> DeserializeSeed<'de> for &mut LayoutRows<F> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        de.deserialize_seq(self)
    }
}

struct NextRow(usize);

impl<'de> DeserializeSeed<'de> for NextRow {
    type Value = Row;
    fn deserialize<D: Deserializer<'de>>(self, de: D) -> Result<Row, D::Error> {
        if self.0 == 0 {
            return Err(D::Error::custom(
                "excess layout rows: unexpected or duplicate path",
            ));
        }
        Row::deserialize(de)
    }
}

fn check_layout_rows(
    output: &Dir,
    limit: u64,
    remaining: usize,
    check: impl FnMut(&Row) -> io::Result<()>,
) -> io::Result<()> {
    let mut rows = LayoutRows {
        remaining,
        check,
        row_error: None,
    };
    let parsed = bounded_json(output, "layout.json", limit, |reader| {
        let mut de = serde_json::Deserializer::from_reader(reader);
        (&mut de).deserialize_map(&mut rows)?;
        de.end()
    });
    parsed.map_err(|e| rows.row_error.unwrap_or(e))
}

// None denotes a texture; sidecars carry their source size and digest.
fn verify_layout(
    output: &Dir,
    mut files: BTreeMap<&str, Option<(u64, &str)>>,
    report: &mut BuildReport,
) -> io::Result<u64> {
    let limit = metadata_byte_limit(files.keys().copied());
    let remaining = files.len();
    let mut total = 0u64;
    check_layout_rows(output, limit, remaining, |row| {
        let path = row.path.as_str();
        let (path, sidecar) = files
            .remove_entry(path)
            .ok_or_else(|| invalid("layout.json: unexpected or duplicate path"))?;
        let meta = output.metadata(path)?;
        if row.size != meta.len() {
            return Err(invalid("layout.json: size differs"));
        }
        if let Some((size, expected)) = sidecar {
            let mut reader = output.open(path)?.take(size.saturating_add(1));
            let mut hash = Sha256::new();
            if size != meta.len()
                || io::copy(&mut reader, &mut hash)? != size
                || format!("{:x}", hash.finalize()) != expected
            {
                return Err(invalid("sidecar differs from source"));
            }
        } else {
            report.written_textures += 1;
            report.written_texture_bytes = report
                .written_texture_bytes
                .checked_add(meta.len())
                .ok_or_else(|| invalid("layout.json: texture size overflow"))?;
        }
        if row.date != filetime(&meta)? {
            return Err(invalid("layout.json: date differs"));
        }
        total = total
            .checked_add(meta.len())
            .ok_or_else(|| invalid("layout.json: package size overflow"))?;
        Ok(())
    })?;
    if let Some(path) = files.keys().next() {
        return Err(invalid(format!("layout.json: missing {path}")));
    }
    Ok(total)
}

fn verify_bundle<T>(
    sources: &[Root],
    plan: &Plan,
    inventory: &Inventory,
    bundle: &Dir,
    legacy: bool,
    verify_payloads: impl FnOnce(&Dir) -> io::Result<T>,
) -> io::Result<(BuildReport, T)> {
    let prefix = if legacy {
        format!("{}/", package_name(plan)?)
    } else {
        String::new()
    };
    let mut tree = BTreeSet::from([
        format!("{prefix}layout.json"),
        format!("{prefix}manifest.json"),
    ]);
    if legacy {
        tree.extend([
            "plan.json".into(),
            "README.txt".into(),
            "build-report.json".into(),
        ]);
    }
    let mut files = BTreeMap::new();
    let mut dependencies = BTreeMap::new();
    let mut minimum = None;
    let mut hints = BTreeSet::new();
    let current_priority = matches!(
        plan.rule_revision.as_str(),
        crate::planning::RULE_REVISION | "aggressive-v4"
    );
    let mut ids = BTreeSet::new();
    for root in sources {
        let id = root
            .spelling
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
                TextureAction::RetainMipTail { .. } | TextureAction::Resize { .. } => (),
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
                tree.insert(format!("{prefix}{path}"));
                Ok(())
            };
            add(path, None)?;
            if let Some(path) = &source.sidecar {
                let file = package
                    .files
                    .get(path)
                    .ok_or_else(|| invalid(format!("missing inventory for {id}/{path}")))?;
                add(path, Some((file.size, file.sha256.as_str())))?;
            }
        }
        let contributes = files.len() != previous;
        if package.required_dependency || contributes {
            dependencies.insert(id.to_owned(), package.package_version.clone());
            let manifest = package
                .files
                .get("manifest.json")
                .ok_or_else(|| invalid(format!("{id}: missing manifest inventory")))?;
            let read_order_hint = current_priority && contributes;
            let requirements = package_requirements(root, manifest, read_order_hint)
                .map_err(|e| local(e.in_package(id)))?;
            minimum = minimum.max(requirements.minimum);
            if read_order_hint {
                hints.insert(requirements.order_hint);
            }
        }
    }
    if files.is_empty() || ids.len() != inventory.packages.len() || ids.len() != plan.packages.len()
    {
        return Err(invalid(
            "empty overlay or selected package set differs from approved snapshot",
        ));
    }
    check_tree(bundle, tree)?;
    let output = if legacy {
        let saved: Plan = bounded_json(bundle, "plan.json", plan_byte_limit(plan)?, |r| {
            serde_json::from_reader(r)
        })?;
        if saved != *plan {
            return Err(invalid("plan.json differs from approved plan"));
        }
        bundle.open_dir(package_name(plan)?)?
    } else {
        bundle.try_clone()?
    };
    let guard = verify_payloads(&output)?;
    let mut report = BuildReport {
        schema_version: SCHEMA_VERSION,
        source_fingerprint: plan.source_fingerprint.clone(),
        written_textures: 0,
        written_texture_bytes: 0,
        resized_sha256: BTreeMap::new(),
        converter: None,
        validation: Validation::default(),
    };
    for (path, row) in plan.packages.values().flatten() {
        if matches!(row.action, TextureAction::Resize { .. }) {
            report
                .resized_sha256
                .insert(path.clone(), crate::converter::digest(output.open(path)?)?);
        }
    }
    let total = verify_layout(&output, files, &mut report)?;
    verify_manifest(
        &output,
        dependencies,
        minimum.map(|(_, version)| version),
        if current_priority {
            common_order_hint(&hints)
        } else {
            Some("CUSTOM_SIMOBJECTS_PATCH")
        },
        total,
        (!legacy).then_some((plan, &report.resized_sha256)),
    )?;
    report.validation.structural = ValidationStatus::Passed;
    Ok((report, guard))
}

pub(crate) fn check_source_content(
    source: &mut File,
    expected: &SourceFile,
    check: &impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    if source.metadata()?.len() != expected.size {
        return Err(invalid("source size changed since preview"));
    }
    source.rewind()?;
    let mut buffer = [0; 64 * 1024];
    let mut hash = Sha256::new();
    let mut remaining = expected.size;
    while remaining > 0 {
        check()?;
        let chunk = remaining.min(buffer.len() as u64) as usize;
        source.read_exact(&mut buffer[..chunk])?;
        hash.update(&buffer[..chunk]);
        remaining -= chunk as u64;
    }
    if source.read(&mut buffer[..1])? != 0 || format!("{:x}", hash.finalize()) != expected.sha256 {
        return Err(invalid("source SHA-256 changed since preview"));
    }
    source.rewind()
}

pub(crate) fn compare(
    output: &Dir,
    path: &str,
    source: &File,
    kind: FileKind,
    inventoried: Option<&crate::models::Texture>,
    action: &TextureAction,
    check: &impl Fn() -> io::Result<()>,
) -> io::Result<()> {
    let compare = || {
        if kind == FileKind::Dds {
            return Dds::read(source)?.verify(Dds::read(output.open(path)?)?, action, check);
        }
        let mut src = Ktx2::read(source)?;
        if let Some(expected) = inventoried {
            let actual = src.texture();
            if actual.vk_format != expected.vk_format {
                return Err(invalid("source vkFormat differs from inventory"));
            }
            if actual.dimensions != expected.dimensions {
                return Err(invalid("source dimensions differ from inventory"));
            }
            if actual.mip_count != expected.mip_count {
                return Err(invalid("source mip count differs from inventory"));
            }
        }
        let mut dst = Ktx2::read(output.open(path)?)?;
        match *action {
            TextureAction::RetainMipTail {
                first_level,
                target,
            } => src.verify_retained(&mut dst, first_level, target, None, check),
            TextureAction::Resize {
                source_level,
                target,
                mip_count,
                retain_top: true,
            } => src.verify_retained(&mut dst, source_level, target, Some(mip_count), check),
            TextureAction::Resize {
                target, mip_count, ..
            } => src.verify_resize(&dst, target, mip_count),
            _ => Err(invalid("unexpected replacement method")),
        }
    };
    compare().map_err(|e: io::Error| io::Error::new(e.kind(), format!("{path}: {e}")))
}

fn verify_guarded<'a>(
    sources: &'a [Root],
    plan: &Plan,
    output: &Dir,
    check: &impl Fn() -> io::Result<()>,
) -> io::Result<GuardedScan<'a>> {
    // Compare using the very source handle being hashed and guarded through publication.
    let mut detail = None;
    let scan = inventory::scan_guarded(
        sources,
        |path, _| check().map_err(|_| InventoryError::at("verification cancelled", path)),
        |id, path, kind, input| {
            if let Some(row) = plan.packages.get(id).and_then(|rows| rows.get(path))
                && row.action.writes_texture()
                && let Err(e) = compare(output, path, input, kind, None, &row.action, check)
            {
                detail = Some(e);
                return Err(InventoryError::at("texture verification failed", path));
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

pub(crate) fn verify_stage<'a>(
    sources: &'a [Root],
    plan: &Plan,
    inventory: &Inventory,
    output: &Dir,
    check: impl Fn() -> io::Result<()>,
) -> io::Result<(BuildReport, GuardedScan<'a>)> {
    check()?;
    let (mut report, scan) = verify_bundle(sources, plan, inventory, output, false, |output| {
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
    verify_completed_with_cancel(
        sources,
        approved,
        inventory,
        bundle,
        full_source_hashes,
        || false,
    )
}

// V4 couldn't fill a missing required chain; v2/v3 also excluded every DDS.
// Reconstruct from the approved snapshot, never from pack-supplied decisions.
fn prior_plan(
    bundle: &Dir,
    nested: bool,
    current: &Plan,
    inventory: &Inventory,
) -> io::Result<Option<Plan>> {
    let from_current = current.rule_revision == crate::planning::RULE_REVISION;
    let with_dds = from_current || current.rule_revision == "aggressive-v4";
    if !with_dds && current.rule_revision != "aggressive-v3" {
        return Ok(None);
    }
    let identity = if nested {
        #[derive(Deserialize)]
        struct Revision {
            rule_revision: String,
        }
        // An older exclusion reason can be longer than today's DDS decision.
        let dds_count = inventory
            .packages
            .values()
            .flat_map(|package| package.files.values())
            .filter(|file| file.kind == FileKind::Dds)
            .count() as u64;
        let limit = plan_byte_limit(current)?.saturating_add(dds_count.saturating_mul(64));
        let revision = bounded_json(bundle, "plan.json", limit, |r| {
            serde_json::from_reader::<_, Revision>(r)
        })?
        .rule_revision;
        if !matches!(
            revision.as_str(),
            "aggressive-v2" | "aggressive-v3" | "aggressive-v4"
        ) {
            return Ok(None);
        }
        revision
    } else {
        #[derive(Deserialize)]
        struct Identity {
            description: Option<String>,
        }
        let limit = metadata_byte_limit(
            inventory
                .packages
                .iter()
                .flat_map(|(id, p)| [id.as_str(), p.package_version.as_str()]),
        )
        .saturating_add(
            inventory
                .packages
                .values()
                .map(|p| p.files.get("manifest.json").map_or(0, |f| f.size))
                .max()
                .unwrap_or(0),
        );
        let description = bounded_json(bundle, "manifest.json", limit, |r| {
            serde_json::from_reader::<_, Identity>(r)
        })?
        .description;
        let Some(description) = description else {
            return Ok(None);
        };
        if description == crate::build::manifest_description(current)? {
            return Ok(None);
        }
        description
    };
    let needs_new_policy = |plan: &Plan| {
        plan.packages
            .values()
            .flatten()
            .any(|(_, row)| match row.action {
                TextureAction::Resize {
                    retain_top: true, ..
                } => true,
                TextureAction::Resize {
                    source_level: 0,
                    mip_count,
                    ..
                } => mip_count > 1,
                _ => false,
            })
    };
    let mut previous = current.clone();
    if from_current {
        // A completed v4 pack could not contain a sidecar-required generation.
        // Every other decision (including its serialized fields and reason) is unchanged.
        previous.rule_revision = "aggressive-v4".into();
        let matches = if nested {
            identity == previous.rule_revision
        } else {
            identity == crate::build::manifest_description(&previous)?
        };
        if matches && !needs_new_policy(&previous) {
            return Ok(Some(previous));
        }
    }
    if with_dds {
        for (id, rows) in &mut previous.packages {
            for (path, row) in rows {
                if inventory
                    .packages
                    .get(id)
                    .and_then(|p| p.files.get(path))
                    .is_some_and(|f| f.kind == FileKind::Dds)
                {
                    row.action = TextureAction::Unsupported;
                    row.payload_estimate = None;
                    row.reason = "DDS source textures are unsupported".into();
                } else if let Some(size) = &mut row.payload_estimate {
                    size.resize_input_bytes = None;
                }
            }
        }
    }
    if needs_new_policy(&previous) {
        return Ok(None);
    }
    for version in ["aggressive-v3", "aggressive-v2"] {
        if version == "aggressive-v2"
            && previous
                .packages
                .values()
                .flat_map(|rows| rows.values())
                .any(|row| matches!(row.action, TextureAction::Resize { .. }))
        {
            continue;
        }
        previous.rule_revision = version.into();
        let matches = if nested {
            identity == version
        } else {
            identity == crate::build::manifest_description(&previous)?
        };
        if matches {
            return Ok(Some(previous));
        }
    }
    Ok(None)
}

/// As `verify_completed`, with cancellation checkpoints during long source checks.
pub fn verify_completed_with_cancel(
    sources: &[PathBuf],
    approved: &Plan,
    inventory: &Inventory,
    bundle: &Path,
    full_source_hashes: bool,
    cancelled: impl Fn() -> bool,
) -> io::Result<BuildReport> {
    let check = || {
        if cancelled() {
            Err(io::Error::other("verification cancelled"))
        } else {
            Ok(())
        }
    };
    check()?;
    let bundle_root = Root::open(bundle, true).map_err(local)?;
    if !bundle_root.missing.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "bundle directory not found",
        ));
    }
    let sources =
        inventory::checked_sources(sources, std::slice::from_ref(&bundle_root)).map_err(local)?;
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &inventory.packages)?;
    if inventory.source_fingerprint != approved.source_fingerprint
        || format!("{:x}", hash.finalize()) != approved.source_fingerprint
    {
        return Err(invalid("inventory differs from approved snapshot"));
    }
    let bundle = &bundle_root.dir;
    let saved = match bundle.symlink_metadata("manifest.json") {
        Ok(_) => None,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let limit = metadata_byte_limit(approved.packages.values().flatten().filter_map(
                |(path, row)| {
                    matches!(row.action, TextureAction::Resize { .. }).then_some(path.as_str())
                },
            ));
            let report: BuildReport = bounded_json(bundle, "build-report.json", limit, |r| {
                serde_json::from_reader(r)
            })?;
            if report.source_fingerprint != approved.source_fingerprint {
                return Err(invalid(
                    "build-report.json: source fingerprint differs from the selected snapshot; rerun preview and build a new bundle",
                ));
            }
            Some(report)
        }
        Err(e) => return Err(e),
    };
    let previous = prior_plan(bundle, saved.is_some(), approved, inventory)?;
    let approved = previous.as_ref().unwrap_or(approved);
    let mut replacements = Vec::new();
    for (id, rows) in &approved.packages {
        for (path, row) in rows {
            if row.action.writes_texture() {
                replacements.push((id.as_str(), path.as_str()));
            }
        }
    }
    inventory::validate_overlay_mapping(inventory, &replacements).map_err(local)?;
    let (mut report, scan) = verify_bundle(
        &sources,
        approved,
        inventory,
        bundle,
        saved.is_some(),
        |output| {
            if full_source_hashes {
                return verify_guarded(&sources, approved, output, &check).map(Some);
            }
            for root in &sources {
                let id = root
                    .spelling
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or_else(|| invalid("invalid package ID"))?;
                let rows = approved
                    .packages
                    .get(id)
                    .ok_or_else(|| invalid(format!("missing plan for {id}")))?;
                for (path, row) in rows {
                    if row.action.writes_texture() {
                        let package = &inventory.packages[id];
                        let file = &package.files[path];
                        let kind = file.kind;
                        let expected = package.textures.get(path);
                        if kind == FileKind::Ktx2 && expected.is_none() {
                            return Err(invalid(format!(
                                "missing texture inventory for {id}/{path}"
                            )));
                        }
                        let mut src = root.source_file(path).map_err(local)?;
                        if kind == FileKind::Dds {
                            check_source_content(&mut src, file, &check).map_err(|e| {
                                io::Error::new(e.kind(), format!("{id}/{path}: {e}"))
                            })?;
                        }
                        compare(output, path, &src, kind, expected, &row.action, &check)?;
                    }
                }
            }
            Ok(None)
        },
    )?;
    if let Some(scan) = scan {
        scan.check_stamps(&cancelled).map_err(local)?;
        report.validation.full_source_hashes = ValidationStatus::Passed;
    }
    if let Some(saved) = saved {
        for (path, hash) in &report.resized_sha256 {
            if saved.resized_sha256.get(path) != Some(hash) {
                return Err(invalid(format!(
                    "build-report.json: resized SHA-256 differs for {path}"
                )));
            }
        }
        // Check the legacy builder's recorded fields without treating them as provenance.
        let (recorded_converter, native_at_build) = if report.resized_sha256.is_empty() {
            (None, ValidationStatus::NotRun)
        } else {
            (Some(crate::converter::PIN), ValidationStatus::Passed)
        };
        if saved.resized_sha256.len() != report.resized_sha256.len()
            || saved.converter.as_deref() != recorded_converter
            || saved.written_textures != report.written_textures
            || saved.written_texture_bytes != report.written_texture_bytes
            || saved.validation.native_converter != native_at_build
            || saved.validation.simulator != ValidationStatus::NotRun
        {
            return Err(invalid("build-report.json differs from verified output"));
        }
    }
    check()?;
    inventory::check_disjoint(&sources, std::slice::from_ref(&bundle_root)).map_err(local)?;
    Ok(report)
}
