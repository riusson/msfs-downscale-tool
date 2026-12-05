use super::job::{Review, overlay_checkpoint, preview_package};
use msfs_downscale::build::replacement;
use msfs_downscale::models::Progress;
use msfs_downscale::workflow::{
    Selection,
    collection::{self, Collection},
};
use std::io;

pub struct Batch {
    collection: Collection,
    replace: bool,
    jobs: Vec<(Selection, String)>,
    pub ready: Vec<ReadyGroup>,
    pub skipped: Vec<String>,
    pub ready_page: usize,
    pub skipped_page: usize,
}

pub struct ReadyGroup {
    pub name: String,
    pub label: String,
    pub details: String,
}

pub fn preview(
    library: &Selection,
    replace: bool,
    cancelled: &dyn Fn() -> bool,
    progress: &dyn Fn(&str),
) -> io::Result<Review> {
    progress("Finding packages in the collection…");
    let collection = collection::discover_for_preview(&library.source, cancelled)?;
    let groups = collection.selection_views(library);
    let mut batch = Batch {
        skipped: collection.skipped.clone(),
        collection,
        replace,
        jobs: vec![],
        ready: vec![],
        ready_page: 0,
        skipped_page: 0,
    };
    let mut details = Vec::new();
    let mut textures = Vec::new();
    let check_cancel = || {
        if cancelled() {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "preview cancelled",
            ))
        } else {
            Ok(())
        }
    };
    check_cancel()?;
    let guard = batch.collection.guard(library)?;
    let mut check_paths = guard.preview_paths(replace);
    for group in groups {
        let mut views = group.into_iter();
        let mut group_details = vec![];
        let mut group_textures = vec![];
        for selection in views.by_ref() {
            let label = selection.source.display().to_string();
            progress(&format!("Previewing {label}…"));
            check_cancel()?;
            let result = check_paths(&selection)
                .and_then(|_| preview_package(&selection, replace, cancelled));
            check_cancel()?;
            let review = match result {
                Ok(review) => review,
                Err(error) => {
                    batch.skipped.push(format!("{label}: {error}"));
                    continue;
                }
            };
            group_textures = review.textures;
            for package in &mut group_textures {
                package.name = format!("{} — {label}", package.name);
                if let Some(reason) = &review.blocker {
                    package.skip_reason = Some(review.blockers.first().unwrap_or(reason).clone());
                }
            }
            let name = review.packages.join(", ");
            let label = format!("{label} [{name}]");
            group_details = review.rows;
            if let Some(reason) = review.blocker {
                let reason = review.blockers.first().unwrap_or(&reason);
                batch.skipped.push(format!("{label}: {reason}"));
                group_details.extend(review.blockers);
                continue;
            }
            batch.ready.push(ReadyGroup {
                name,
                label,
                details: format!(
                    "{}\nDestination: {}",
                    review.summary,
                    selection.output.display()
                ),
            });
            batch.jobs.push((selection, review.id));
            break;
        }
        details.extend(group_details);
        textures.extend(group_textures);
        batch
            .skipped
            .extend(views.map(|view| format!("{}: duplicate package view", view.source.display())));
    }
    drop(check_paths);
    Ok(Review {
        id: String::new(),
        blocker: batch.jobs.is_empty().then(|| "No eligible packages".into()),
        blockers: vec![],
        packages: vec![],
        summary: format!("{} eligible add-on groups.", batch.jobs.len()),
        rows: details,
        textures,
        batch: Some(Box::new(batch)),
    })
}

impl Batch {
    pub fn run(
        self,
        library: &Selection,
        cancelled: &dyn Fn() -> bool,
        report: &dyn Fn(&str, Option<Progress>),
    ) -> String {
        let progress = |label: &str| report(label, None);
        let result = (|| {
            progress("Rechecking the reviewed collection and destinations…");
            let current = collection::discover_for_preview(&library.source, cancelled)?;
            if current != self.collection {
                return Err(io::Error::other("collection changed; preview again"));
            }
            let guard = current.guard(library)?;
            let notify = |i: usize, stage: &str, writes| {
                report(
                    &format!(
                        "{} / {}: {stage} — {}",
                        i + 1,
                        self.jobs.len(),
                        self.ready[i].label
                    ),
                    writes,
                )
            };
            if self.replace {
                let mut check_paths = guard.preview_paths(true);
                for (i, (selection, _)) in self.jobs.iter().enumerate() {
                    notify(
                        i,
                        "Checking the reviewed replacement and destination…",
                        None,
                    );
                    if cancelled() {
                        return Ok(vec!["Cancelled — not started".into(); self.jobs.len()]);
                    }
                    if let Err(error) = check_paths(selection) {
                        let mut reports = vec![
                            "Skipped — another group failed preflight".into();
                            self.jobs.len()
                        ];
                        reports[i] = format!("Failed — {error}");
                        return Ok(reports);
                    }
                }
                return replacement::apply_collection_with_progress(
                    &guard, &self.jobs, cancelled, notify,
                );
            }
            Ok(self
                .jobs
                .iter()
                .enumerate()
                .map(|(i, (selection, id))| {
                    if cancelled() {
                        return "Cancelled".into();
                    }
                    notify(i, "Building the reviewed inactive pack…", None);
                    match guard.build(
                        selection,
                        id,
                        overlay_checkpoint(cancelled, |stage, writes| notify(i, stage, writes)),
                    ) {
                        Ok(_) => {
                            format!("Completed — inactive pack: {}", selection.output.display())
                        }
                        Err(error) if cancelled() => format!("Cancelled — {error}"),
                        Err(error) => format!("Failed — {error}"),
                    }
                })
                .collect())
        })();
        let reports = result.unwrap_or_else(|e| {
            let status = if cancelled() { "Cancelled" } else { "Skipped" };
            vec![format!("{status} — collection could not start: {e}"); self.jobs.len()]
        });
        let mut lines: Vec<_> = self
            .ready
            .iter()
            .zip(reports)
            .map(|(group, report)| format!("{}: {report}", group.label))
            .collect();
        lines.extend(self.skipped.into_iter().map(|s| format!("Skipped — {s}")));
        if self.replace {
            lines.push(
                "To restore a group, choose its original package folder, then Restore originals."
                    .into(),
            );
        }
        lines.join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs};

    #[test]
    fn replacement_preflight_reports_the_group_and_can_cancel_before_backups() {
        let fixture = crate::package::Fixture::new();
        let texture = crate::ktx2::texture(133, 4096, 8, 2, &[]);
        for package in ["library/alpha", "library/bravo"] {
            fixture.package(package, &[("panel.ktx2", &texture)]);
        }
        let library = Selection {
            source: fixture.0.join("library"),
            output: fixture.0.join("backups"),
            cap: 2048,
        };
        let review = || {
            preview(&library, true, &|| false, &|_| {})
                .unwrap()
                .batch
                .unwrap()
        };
        let batch = review();
        let cancelled = Cell::new(false);
        let report = batch.run(&library, &|| cancelled.get(), &|phase, _| {
            if phase.starts_with("2 / 2") {
                cancelled.set(true);
            }
        });
        assert_eq!(report.matches(": Cancelled").count(), 2, "{report}");
        assert!(!library.output.exists());

        let batch = review();
        let first = batch.jobs[0].0.output.clone();
        fs::create_dir_all(&library.output).unwrap();
        crate::tests::directory_link(&fixture.0.join("absent"), &batch.jobs[1].0.output, false);
        let report = batch.run(&library, &|| false, &|_, _| {});
        assert!(
            report
                .lines()
                .any(|l| l.contains("alpha") && l.contains(": Skipped")),
            "{report}"
        );
        assert!(
            report.lines().any(|l| l.contains("bravo")
                && l.contains(": Failed")
                && l.contains("already exists")),
            "{report}"
        );
        assert!(!first.exists());
    }
}
