#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod batch;
mod job;
mod log;
#[cfg(any(test, all(windows, feature = "bundled-texconv")))]
mod notices;
mod page;

#[cfg(all(windows, feature = "bundled-texconv"))]
const THIRD_PARTY_NOTICES: &str =
    include_str!("../../target/windows-notices/THIRD-PARTY-NOTICES.txt");

#[cfg(test)]
#[path = "../../tests/support/dds.rs"]
mod dds;
#[cfg(test)]
#[path = "../../tests/support/ktx2.rs"]
mod ktx2;
#[cfg(test)]
#[path = "../../tests/support/package.rs"]
mod package;
#[cfg(test)]
mod tests;

use eframe::egui::{self, Color32};
use job::{Aircraft, Outcome, Review, Task};
use log::SessionLog;
use msfs_downscale::models::Progress;
use msfs_downscale::workflow::Selection;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

fn accent(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(118, 205, 249)
    } else {
        Color32::from_rgb(0, 94, 158)
    }
}

// Wayland's desktop appearance preference comes from the Settings portal.
#[cfg(target_os = "linux")]
fn follow_desktop_theme(ctx: egui::Context) {
    use ashpd::desktop::settings::{ColorScheme, Settings};
    use futures_lite::StreamExt;
    let _ = std::thread::Builder::new()
        .name("desktop-appearance".into())
        .spawn(move || {
            futures_lite::future::block_on(async {
                let settings = Settings::new().await?;
                let mut changes = settings.receive_color_scheme_changed().await?;
                let apply = |scheme| {
                    ctx.set_theme(match scheme {
                        ColorScheme::PreferDark => egui::ThemePreference::Dark,
                        ColorScheme::PreferLight => egui::ThemePreference::Light,
                        _ => egui::ThemePreference::System,
                    })
                };
                apply(settings.color_scheme().await?);
                while let Some(scheme) = changes.next().await {
                    apply(scheme);
                }
                Ok::<_, ashpd::Error>(())
            })
        });
}

enum Event {
    Progress(String, Option<Progress>),
    Finished(std::io::Result<Outcome>),
}

struct Worker {
    events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
    updates_installed_files: bool,
    writes: Option<Progress>,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum Tab {
    Overview,
    Textures,
    Logs,
}

struct Desktop {
    #[cfg(all(windows, feature = "bundled-texconv"))]
    notices: Option<notices::Notices>,
    source: PathBuf,
    aircraft: Option<Aircraft>,
    collection: bool,
    output_parent: Option<PathBuf>,
    output: PathBuf,
    cap: u32,
    replace: bool,
    worker: Option<Worker>,
    review: Option<Review>,
    tab: Tab,
    textures: Vec<job::PackageTextures>,
    log: SessionLog,
    retirement: Option<String>,
    status: String,
    verified: bool,
    details_page: usize,
    blockers_page: usize,
    close_after_job: bool,
}

impl Desktop {
    fn new(ctx: &egui::Context) -> Self {
        ctx.all_styles_mut(|style| {
            style.visuals.override_text_color = Some(if style.visuals.dark_mode {
                Color32::from_gray(232)
            } else {
                Color32::from_gray(38)
            });
            style.spacing.interact_size.y = 30.0;
            style.spacing.button_padding = egui::vec2(12.0, 6.0);
            style.spacing.item_spacing.y = 6.0;
            style.visuals.widgets.active.bg_stroke =
                egui::Stroke::new(2.0_f32, accent(style.visuals.dark_mode));
        });
        Self {
            #[cfg(all(windows, feature = "bundled-texconv"))]
            notices: None,
            source: PathBuf::new(),
            aircraft: None,
            collection: false,
            output_parent: None,
            output: PathBuf::new(),
            cap: 2048,
            replace: false,
            worker: None,
            review: None,
            tab: Tab::Overview,
            textures: vec![],
            log: SessionLog::default(),
            retirement: None,
            status: String::new(),
            verified: false,
            details_page: 0,
            blockers_page: 0,
            close_after_job: false,
        }
    }

    fn start(&mut self, ctx: &egui::Context, task: Task) {
        if self.worker.is_some() {
            return;
        }
        let selection = Selection {
            source: self.source.clone(),
            output: self.output.clone(),
            cap: self.cap,
        };
        let (sender, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let ctx = ctx.clone();
        let updates_installed_files = matches!(task, Task::Replace(_) | Task::Restore);
        if matches!(
            task,
            Task::Preview | Task::PreviewCollection(_) | Task::PreviewReplacement | Task::Aircraft
        ) {
            self.textures.clear();
        }
        self.clear_confirmation();
        self.status = task.label().into();
        self.log.append(&format!(
            "{} · {} · {}",
            self.status,
            self.source.display(),
            cap_label(self.cap)
        ));
        let spawn = std::thread::Builder::new()
            .name("overlay-job".into())
            .spawn(move || {
                let result = task.run(
                    selection,
                    || flag.load(Ordering::Relaxed),
                    |stage, writes| {
                        let _ = sender.send(Event::Progress(stage.to_owned(), writes));
                        ctx.request_repaint();
                    },
                );
                let _ = sender.send(Event::Finished(result));
                ctx.request_repaint();
            });
        match spawn {
            Ok(_) => {
                self.worker = Some(Worker {
                    events,
                    cancel,
                    updates_installed_files,
                    writes: None,
                })
            }
            Err(error) => {
                self.status = format!("Could not start worker: {error}");
                self.log.append(&self.status);
            }
        }
    }

    fn receive(&mut self) {
        let Some(worker) = &mut self.worker else {
            return;
        };
        loop {
            match worker.events.try_recv() {
                Ok(Event::Progress(stage, writes)) => {
                    if stage != self.status {
                        self.log.append(&stage);
                    }
                    self.status = stage;
                    worker.writes = writes;
                }
                Ok(Event::Finished(result)) => {
                    match result {
                        Ok(Outcome::Aircraft(aircraft)) => {
                            self.aircraft = Some(aircraft);
                            self.update_destination();
                            self.status = "Package selected. Ready to preview.".into();
                        }
                        Ok(Outcome::Reviewed(mut review)) => {
                            self.status = if review.blocker.is_none() {
                                "Preview ready. No files have been written.".into()
                            } else if review.batch.is_some() {
                                "No eligible packages. See the skip reasons below.".into()
                            } else if review.blockers.is_empty() {
                                "No pack needed. No supported textures need reducing at this size."
                                    .into()
                            } else {
                                "Preview blocked. Review the reasons below before applying changes."
                                    .into()
                            };
                            for reason in &review.blockers {
                                self.log.append(reason);
                            }
                            if let Some(batch) = &review.batch {
                                self.log.append(&review.summary);
                                for group in &batch.ready {
                                    self.log.append(&group.label);
                                    self.log.append(&group.details);
                                }
                                for reason in &batch.skipped {
                                    self.log.append(&format!("Skipped — {reason}"));
                                }
                            }
                            self.textures = std::mem::take(&mut review.textures);
                            self.review = Some(review);
                        }
                        Ok(Outcome::Verified { report, created }) => {
                            self.verified = true;
                            let message = if created {
                                "Pack created and verified. It is not enabled yet."
                            } else {
                                "Existing pack verified on disk. Activation was not checked."
                            };
                            self.status = format!(
                                "{message}\nTextures in the pack: {}. Location: {}",
                                report.written_textures,
                                self.output.display()
                            );
                            if let Some(summary) = report.resize_summary() {
                                self.status.push('\n');
                                self.status.push_str(&summary);
                            }
                            if created && let Ok(logs) = msfs_downscale::build::log_directory() {
                                self.status
                                    .push_str(&format!("\nBuild logs: {}", logs.display()));
                            }
                        }
                        Ok(Outcome::FinishedReplacement(message)) => self.status = message,
                        Ok(Outcome::BatchReport(message)) => self.status = message,
                        Ok(Outcome::Retirement(review)) => {
                            self.status = review.summary;
                            self.retirement = Some(review.id);
                        }
                        Err(error) if worker.updates_installed_files => {
                            self.status = format!(
                                "Could not finish: {error}. If replacement was interrupted, choose Restore originals."
                            );
                        }
                        Err(error) if worker.cancel.load(Ordering::Relaxed) => {
                            self.log.append(&error.to_string());
                            self.status = "Cancelled.".into()
                        }
                        Err(error) => self.status = format!("Could not finish: {error}"),
                    }
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    self.status =
                        "Worker stopped unexpectedly. Verify any existing output before use."
                            .into();
                    break;
                }
                Err(TryRecvError::Empty) => return,
            }
        }
        self.log.append(&self.status);
        self.worker = None;
    }

    fn invalidate(&mut self) {
        self.textures.clear();
        self.clear_confirmation();
    }

    fn clear_confirmation(&mut self) {
        self.retirement = None;
        self.review = None;
        self.verified = false;
        self.status.clear();
        self.details_page = 0;
        self.blockers_page = 0;
    }

    fn request_cancel(&mut self) {
        if let Some(worker) = &self.worker
            && !worker.cancel.swap(true, Ordering::Relaxed)
        {
            self.log.append("Cancellation requested.");
        }
    }

    fn update_destination(&mut self) {
        self.invalidate();
        self.output.clear();
        let name = self.source.file_name().or_else(|| {
            (self.collection && self.output_parent.is_some())
                .then_some(std::ffi::OsStr::new("add-ons"))
        });
        if let Some(name) = name {
            let mut folder = name.to_owned();
            if self.replace {
                folder.push("-original-backup");
            } else {
                folder.push(format!("-downscaled-textures-{}", cap_label(self.cap)));
            }
            self.output = match &self.output_parent {
                Some(parent) => parent.join(folder),
                None => self.source.with_file_name(folder),
            };
        }
    }
}

fn cap_label(cap: u32) -> &'static str {
    match cap {
        4096 => "4K",
        2048 => "2K",
        1024 => "1K",
        _ => "512",
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.receive();
        let busy = self.worker.is_some();
        if ctx.input(|i| i.viewport().close_requested()) && busy {
            self.request_cancel();
            self.close_after_job = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        } else if self.close_after_job && !busy {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if let Some(worker) = &self.worker {
            let writes = worker.writes;
            let requested = worker.cancel.load(Ordering::Relaxed);
            egui::TopBottomPanel::bottom("job-progress").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let label = if requested { "Cancelling…" } else { "Cancel" };
                    if ui
                        .add_enabled(!requested, egui::Button::new(label))
                        .clicked()
                    {
                        self.request_cancel();
                    }
                    if writes.is_none() {
                        ui.spinner();
                    }
                    let status = ui.add(egui::Label::new(&self.status).truncate());
                    ui.ctx().accesskit_node_builder(status.id, |node| {
                        node.set_live(egui::accesskit::Live::Polite)
                    });
                    status.on_hover_text(&self.status);
                });
                if let Some(writes) = writes {
                    let completed = writes.completed_textures;
                    let total = writes.total_textures;
                    ui.add(
                        egui::ProgressBar::new(completed as f32 / total.max(1) as f32)
                            .text(format!("{completed} / {total} textures written")),
                    );
                }
            });
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            #[cfg(all(windows, feature = "bundled-texconv"))]
            if let Some(notices) = &mut self.notices {
                if notices.show(ui, THIRD_PARTY_NOTICES) {
                    self.notices = None;
                }
                return;
            }
            self.page(ui);
        });
    }
}

fn main() -> eframe::Result {
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("branding/app.png"))
        .map_err(|error| eframe::Error::AppCreation(Box::new(error)))?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_icon(icon)
            .with_title(concat!("MSFS Downscale Tool v", env!("CARGO_PKG_VERSION")))
            .with_inner_size([830.0, 820.0])
            .with_min_inner_size([360.0, 320.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "MSFS Downscale Tool",
        options,
        Box::new(|cc| {
            #[cfg(target_os = "linux")]
            follow_desktop_theme(cc.egui_ctx.clone());
            Ok(Box::new(Desktop::new(&cc.egui_ctx)))
        }),
    );
    // A Windows GUI launch normally has no console for startup errors.
    #[cfg(windows)]
    if let Err(error) = &result {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("MSFS Downscale Tool")
            .set_description(format!(
                "Could not open the desktop window: {error}\n\nCheck that the graphics driver supports OpenGL, or use the CLI."
            ))
            .show();
    }
    result
}
