//! The local package workflow used by both application entry points.
use crate::build::{BuildPhase, build_with_progress, plan_id, preflight_build};
use crate::inventory::{discover_packages, validate_roots};
use crate::models::{BuildReport, Inventory, Plan, TextureAction};
use crate::planning::{PlanError, preview_aggressive};
use crate::validation::verify_completed_with_cancel;
use std::io;
use std::path::{Path, PathBuf};

pub const CAPS: [u32; 4] = [4096, 2048, 1024, 512];

pub struct Selection {
    pub source: PathBuf,
    pub output: PathBuf,
    pub cap: u32,
}

pub struct Preview {
    pub plan: Plan,
    pub inventory: Inventory,
    pub changed: usize,
    pub blocked: usize,
    pub overlay_bytes: u128,
    pub id: String,
}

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
    fn sources(&self) -> io::Result<Vec<PathBuf>> {
        if !CAPS.contains(&self.cap) {
            return Err(input("expected 512, 1024, 2048 or 4096 pixels".into()));
        }
        discover_packages(&self.source).map_err(|e| input(e.local_detail()))
    }

    fn snapshot(
        &self,
        sources: &[PathBuf],
        cancelled: impl Fn() -> bool,
    ) -> io::Result<(Plan, Inventory)> {
        preview_aggressive(sources, self.cap, cancelled).map_err(|e| {
            let detail = match e {
                PlanError::Scan(error) => error.local_detail(),
                other => other.to_string(),
            };
            input(format!("inspect {}: {detail}", self.source.display()))
        })
    }

    pub fn preview(&self, work: &Path, cancelled: impl Fn() -> bool) -> io::Result<Preview> {
        let sources = self.sources()?;
        preflight_build(&sources, &self.output, work)
            .map_err(|e| input(format!("check source/output/work paths: {e}")))?;
        let (plan, inventory) = self.snapshot(&sources, &cancelled)?;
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
            changed,
            blocked,
            overlay_bytes,
            id,
        })
    }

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

    pub fn verify(&self, cancelled: impl Fn() -> bool) -> io::Result<BuildReport> {
        let sources = self.sources()?;
        validate_roots(&sources, std::slice::from_ref(&self.output))
            .map_err(|e| input(format!("check source/output paths: {}", e.local_detail())))?;
        let (plan, inventory) = self.snapshot(&sources, &cancelled)?;
        verify_completed_with_cancel(&sources, &plan, &inventory, &self.output, true, cancelled)
    }
}
