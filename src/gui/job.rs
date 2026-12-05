use msfs_downscale::build::BuildPhase;
use msfs_downscale::models::{BuildReport, Dimensions, Inventory, Plan, Progress, TextureAction};
use msfs_downscale::workflow::{DdsDimensions, Preview, Selection};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;

pub struct Aircraft {
    pub selected: String,
    pub packages: BTreeMap<String, String>,
}

impl Aircraft {
    fn discover(source: &Path, cancelled: impl Fn() -> bool) -> io::Result<Self> {
        use msfs_downscale::inventory::{discover_packages, package_title};
        let roots = discover_packages(source).map_err(|e| io::Error::other(e.local_detail()))?;
        let mut packages = BTreeMap::new();
        let mut selected = String::new();
        for root in roots {
            if cancelled() {
                return Err(io::Error::other("cancelled"));
            }
            let id = root
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let title = package_title(&root).map_err(|e| io::Error::other(format!(
                "Choose the add-on folder containing manifest.json and layout.json. {id}: {}", e.local_detail()
            )))?.unwrap_or_else(|| id.replace(['-', '_'], " "));
            if source
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(root.file_name().unwrap_or_default()))
            {
                selected.clone_from(&title);
            }
            packages.insert(id, title);
        }
        Ok(Self { selected, packages })
    }
}

pub enum Task {
    Aircraft,
    Preview,
    Build(String),
    Verify,
    PreviewReplacement,
    Replace(String),
    Restore,
    ReviewRetirement,
    Retire(String),
    PreviewCollection(bool),
    RunCollection(Box<super::batch::Batch>),
}

pub enum Outcome {
    Aircraft(Aircraft),
    Reviewed(Review),
    BatchReport(String),
    FinishedReplacement(String),
    Retirement(msfs_downscale::build::replacement::Retirement),
    Verified { report: BuildReport, created: bool },
}

pub struct Review {
    pub id: String,
    pub blocker: Option<String>,
    pub blockers: Vec<String>,
    pub packages: Vec<String>,
    pub summary: String,
    pub rows: Vec<String>,
    pub textures: Vec<PackageTextures>,
    pub batch: Option<Box<super::batch::Batch>>,
}

pub struct PackageTextures {
    pub name: String,
    pub skip_reason: Option<String>,
    pub rows: Vec<String>,
    pub page: usize,
}

fn size(value: Option<Dimensions>) -> String {
    value.filter(|d| d.width > 0 && d.height > 0).map_or_else(
        || "unknown".into(),
        |d| format!("{} × {}", d.width, d.height),
    )
}

fn texture_path(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("dds") || ext.eq_ignore_ascii_case("ktx2"))
}

fn texture_groups(plan: &Plan, inventory: &Inventory, dds: &DdsDimensions) -> Vec<PackageTextures> {
    plan.packages
        .iter()
        .map(|(id, entries)| {
            let mut rows = Vec::new();
            for (path, row) in entries {
                if !texture_path(path) {
                    continue;
                }
                let original = inventory.packages[id]
                    .textures
                    .get(path)
                    .map(|t| t.dimensions)
                    .or_else(|| dds.get(id)?.get(path).copied());
                let (action, target) = match row.action {
                    TextureAction::RetainMipTail { target, .. } => {
                        ("Trim mip levels".into(), Some(target))
                    }
                    TextureAction::Resize {
                        target,
                        mip_count,
                        retain_top,
                        ..
                    } => (
                        if retain_top {
                            format!("Keep top mip; generate {} smaller mips", mip_count - 1)
                        } else {
                            format!("Resize with texconv ({mip_count} mips)")
                        },
                        Some(target),
                    ),
                    TextureAction::Keep { dimensions } => ("Unchanged".into(), Some(dimensions)),
                    TextureAction::Unsupported => ("Excluded".into(), None),
                    TextureAction::Blocked => ("Blocked".into(), None),
                };
                let target = target.map_or_else(|| "no output".into(), |d| size(Some(d)));
                let mut line = format!(
                    "{path}\n{action} · Source: {} · Target: {target} — {}",
                    size(original),
                    row.reason
                );
                if let Some(bytes) = &row.payload_estimate {
                    use std::fmt::Write;
                    let _ = write!(
                        line,
                        " · {} to {} payload bytes",
                        bytes.source_payload_bytes, bytes.result_payload_bytes
                    );
                }
                rows.push(line);
            }
            PackageTextures {
                name: id.clone(),
                skip_reason: None,
                rows,
                page: 0,
            }
        })
        .collect()
}

impl From<Preview> for Review {
    fn from(preview: Preview) -> Self {
        let mut blocker = preview.build_blocker();
        let textures = texture_groups(&preview.plan, &preview.inventory, &preview.dds_dimensions);
        let packages = preview.plan.packages.keys().cloned().collect();
        let mut blocked_rows = Vec::new();
        let mut rows = Vec::new();
        let mut needs_converter = false;
        let mut kept = 0;
        let mut excluded = 0;
        let mut exclusions = BTreeSet::new();
        for (id, entries) in preview.plan.packages {
            for (path, row) in entries {
                match row.action {
                    TextureAction::RetainMipTail { .. } => (),
                    TextureAction::Resize { .. } => needs_converter = true,
                    TextureAction::Keep { .. } => kept += 1,
                    TextureAction::Unsupported => {
                        if !texture_path(&path) {
                            rows.push(format!("Excluded {id}/{path} — {}", row.reason));
                            continue;
                        }
                        excluded += 1;
                        exclusions.insert(row.reason.clone());
                    }
                    TextureAction::Blocked => {
                        blocked_rows.push(format!("{id}/{path} — {}", row.reason))
                    }
                }
            }
        }
        if needs_converter && let Err(error) = msfs_downscale::build::converter_formats(None) {
            let reason = format!("Use the packaged Windows GUI to resize these textures. {error}");
            blocker.get_or_insert_with(|| reason.clone());
            blocked_rows.push(reason);
        }
        let reasons = exclusions.into_iter().collect::<Vec<_>>().join("; ");
        Self {
            batch: None,
            id: preview.id,
            blocker,
            blockers: blocked_rows,
            packages,
            summary: format!(
                "Textures reduced: {}     Unchanged: {kept}     Excluded: {excluded}     Blocked: {}\n{}Estimated texture payload: {} bytes (excluding metadata and sidecars).",
                preview.changed,
                preview.blocked,
                if reasons.is_empty() {
                    String::new()
                } else {
                    format!("Excluded from the pack: {reasons}.\n")
                },
                preview.overlay_bytes
            ),
            rows,
            textures,
        }
    }
}

pub fn preview_package(
    selection: &Selection,
    replace: bool,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Review> {
    if !replace {
        return selection
            .preview(
                &selection.output.with_file_name(".msfs-downscale-staging"),
                cancelled,
            )
            .map(Review::from);
    }
    let mut dds = DdsDimensions::new();
    let (p, plan, inventory) = msfs_downscale::build::replacement::preview_with_plan(
        selection,
        cancelled,
        |id, path, size| {
            dds.entry(id.into()).or_default().insert(path.into(), size);
        },
    )?;
    Ok(Review {
        batch: None,
        id: p.id,
        summary: format!(
            "Textures to replace: {}. Full backup: {} bytes. Staging: approximately {} bytes. Converter scratch: approximately {} bytes.{}",
            plan.texture_write_count(),
            p.backup_bytes,
            p.staging_bytes,
            p.converter_bytes,
            p.retention
                .iter()
                .map(|line| format!("\n{line}"))
                .collect::<String>()
        ),
        packages: p.packages,
        rows: p.rows,
        textures: texture_groups(&plan, &inventory, &dds),
        blocker: p.blockers.first().cloned(),
        blockers: p.blockers,
    })
}

pub(super) fn overlay_checkpoint(
    cancelled: impl Fn() -> bool,
    progress: impl Fn(&str, Option<Progress>),
) -> impl Fn(BuildPhase) -> bool {
    let last = Cell::new(None);
    move |phase| {
        if last.replace(Some(phase)) != Some(phase) {
            let (label, writes) = match phase {
                BuildPhase::CheckingPlan => {
                    ("Checking the reviewed plan against current sources…", None)
                }
                BuildPhase::Staging(writes) => {
                    ("Writing the inactive overlay in staging…", Some(writes))
                }
                BuildPhase::Verifying => ("Verifying staged files and source hashes…", None),
                BuildPhase::CheckingSourceStamp => ("Checking sources for changes…", None),
                BuildPhase::BeforePublish => ("Publishing the verified bundle…", None),
            };
            progress(label, writes);
        }
        cancelled()
    }
}

impl Task {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Aircraft => "Select package",
            Self::Preview => "Preview inactive pack",
            Self::PreviewReplacement => "Preview installed replacement",
            Self::Build(_) => "Create inactive pack",
            Self::Replace(_) => "Replace installed textures",
            Self::Verify => "Verify existing pack",
            Self::Restore => "Restore originals",
            Self::ReviewRetirement => "Review previous replacement",
            Self::Retire(_) => "Archive replacement records",
            Self::PreviewCollection(false) => "Preview collection packs",
            Self::PreviewCollection(true) => "Preview collection replacements",
            Self::RunCollection(_) => "Apply reviewed collection",
        }
    }

    pub fn run(
        self,
        selection: Selection,
        cancelled: impl Fn() -> bool,
        report: impl Fn(&str, Option<Progress>),
    ) -> io::Result<Outcome> {
        let progress = |label: &str| report(label, None);
        let work = selection.output.with_file_name(".msfs-downscale-staging");
        match self {
            Self::PreviewCollection(replace) => {
                super::batch::preview(&selection, replace, &cancelled, &progress)
                    .map(Outcome::Reviewed)
            }
            Self::RunCollection(batch) => Ok(Outcome::BatchReport(
                batch.run(&selection, &cancelled, &report),
            )),
            Self::ReviewRetirement => {
                msfs_downscale::build::replacement::review_retirement(&selection.source, cancelled)
                    .map(Outcome::Retirement)
            }
            Self::Retire(id) => {
                msfs_downscale::build::replacement::retire_previous(
                    &selection.source,
                    &id,
                    cancelled,
                )?;
                Ok(Outcome::FinishedReplacement("Reviewed records archived. Installed files, backups and workspaces were left in place.".into()))
            }
            Self::PreviewReplacement => {
                progress("Inspecting installed textures and measuring full-folder backups…");
                preview_package(&selection, true, &cancelled).map(Outcome::Reviewed)
            }
            Self::Replace(id) => {
                msfs_downscale::build::replacement::apply_with_progress(
                    &selection, &id, cancelled, report,
                )?;
                Ok(Outcome::FinishedReplacement(format!(
                    "Installed textures replaced. Keep the full backup at {}.",
                    selection.output.display()
                )))
            }
            Self::Restore => {
                progress(
                    "Checking the full backup and installed files before restoring originals…",
                );
                use msfs_downscale::build::replacement::{RestoreOutcome, restore_with_report};
                let message = match restore_with_report(&selection.source, cancelled)? {
                    RestoreOutcome::CleanedPreparation => {
                        "Interrupted preparation cleaned up. No installed files needed restoring."
                            .into()
                    }
                    RestoreOutcome::Restored {
                        backup,
                        cleanup_pending,
                    } => {
                        let mut text = format!(
                            "Original files restored. Backup retained at {}.",
                            backup.display()
                        );
                        if let Some(warning) = cleanup_pending {
                            text.push_str(&format!("\nStaging cleanup pending: {warning}"));
                        }
                        text
                    }
                };
                Ok(Outcome::FinishedReplacement(message))
            }
            Self::Aircraft => {
                progress("Finding the selected add-on and its related packages…");
                Aircraft::discover(&selection.source, cancelled).map(Outcome::Aircraft)
            }
            Self::Preview => {
                progress("Inspecting packages and planning texture changes…");
                let review = preview_package(&selection, false, &cancelled)?;
                if cancelled() {
                    return Err(io::Error::other("preview cancelled"));
                }
                Ok(Outcome::Reviewed(review))
            }
            Self::Build(id) => selection
                .build(&work, &id, None, overlay_checkpoint(cancelled, report))
                .map(|report| Outcome::Verified {
                    report,
                    created: true,
                }),
            Self::Verify => {
                progress("Verifying the existing bundle against current sources and full hashes…");
                selection.verify(cancelled).map(|report| Outcome::Verified {
                    report,
                    created: false,
                })
            }
        }
    }
}
