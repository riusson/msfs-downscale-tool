//! Read-only, catalog-free Aggressive preview from a guarded source scan.
use crate::formats::dds::{Dds, Surface};
use crate::formats::first_fitting_mip;
use crate::formats::ktx2::{Ktx2, Ktx2ReadError};
use crate::inventory::{self, InventoryError};
use crate::models::{
    Decision, Dimensions, FileKind, Inventory, Mode, PayloadEstimate, Plan, SCHEMA_VERSION,
    TextureAction,
};
use std::{
    collections::BTreeMap,
    fmt,
    fs::File,
    io::{self, Read, Seek},
    path::PathBuf,
};

pub const RULE_REVISION: &str = "aggressive-v4";

fn single_level_sidecar_blocker(mut file: &File) -> io::Result<Option<&'static str>> {
    const LIMIT: u64 = 1024 * 1024;
    if file.metadata()?.len() > LIMIT {
        return Ok(Some(
            "cannot check single-level mip policy: sidecar exceeds 1 MiB",
        ));
    }
    let mut bytes = Vec::new();
    file.rewind()?;
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    #[derive(serde::Deserialize)]
    struct Sidecar {
        #[serde(rename = "Flags", default)]
        flags: Vec<String>,
    }
    let reason = match serde_json::from_slice::<Sidecar>(bytes) {
        Ok(sidecar) if bytes.trim_ascii_start().starts_with(b"{") => sidecar
            .flags
            .iter()
            .any(|f| f == "FL_BITMAP_MIPMAP")
            .then_some("sidecar FL_BITMAP_MIPMAP requires multiple mip levels"),
        _ => Some("cannot check single-level mip policy: invalid sidecar flags"),
    };
    Ok(reason)
}

#[derive(Debug)]
pub enum PlanError {
    InvalidRequest(String),
    Scan(InventoryError),
}

impl PlanError {
    /// Include private package-relative context for local user interfaces.
    pub fn local_detail(&self) -> String {
        match self {
            Self::InvalidRequest(message) => message.clone(),
            Self::Scan(error) => error.local_detail(),
        }
    }
}

impl fmt::Display for PlanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRequest(message) => f.write_str(message),
            Self::Scan(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for PlanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidRequest(_) => None,
            Self::Scan(error) => Some(error),
        }
    }
}

impl From<InventoryError> for PlanError {
    fn from(error: InventoryError) -> Self {
        Self::Scan(error)
    }
}

fn decision(action: TextureAction, reason: impl Into<String>) -> Decision {
    Decision {
        action,
        reason: reason.into(),
        payload_estimate: None,
    }
}

fn inspect(kind: FileKind, file: &File, cap: u32) -> io::Result<(Decision, u32)> {
    if kind == FileKind::Dds {
        let dds = match Dds::read(file) {
            Ok(dds) => dds,
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                return Ok((decision(TextureAction::Unsupported, e.to_string()), 0));
            }
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                return Ok((decision(TextureAction::Blocked, e.to_string()), 0));
            }
            Err(e) => return Err(e),
        };
        let mut row = plan_texture(cap, dds.surface.size, &dds.lengths, false, |size, count| {
            dds.resize_surface(size, count)
        })?;
        if let TextureAction::RetainMipTail { target, .. } | TextureAction::Resize { target, .. } =
            row.action
            && (!target.width.is_multiple_of(4) || !target.height.is_multiple_of(4))
        {
            row = decision(
                TextureAction::Blocked,
                format!(
                    "DDS target {}x{}: top-level width and height must be multiples of 4 for block compression",
                    target.width, target.height
                ),
            );
        }
        return Ok((row, dds.surface.count));
    }
    let texture = match Ktx2::read_classified(file) {
        Ok(texture) => texture,
        Err(Ktx2ReadError::Unsupported(reason)) => {
            return Ok((decision(TextureAction::Unsupported, reason), 0));
        }
        Err(Ktx2ReadError::Malformed(reason)) => {
            return Ok((decision(TextureAction::Blocked, reason), 0));
        }
        Err(Ktx2ReadError::Io(error)) => return Err(error),
    };
    let count = texture.texture().mip_count;
    let lengths = (0..count)
        .map(|level| texture.payload_length(level))
        .collect::<io::Result<Vec<_>>>()?;
    let row = plan_texture(
        cap,
        texture.texture().dimensions,
        &lengths,
        texture.has_asobo_flags(),
        |size, count| texture.surface(size, count),
    )?;
    Ok((row, count))
}

fn plan_texture(
    cap: u32,
    dimensions: Dimensions,
    lengths: &[u64],
    asobo_flags: bool,
    surface: impl FnOnce(Dimensions, u32) -> io::Result<Surface>,
) -> io::Result<Decision> {
    let count = lengths.len() as u32;
    let source_payload_bytes = lengths.iter().sum();
    let (action, reason, result_payload_bytes, overlay_payload_bytes) =
        match first_fitting_mip(dimensions, count, cap) {
            Some((0, _)) => (
                TextureAction::Keep { dimensions },
                "base level fits the cap",
                source_payload_bytes,
                0,
            ),
            Some((first_level, target)) => {
                if count - first_level == 1 && asobo_flags {
                    return Ok(decision(
                        TextureAction::Blocked,
                        "cannot establish single-level mip policy for embedded ASOBO_flags",
                    ));
                }
                let retained = lengths[first_level as usize..].iter().sum();
                (
                    TextureAction::RetainMipTail {
                        first_level,
                        target,
                    },
                    "retain the largest stored mip that fits the cap and all smaller levels",
                    retained,
                    retained,
                )
            }
            None => {
                let longest = u64::from(dimensions.width.max(dimensions.height));
                let scale = |n: u32| {
                    ((u64::from(n) * u64::from(cap) + longest / 2) / longest).max(1) as u32
                };
                let target = Dimensions {
                    width: scale(dimensions.width),
                    height: scale(dimensions.height),
                };
                let source_level = count - 1;
                if let Err(e) =
                    crate::formats::dds::check_resize_input_size(lengths[source_level as usize])
                {
                    return Ok(decision(TextureAction::Blocked, e.to_string()));
                }
                let mip_count = if source_level == 0 {
                    1
                } else {
                    cap.ilog2() + 1
                };
                if mip_count == 1 && source_level != 0 && asobo_flags {
                    return Ok(decision(
                        TextureAction::Blocked,
                        "cannot reduce mip count to one with embedded ASOBO_flags",
                    ));
                }
                let surface = match surface(target, mip_count) {
                    Ok(surface) => surface,
                    Err(e) => return Ok(decision(TextureAction::Blocked, e.to_string())),
                };
                let bytes = surface
                    .lengths()?
                    .iter()
                    .try_fold(0u64, |sum, n| sum.checked_add(*n))
                    .ok_or_else(|| io::Error::other("converted payload size overflow"))?;
                (
                    TextureAction::Resize {
                        source_level,
                        target,
                        mip_count,
                    },
                    "resize with pinned Windows texconv",
                    bytes,
                    bytes,
                )
            }
        };
    let resize_input_bytes = match action {
        TextureAction::Resize { source_level, .. } => Some(lengths[source_level as usize]),
        _ => None,
    };
    Ok(Decision {
        action,
        reason: reason.into(),
        payload_estimate: Some(PayloadEstimate {
            source_payload_bytes,
            result_payload_bytes,
            overlay_payload_bytes,
            resize_input_bytes,
        }),
    })
}

#[test]
fn texconv_input_limit_applies_to_the_selected_mip_including_its_dx10_header() {
    let dimensions = Dimensions {
        width: 65536,
        height: 65536,
    };
    let plan = |lengths: &[u64]| {
        plan_texture(512, dimensions, lengths, false, |size, count| {
            Surface::new(145, 1, false, size, count)
        })
        .unwrap()
    };
    let limit = u64::from(u32::MAX) - 148;
    assert!(matches!(
        plan(&[limit]).action,
        TextureAction::Resize { .. }
    ));
    let oversized = plan(&[limit + 1]);
    assert_eq!(oversized.action, TextureAction::Blocked);
    assert!(oversized.reason.contains("32-bit texconv input size limit"));
    // Two stored BC7 mips: the top alone is 4 GiB, but only level 1 goes to texconv.
    let partial = plan(&[1 << 32, 1 << 30]);
    assert!(matches!(
        partial.action,
        TextureAction::Resize {
            source_level: 1,
            ..
        }
    ));
    assert_eq!(
        partial.payload_estimate.unwrap().resize_input_bytes,
        Some(1 << 30)
    );
}

/// Preview without writing any files. The plan identifies a source snapshot;
/// it does not authorize filesystem access.
pub fn plan_aggressive(sources: &[PathBuf], max_dimension: u32) -> Result<Plan, PlanError> {
    Ok(preview_aggressive(sources, max_dimension, || false)?.0)
}

/// Return the plan and the inventory it was calculated from in one read-only scan.
pub fn preview_aggressive(
    sources: &[PathBuf],
    max_dimension: u32,
    cancelled: impl Fn() -> bool,
) -> Result<(Plan, Inventory), PlanError> {
    let roots = inventory::checked_sources(sources, &[])?;
    let (plan, inventory) = cancellable_snapshot(&roots, max_dimension, cancelled)?;
    crate::build::planned_manifest(&roots, &plan, &inventory)?;
    Ok((plan, inventory))
}

// The verifier applies the priority rules of the completed pack's revision.
pub(crate) fn verification_snapshot(
    sources: &[PathBuf],
    max_dimension: u32,
    cancelled: impl Fn() -> bool,
) -> Result<(Plan, Inventory), PlanError> {
    let roots = inventory::checked_sources(sources, &[])?;
    cancellable_snapshot(&roots, max_dimension, cancelled)
}

fn cancellable_snapshot(
    roots: &[inventory::Root],
    max_dimension: u32,
    cancelled: impl Fn() -> bool,
) -> Result<(Plan, Inventory), PlanError> {
    snapshot_from_roots(roots, max_dimension, |path, _| {
        if cancelled() {
            Err(InventoryError::at("preview cancelled", path))
        } else {
            Ok(())
        }
    })
}

pub(crate) fn snapshot_from_roots(
    sources: &[inventory::Root],
    max_dimension: u32,
    on_chunk: impl FnMut(&str, usize) -> inventory::Result<()>,
) -> Result<(Plan, Inventory), PlanError> {
    snapshot(sources, max_dimension, on_chunk, true)
}

pub(crate) fn snapshot(
    sources: &[inventory::Root],
    max_dimension: u32,
    on_chunk: impl FnMut(&str, usize) -> inventory::Result<()>,
    overlay: bool,
) -> Result<(Plan, Inventory), PlanError> {
    if max_dimension == 0 {
        return Err(PlanError::InvalidRequest(
            "max_dimension must be positive".into(),
        ));
    }
    let mut inspected = BTreeMap::<String, BTreeMap<String, (Decision, u32)>>::new();
    let mut sidecar_blockers = BTreeMap::<String, BTreeMap<String, &'static str>>::new();
    let inventory = inventory::scan_with_inspection(sources, on_chunk, |id, path, kind, file| {
        if kind == FileKind::Sidecar {
            if let Some(reason) = single_level_sidecar_blocker(file)
                .map_err(|_| InventoryError::at("cannot inspect sidecar for planning", path))?
            {
                sidecar_blockers
                    .entry(id.into())
                    .or_default()
                    .insert(path.into(), reason);
            }
            return Ok(());
        }
        let row = inspect(kind, file, max_dimension)
            .map_err(|_| InventoryError::at("cannot inspect texture for planning", path))?;
        inspected
            .entry(id.into())
            .or_default()
            .insert(path.into(), row);
        Ok(())
    })?;
    let mut replacements = Vec::new();
    let mut packages = BTreeMap::<String, BTreeMap<String, Decision>>::new();
    for (id, package) in &inventory.packages {
        let rows = packages.entry(id.clone()).or_default();
        for path in &package.missing {
            rows.insert(
                path.clone(),
                decision(
                    TextureAction::Unsupported,
                    "listed in layout.json but not found on disk",
                ),
            );
        }
        for (path, file) in &package.files {
            if let Some((inspected_row, source_count)) = inspected
                .get_mut(id)
                .and_then(|entries| entries.remove(path))
            {
                let row = rows.entry(path.clone()).or_insert(inspected_row);
                // A positive source count means the container passed structural validation.
                if source_count > 0
                    && !matches!(row.action, TextureAction::Keep { .. })
                    && file
                        .sidecar
                        .as_ref()
                        .is_some_and(|s| package.missing.contains(s))
                {
                    *row = decision(
                        TextureAction::Unsupported,
                        "declared texture sidecar is missing",
                    );
                    continue;
                }
                let count = match row.action {
                    TextureAction::RetainMipTail { first_level, .. } => source_count - first_level,
                    TextureAction::Resize { mip_count, .. } => mip_count,
                    _ => continue,
                };
                if count == 1
                    && let Some(sidecar) = &file.sidecar
                    && let Some(reason) = sidecar_blockers.get(id).and_then(|b| b.get(sidecar))
                {
                    *row = decision(TextureAction::Blocked, format!("{sidecar}: {reason}"));
                    continue;
                }
                replacements.push((id.as_str(), path.as_str()));
            }
        }
    }
    let blockers = if overlay {
        inventory::overlay_mapping_blockers(&inventory, &replacements)?
    } else {
        Vec::new()
    };
    for blocker in blockers {
        if let Some(row) = packages
            .get_mut(&blocker.package)
            .and_then(|rows| rows.get_mut(&blocker.path))
        {
            row.action = TextureAction::Blocked;
            row.payload_estimate = None;
            row.reason.push_str("; ");
            row.reason.push_str(blocker.reason);
        }
    }
    let plan = Plan {
        schema_version: SCHEMA_VERSION,
        source_fingerprint: inventory.source_fingerprint.clone(),
        rule_revision: RULE_REVISION.into(),
        mode: Mode::Aggressive,
        max_dimension,
        packages,
    };
    Ok((plan, inventory))
}
