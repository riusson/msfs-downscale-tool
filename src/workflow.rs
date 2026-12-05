//! The local package workflow used by both application entry points.
use crate::build::{BuildPhase, build_with_progress, plan_id, preflight_build};
use crate::inventory::{discover_packages, validate_roots};
use crate::models::{BuildReport, Dimensions, Inventory, Plan, TextureAction};
use crate::planning::{PlanError, preview_with_dimensions, verification_snapshot};
use crate::validation::verify_completed_with_cancel;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

pub mod collection;

pub const CAPS: [u32; 4] = [4096, 2048, 1024, 512];

/// A selection to review, not a snapshot. Package discovery runs again when building.
#[derive(Clone)]
pub struct Selection {
    pub source: PathBuf,
    pub output: PathBuf,
    pub cap: u32,
}

pub struct Preview {
    pub plan: Plan,
    pub inventory: Inventory,
    pub dds_dimensions: DdsDimensions,
    pub changed: usize,
    pub blocked: usize,
    pub overlay_bytes: u128,
    pub id: String,
}

/// DDS sizes observed during planning, separate from persisted V1 fingerprints.
pub type DdsDimensions = BTreeMap<String, BTreeMap<String, Dimensions>>;

impl Preview {
    pub fn build_blocker(&self) -> Option<String> {
        if self.blocked != 0 {
            Some(format!(
                "blocked package entries: {}; see preview",
                self.blocked
            ))
        } else if self.changed == 0 {
            Some("no textures to replace".into())
        } else {
            None
        }
    }
}

fn input(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

impl Selection {
    fn validate_cap(&self) -> io::Result<()> {
        if !CAPS.contains(&self.cap) {
            return Err(input("expected 512, 1024, 2048 or 4096 pixels".into()));
        }
        Ok(())
    }

    pub(crate) fn sources(&self) -> io::Result<Vec<PathBuf>> {
        self.validate_cap()?;
        discover_packages(&self.source).map_err(|e| input(e.local_detail()))
    }

    fn inspection_error(&self, e: PlanError) -> io::Error {
        input(format!(
            "inspect {}: {}",
            self.source.display(),
            e.local_detail()
        ))
    }

    /// Check the proposed paths and return texture decisions without writing a pack.
    /// A successful scan can still contain blocked rows; see [`Preview::build_blocker`].
    pub fn preview(&self, work: &Path, cancelled: impl Fn() -> bool) -> io::Result<Preview> {
        let sources = self.sources()?;
        preflight_build(&sources, &self.output, work)
            .map_err(|e| input(format!("check source/output/work paths: {e}")))?;
        let mut dds_dimensions = DdsDimensions::new();
        let (plan, inventory) =
            preview_with_dimensions(&sources, self.cap, &cancelled, |id, path, size| {
                dds_dimensions
                    .entry(id.into())
                    .or_default()
                    .insert(path.into(), size);
            })
            .map_err(|e| self.inspection_error(e))?;
        let mut changed = 0;
        let mut blocked = 0;
        let mut overlay_bytes = 0;
        for row in plan.packages.values().flat_map(|rows| rows.values()) {
            match row.action {
                TextureAction::RetainMipTail { .. } | TextureAction::Resize { .. } => changed += 1,
                TextureAction::Blocked => blocked += 1,
                _ => (),
            }
            if let Some(size) = &row.payload_estimate {
                overlay_bytes += u128::from(size.overlay_payload_bytes);
            }
        }
        let id = plan_id(&plan)?;
        if cancelled() {
            return Err(io::Error::other("preview cancelled"));
        }
        Ok(Preview {
            plan,
            inventory,
            dds_dimensions,
            changed,
            blocked,
            overlay_bytes,
            id,
        })
    }

    /// Build only if the fresh plan matches the ID from the user's preview.
    /// The checkpoint receives the current phase and returns `true` to cancel.
    pub fn build(
        &self,
        work: &Path,
        reviewed_id: &str,
        texconv: Option<&Path>,
        checkpoint: impl Fn(BuildPhase) -> bool,
    ) -> io::Result<BuildReport> {
        build_with_progress(
            &self.sources()?,
            self.cap,
            reviewed_id,
            &self.output,
            work,
            texconv,
            checkpoint,
        )
    }

    /// Reconstruct the expected plan from the sources and verify the existing pack,
    /// including full source hashes. This does not activate the pack in the simulator.
    pub fn verify(&self, cancelled: impl Fn() -> bool) -> io::Result<BuildReport> {
        self.validate_cap()?;
        let selected = std::path::absolute(&self.source)?;
        let sources = if crate::inventory::secondary_fenix_member(&selected)
            && let Some(id) = selected.file_name().and_then(|n| n.to_str())
            && crate::validation::standalone_overlay(&self.output, id, self.cap)?
        {
            vec![self.source.clone()]
        } else {
            discover_packages(&self.source).map_err(|e| input(e.local_detail()))?
        };
        validate_roots(&sources, std::slice::from_ref(&self.output))
            .map_err(|e| input(format!("check source/output paths: {}", e.local_detail())))?;
        let (plan, inventory) = verification_snapshot(&sources, self.cap, &cancelled)
            .map_err(|e| self.inspection_error(e))?;
        verify_completed_with_cancel(&sources, &plan, &inventory, &self.output, true, cancelled)
    }
}
