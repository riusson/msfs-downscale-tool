//! Read-only, catalog-free Aggressive preview from a guarded source scan.
use crate::formats::ktx2::{CapFit, Ktx2, Ktx2ReadError};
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

pub const RULE_REVISION: &str = "aggressive-v3";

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

fn inspect(file: &File, cap: u32) -> io::Result<Decision> {
    let texture = match Ktx2::read_classified(file) {
        Ok(texture) => texture,
        Err(Ktx2ReadError::Unsupported(reason)) => {
            return Ok(decision(TextureAction::Unsupported, reason));
        }
        Err(Ktx2ReadError::Malformed(reason)) => {
            return Ok(decision(TextureAction::Blocked, reason));
        }
        Err(Ktx2ReadError::Io(error)) => return Err(error),
    };
    let source_payload_bytes = texture.total_payload_bytes();
    let (action, reason, result_payload_bytes, overlay_payload_bytes) = match texture
        .fit_cap(cap)?
    {
        CapFit::Keep { dimensions } => (
            TextureAction::Keep { dimensions },
            "base level fits the cap",
            source_payload_bytes,
            0,
        ),
        CapFit::RetainMipTail {
            first_level,
            target,
        } => {
            if texture.texture().mip_count - first_level == 1 && texture.has_asobo_flags() {
                return Ok(decision(
                    TextureAction::Blocked,
                    "cannot establish single-level mip policy for embedded ASOBO_flags",
                ));
            }
            let mut retained = 0;
            for level in first_level..texture.texture().mip_count {
                retained += texture.payload_length(level)?;
            }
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
        CapFit::ReencodingRequired { dimensions } => {
            let longest = u64::from(dimensions.width.max(dimensions.height));
            let scale =
                |n: u32| ((u64::from(n) * u64::from(cap) + longest / 2) / longest).max(1) as u32;
            let target = Dimensions {
                width: scale(dimensions.width),
                height: scale(dimensions.height),
            };
            let source_level = texture.texture().mip_count - 1;
            let mip_count = if source_level == 0 {
                1
            } else {
                cap.ilog2() + 1
            };
            if mip_count == 1 && source_level != 0 && texture.has_asobo_flags() {
                return Ok(decision(
                    TextureAction::Blocked,
                    "cannot reduce mip count to one with embedded ASOBO_flags",
                ));
            }
            let surface = match texture.surface(target, mip_count) {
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
    Ok(Decision {
        action,
        reason: reason.into(),
        payload_estimate: Some(PayloadEstimate {
            source_payload_bytes,
            result_payload_bytes,
            overlay_payload_bytes,
        }),
    })
}

/// Preview without writing any files. The plan identifies a source snapshot;
/// it does not authorize filesystem access.
pub fn plan_aggressive(sources: &[PathBuf], max_dimension: u32) -> Result<Plan, PlanError> {
    Ok(aggressive_snapshot(sources, max_dimension, |_, _| Ok(()))?.0)
}

/// Return the plan and the inventory it was calculated from in one read-only scan.
pub fn preview_aggressive(
    sources: &[PathBuf],
    max_dimension: u32,
    cancelled: impl Fn() -> bool,
) -> Result<(Plan, Inventory), PlanError> {
    aggressive_snapshot(sources, max_dimension, |path, _| {
        if cancelled() {
            Err(InventoryError::at("preview cancelled", path))
        } else {
            Ok(())
        }
    })
}

pub(crate) fn aggressive_snapshot(
    sources: &[PathBuf],
    max_dimension: u32,
    on_chunk: impl FnMut(&str, usize) -> inventory::Result<()>,
) -> Result<(Plan, Inventory), PlanError> {
    snapshot_from_roots(
        &inventory::checked_sources(sources, &[])?,
        max_dimension,
        on_chunk,
    )
}

pub(crate) fn snapshot_from_roots(
    sources: &[inventory::Root],
    max_dimension: u32,
    on_chunk: impl FnMut(&str, usize) -> inventory::Result<()>,
) -> Result<(Plan, Inventory), PlanError> {
    if max_dimension == 0 {
        return Err(PlanError::InvalidRequest(
            "max_dimension must be positive".into(),
        ));
    }
    let mut packages = BTreeMap::<String, BTreeMap<String, Decision>>::new();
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
        let row = inspect(file, max_dimension)
            .map_err(|_| InventoryError::at("cannot inspect KTX2 for planning", path))?;
        packages
            .entry(id.into())
            .or_default()
            .insert(path.into(), row);
        Ok(())
    })?;
    let mut replacements = Vec::new();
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
            if file.kind == FileKind::Dds {
                rows.insert(
                    path.clone(),
                    decision(
                        TextureAction::Unsupported,
                        "DDS source textures are unsupported",
                    ),
                );
            } else if let Some(row) = rows.get_mut(path) {
                let count = match row.action {
                    TextureAction::RetainMipTail { first_level, .. } => {
                        package.textures[path].mip_count - first_level
                    }
                    TextureAction::Resize { mip_count, .. } => mip_count,
                    _ => continue,
                };
                if file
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
    for blocker in inventory::overlay_mapping_blockers(&inventory, &replacements)? {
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
