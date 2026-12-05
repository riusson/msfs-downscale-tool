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

pub const RULE_REVISION: &str = "aggressive-v5";

#[derive(Clone, Default)]
enum MipRequirement {
    #[default]
    Optional,
    Required,
    Invalid(String),
}

fn sidecar_requirement(mut file: &File, path: &str) -> io::Result<MipRequirement> {
    const LIMIT: u64 = 1024 * 1024;
    let invalid = |reason: &str| {
        MipRequirement::Invalid(format!(
            "{path}: cannot check single-level mip policy: {reason}"
        ))
    };
    if file.metadata()?.len() > LIMIT {
        return Ok(invalid("sidecar exceeds 1 MiB"));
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
    Ok(match serde_json::from_slice::<Sidecar>(bytes) {
        Ok(sidecar) if bytes.trim_ascii_start().starts_with(b"{") => {
            if sidecar.flags.iter().any(|f| f == "FL_BITMAP_MIPMAP") {
                MipRequirement::Required
            } else {
                MipRequirement::Optional
            }
        }
        _ => invalid("invalid sidecar flags"),
    })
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

// Keep only the inspected metadata until the same scan has read the companion.
struct TextureInfo {
    dimensions: Dimensions,
    lengths: Vec<u64>,
    asobo_flags: bool,
    conversion: io::Result<Surface>,
}

fn inspect(kind: FileKind, file: &File) -> io::Result<Result<TextureInfo, Decision>> {
    if kind == FileKind::Dds {
        let dds = match Dds::read(file) {
            Ok(dds) => dds,
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                return Ok(Err(decision(TextureAction::Unsupported, e.to_string())));
            }
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                return Ok(Err(decision(TextureAction::Blocked, e.to_string())));
            }
            Err(e) => return Err(e),
        };
        return Ok(Ok(TextureInfo {
            dimensions: dds.surface.size,
            conversion: dds.resize_surface(dds.surface.size, 1),
            lengths: dds.lengths,
            asobo_flags: false,
        }));
    }
    let texture = match Ktx2::read_classified(file) {
        Ok(texture) => texture,
        Err(Ktx2ReadError::Unsupported(reason)) => {
            return Ok(Err(decision(TextureAction::Unsupported, reason)));
        }
        Err(Ktx2ReadError::Malformed(reason)) => {
            return Ok(Err(decision(TextureAction::Blocked, reason)));
        }
        Err(Ktx2ReadError::Io(error)) => return Err(error),
    };
    let count = texture.texture().mip_count;
    let lengths = (0..count)
        .map(|level| texture.payload_length(level))
        .collect::<io::Result<Vec<_>>>()?;
    let dimensions = texture.texture().dimensions;
    Ok(Ok(TextureInfo {
        dimensions,
        lengths,
        asobo_flags: texture.has_asobo_flags(),
        conversion: texture.surface(dimensions, 1),
    }))
}

fn plan_texture(
    cap: u32,
    info: TextureInfo,
    requirement: MipRequirement,
    kind: FileKind,
) -> io::Result<Decision> {
    let TextureInfo {
        dimensions,
        lengths,
        asobo_flags,
        conversion,
    } = info;
    let count = lengths.len() as u32;
    let source_payload_bytes = lengths.iter().sum();
    let estimated =
        |action: TextureAction, reason: &str, result_payload_bytes, resize_input_bytes| {
            let overlay_payload_bytes = if action.writes_texture() {
                result_payload_bytes
            } else {
                0
            };
            Decision {
                action,
                reason: reason.into(),
                payload_estimate: Some(PayloadEstimate {
                    source_payload_bytes,
                    result_payload_bytes,
                    overlay_payload_bytes,
                    resize_input_bytes,
                }),
            }
        };
    let fit = first_fitting_mip(dimensions, count, cap);
    let (source_level, target) = match fit {
        Some((0, _)) => {
            return Ok(estimated(
                TextureAction::Keep { dimensions },
                "base level fits the cap",
                source_payload_bytes,
                None,
            ));
        }
        Some(pair) => pair,
        None => {
            let longest = u64::from(dimensions.width.max(dimensions.height));
            let scale =
                |n: u32| ((u64::from(n) * u64::from(cap) + longest / 2) / longest).max(1) as u32;
            let target = Dimensions {
                width: scale(dimensions.width),
                height: scale(dimensions.height),
            };
            (count - 1, target)
        }
    };
    if kind == FileKind::Dds
        && (!target.width.is_multiple_of(4) || !target.height.is_multiple_of(4))
    {
        return Ok(decision(
            TextureAction::Blocked,
            format!(
                "DDS target {}x{}: top-level width and height must be multiples of 4 for block compression",
                target.width, target.height
            ),
        ));
    }
    let full_count = target.width.max(target.height).ilog2() + 1;
    let mut mip_count = if fit.is_none() && source_level != 0 {
        full_count
    } else {
        count - source_level
    };
    let needs_chain = mip_count == 1 && matches!(requirement, MipRequirement::Required);
    if mip_count == 1 {
        match requirement {
            MipRequirement::Required if full_count > 1 => mip_count = full_count,
            MipRequirement::Required => {
                return Ok(decision(
                    TextureAction::Blocked,
                    "1x1 output cannot contain multiple mip levels",
                ));
            }
            MipRequirement::Invalid(reason) => return Ok(decision(TextureAction::Blocked, reason)),
            MipRequirement::Optional if source_level != 0 && asobo_flags => {
                return Ok(decision(
                    TextureAction::Blocked,
                    "cannot establish single-level mip policy for embedded ASOBO_flags",
                ));
            }
            MipRequirement::Optional => (),
        }
    }
    if fit.is_some() && !needs_chain {
        return Ok(estimated(
            TextureAction::RetainMipTail {
                first_level: source_level,
                target,
            },
            "retain the largest stored mip that fits the cap and all smaller levels",
            lengths[source_level as usize..].iter().sum(),
            None,
        ));
    }
    let input_bytes = lengths[source_level as usize];
    if let Err(e) = crate::formats::dds::check_resize_input_size(input_bytes) {
        return Ok(decision(TextureAction::Blocked, e.to_string()));
    }
    let mut surface = match conversion {
        Ok(surface) => surface,
        Err(e) => return Ok(decision(TextureAction::Blocked, e.to_string())),
    };
    surface.size = target;
    surface.count = mip_count;
    let bytes = surface
        .lengths()?
        .iter()
        .try_fold(0u64, |sum, n| sum.checked_add(*n))
        .ok_or_else(|| io::Error::other("converted payload size overflow"))?;
    Ok(estimated(
        TextureAction::Resize {
            source_level,
            target,
            mip_count,
            retain_top: fit.is_some(),
        },
        if fit.is_some() {
            "retain the compressed top mip and generate smaller levels through 1x1"
        } else if needs_chain {
            "resize and generate required mip levels through 1x1"
        } else {
            "resize with pinned Windows texconv"
        },
        bytes,
        Some(input_bytes),
    ))
}

#[test]
fn texconv_input_limit_applies_to_the_selected_mip_including_its_dx10_header() {
    let dimensions = Dimensions {
        width: 65536,
        height: 65536,
    };
    let plan = |lengths: &[u64]| {
        plan_texture(
            512,
            TextureInfo {
                dimensions,
                lengths: lengths.to_vec(),
                asobo_flags: false,
                conversion: Surface::new(145, 1, false, dimensions, 1),
            },
            MipRequirement::Optional,
            FileKind::Ktx2,
        )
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
    preview_with_dimensions(sources, max_dimension, cancelled, |_, _, _| {})
}

pub(crate) fn preview_with_dimensions(
    sources: &[PathBuf],
    max_dimension: u32,
    cancelled: impl Fn() -> bool,
    observe_dds: impl FnMut(&str, &str, Dimensions),
) -> Result<(Plan, Inventory), PlanError> {
    let roots = inventory::checked_sources(sources, &[])?;
    let (plan, inventory) = cancellable_snapshot(&roots, max_dimension, cancelled, observe_dds)?;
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
    cancellable_snapshot(&roots, max_dimension, cancelled, |_, _, _| {})
}

fn cancellable_snapshot(
    roots: &[inventory::Root],
    max_dimension: u32,
    cancelled: impl Fn() -> bool,
    observe_dds: impl FnMut(&str, &str, Dimensions),
) -> Result<(Plan, Inventory), PlanError> {
    snapshot(
        roots,
        max_dimension,
        |path, _| {
            if cancelled() {
                Err(InventoryError::at("preview cancelled", path))
            } else {
                Ok(())
            }
        },
        true,
        observe_dds,
    )
}

pub(crate) fn snapshot_from_roots(
    sources: &[inventory::Root],
    max_dimension: u32,
    on_chunk: impl FnMut(&str, usize) -> inventory::Result<()>,
) -> Result<(Plan, Inventory), PlanError> {
    snapshot(sources, max_dimension, on_chunk, true, |_, _, _| {})
}

pub(crate) fn snapshot(
    sources: &[inventory::Root],
    max_dimension: u32,
    on_chunk: impl FnMut(&str, usize) -> inventory::Result<()>,
    overlay: bool,
    mut observe_dds: impl FnMut(&str, &str, Dimensions),
) -> Result<(Plan, Inventory), PlanError> {
    if max_dimension == 0 {
        return Err(PlanError::InvalidRequest(
            "max_dimension must be positive".into(),
        ));
    }
    let mut inspected = BTreeMap::<String, BTreeMap<String, _>>::new();
    let mut sidecars = BTreeMap::<String, BTreeMap<String, MipRequirement>>::new();
    let inventory = inventory::scan_with_inspection(sources, on_chunk, |id, path, kind, file| {
        if kind == FileKind::Sidecar {
            let requirement = sidecar_requirement(file, path)
                .map_err(|_| InventoryError::at("cannot inspect sidecar for planning", path))?;
            sidecars
                .entry(id.into())
                .or_default()
                .insert(path.into(), requirement);
            return Ok(());
        }
        let row = inspect(kind, file)
            .map_err(|_| InventoryError::at("cannot inspect texture for planning", path))?;
        if kind == FileKind::Dds
            && let Ok(info) = &row
        {
            observe_dds(id, path, info.dimensions);
        }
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
            if let Some(info) = inspected
                .get_mut(id)
                .and_then(|entries| entries.remove(path))
            {
                let info = match info {
                    Ok(info) => info,
                    Err(row) => {
                        rows.insert(path.clone(), row);
                        continue;
                    }
                };
                let row = if info.dimensions.width.max(info.dimensions.height) > max_dimension
                    && file
                        .sidecar
                        .as_ref()
                        .is_some_and(|s| package.missing.contains(s))
                {
                    decision(
                        TextureAction::Unsupported,
                        "declared texture sidecar is missing",
                    )
                } else {
                    let requirement = file
                        .sidecar
                        .as_ref()
                        .and_then(|sidecar| sidecars.get(id)?.get(sidecar))
                        .cloned()
                        .unwrap_or_default();
                    plan_texture(max_dimension, info, requirement, file.kind)
                        .map_err(|_| InventoryError::at("cannot calculate planned payload", path))?
                };
                if row.action.writes_texture() {
                    replacements.push((id.as_str(), path.as_str()));
                }
                rows.insert(path.clone(), row);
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
