use super::job::{Review, preview_package};
use msfs_downscale::build::replacement;
use msfs_downscale::workflow::{
    Selection,
    collection::{self, Collection},
};
use std::io;

pub struct Batch {
    collection: Collection,
    replace: bool,
    jobs: Vec<(Selection, String)>,
    labels: Vec<String>,
    skipped: Vec<String>,
}

pub fn preview(
    library: &Selection,
    replace: bool,
    cancelled: &dyn Fn() -> bool,
    progress: &dyn Fn(&str),
) -> io::Result<Review> {
    progress("Finding packages in the collection…");
    let collection = collection::discover(&library.source, cancelled)?;
    let selections = collection.selections(library);
    let mut batch = Batch {
        skipped: collection
            .skipped
            .iter()
            .map(|s| format!("Skipped — {s}"))
            .collect(),
        collection,
        replace,
        jobs: vec![],
        labels: vec![],
    };
    let mut details = Vec::new();
    let mut summaries = vec![];
    let guard = batch.collection.guard(library)?;
    for selection in selections {
        let label = selection.source.display().to_string();
        progress(&format!("Previewing {label}…"));
        let result = guard
            .check_paths(&selection, replace)
            .and_then(|_| preview_package(&selection, replace, cancelled));
        if cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "preview cancelled",
            ));
        }
        let review = match result {
            Ok(review) => review,
            Err(error) => {
                batch.skipped.push(format!("Skipped — {label}: {error}"));
                continue;
            }
        };
        let label = format!("{label} [{}]", review.packages.join(", "));
        details.extend(review.rows);
        details.extend(review.blockers);
        if let Some(reason) = review.blocker {
            batch.skipped.push(format!("Skipped — {label}: {reason}"));
        } else {
            summaries.push(format!(
                "{label}\n{}\nDestination: {}",
                review.summary,
                selection.output.display()
            ));
            batch.labels.push(label);
            batch.jobs.push((selection, review.id));
        }
    }
    summaries.extend(batch.skipped.iter().cloned());
    Ok(Review {
        id: String::new(),
        blocker: batch.jobs.is_empty().then(|| "No eligible packages".into()),
        blockers: vec![],
        packages: vec![],
        summary: format!(
            "{} eligible add-on groups.\n{}",
            batch.jobs.len(),
            summaries.join("\n")
        ),
        rows: details,
        batch: Some(Box::new(batch)),
    })
}

impl Batch {
    pub fn run(
        self,
        library: &Selection,
        cancelled: &dyn Fn() -> bool,
        progress: &dyn Fn(&str),
    ) -> String {
        let result = (|| {
            progress("Rechecking the reviewed collection and destinations…");
            let current = collection::discover(&library.source, cancelled)?;
            if current != self.collection {
                return Err(io::Error::other("collection changed; preview again"));
            }
            let guard = current.guard(library)?;
            let notify = |i: usize, stage: &str| {
                progress(&format!(
                    "{} / {}: {} — {stage}",
                    i + 1,
                    self.jobs.len(),
                    self.labels[i]
                ))
            };
            if self.replace {
                for (selection, _) in &self.jobs {
                    guard.check_paths(selection, true)?;
                }
                return replacement::apply_collection(&guard, &self.jobs, cancelled, notify);
            }
            Ok(self
                .jobs
                .iter()
                .enumerate()
                .map(|(i, (selection, id))| {
                    if cancelled() {
                        return "Cancelled".into();
                    }
                    notify(i, "Building the reviewed inactive pack…");
                    match guard.build(selection, id, |_| cancelled()) {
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
            vec![
                format!("{} — {e}", if cancelled() { "Cancelled" } else { "Failed" });
                self.jobs.len()
            ]
        });
        let mut lines: Vec<_> = self
            .labels
            .iter()
            .zip(reports)
            .map(|(label, report)| format!("{label}: {report}"))
            .collect();
        lines.extend(self.skipped);
        if self.replace {
            lines.push(
                "To restore a group, choose its original package folder, then Restore originals."
                    .into(),
            );
        }
        lines.join("\n")
    }
}
