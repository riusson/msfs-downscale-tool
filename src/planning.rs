//! Read-only, catalog-free Aggressive preview from a guarded source scan.
use crate::formats::ktx2::{CapFit, Ktx2, Ktx2ReadError};
use crate::inventory::{self, InventoryError};
use crate::models::{
    Decision, FileKind, Inventory, Mode, PayloadEstimate, Plan, SCHEMA_VERSION, TextureAction,
};
use std::{collections::BTreeMap, fmt, fs::File, io, path::PathBuf};

pub const RULE_REVISION: &str = "aggressive-v1";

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
    let (action, reason, result_payload_bytes, overlay_payload_bytes) =
        match texture.fit_cap(cap)? {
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
            CapFit::ReencodingRequired { .. } => {
                return Ok(decision(
                    TextureAction::Blocked,
                    "no stored mip fits the cap; re-encoding required",
                ));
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

pub(crate) fn aggressive_snapshot(
    sources: &[PathBuf],
    max_dimension: u32,
    on_chunk: impl FnMut(&str, usize) -> inventory::Result<()>,
) -> Result<(Plan, Inventory), PlanError> {
    if max_dimension == 0 {
        return Err(PlanError::InvalidRequest(
            "max_dimension must be positive".into(),
        ));
    }
    let mut packages = BTreeMap::<String, BTreeMap<String, Decision>>::new();
    let inventory = inventory::scan_with_inspection(sources, on_chunk, |id, path, file| {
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
        for (path, file) in &package.files {
            if file.kind == FileKind::Dds {
                rows.insert(
                    path.clone(),
                    decision(
                        TextureAction::Unsupported,
                        "DDS source textures are unsupported",
                    ),
                );
            } else if matches!(
                rows.get(path).map(|row| &row.action),
                Some(TextureAction::RetainMipTail { .. })
            ) {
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
