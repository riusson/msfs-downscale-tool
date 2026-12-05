use super::{Desktop, Tab, Task, accent, cap_label};
use eframe::egui::{self, Color32, RichText, Ui};
use msfs_downscale::workflow::CAPS;

fn section(ui: &mut Ui, heading: &str, content: impl FnOnce(&mut Ui)) {
    ui.add_space(12.0);
    ui.heading(heading);
    let fill = if ui.visuals().dark_mode {
        Color32::from_gray(44)
    } else {
        Color32::WHITE
    };
    egui::Frame::group(ui.style())
        .fill(fill)
        .corner_radius(6)
        .inner_margin(14)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            content(ui);
        });
}

fn primary(ui: &mut Ui, enabled: bool, label: &str) -> bool {
    let dark = ui.visuals().dark_mode;
    let text = RichText::new(label).color(if dark { Color32::BLACK } else { Color32::WHITE });
    ui.add_enabled(enabled, egui::Button::new(text).fill(accent(dark)))
        .clicked()
}

fn file_rows(ui: &mut Ui, rows: &[String], page: &mut usize) {
    paged_rows(ui, rows, page, |ui, row| {
        ui.label(row);
    });
}

fn paged_rows<T>(ui: &mut Ui, rows: &[T], page: &mut usize, row_ui: impl Fn(&mut Ui, &T)) {
    const PER_PAGE: usize = 12;
    let start = *page * PER_PAGE;
    for row in rows.iter().skip(start).take(PER_PAGE) {
        row_ui(ui, row);
    }
    if rows.len() > PER_PAGE {
        ui.horizontal_wrapped(|ui| {
            ui.label(format!(
                "Page {} of {}",
                *page + 1,
                rows.len().div_ceil(PER_PAGE)
            ));
            if ui
                .add_enabled(*page > 0, egui::Button::new("Previous"))
                .clicked()
            {
                *page -= 1;
            }
            if ui
                .add_enabled(start + PER_PAGE < rows.len(), egui::Button::new("Next"))
                .clicked()
            {
                *page += 1;
            }
        });
    }
}

fn result_heading(ui: &Ui, ready: bool) -> RichText {
    if ready {
        RichText::new("✔ Ready to downscale")
            .strong()
            .color(accent(ui.visuals().dark_mode))
    } else {
        RichText::new("— Not downscaled")
            .strong()
            .color(ui.visuals().strong_text_color())
    }
}

fn collection_results(ui: &mut Ui, batch: &mut super::batch::Batch) {
    if !batch.ready.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(result_heading(ui, true));
            ui.label(format!("({})", batch.ready.len()));
        });
    }
    paged_rows(ui, &batch.ready, &mut batch.ready_page, |ui, group| {
        egui::CollapsingHeader::new(&group.name)
            .id_salt(&group.label)
            .show(ui, |ui| {
                ui.label(&group.label);
                ui.label(&group.details);
            });
    });
    if !batch.skipped.is_empty() {
        ui.add_space(6.0);
        ui.separator();
        egui::CollapsingHeader::new(
            RichText::new(format!("— Not downscaled ({})", batch.skipped.len())).strong(),
        )
        .id_salt(("skipped-preview-entries", batch.ready.is_empty()))
        .default_open(batch.ready.is_empty())
        .show(ui, |ui| {
            ui.label("These packages or paths will be left alone.");
            paged_rows(ui, &batch.skipped, &mut batch.skipped_page, |ui, reason| {
                ui.separator();
                ui.label(reason);
            });
        });
    }
}

impl Desktop {
    pub(super) fn page(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            for (tab, label) in [
                (Tab::Overview, "Overview"),
                (Tab::Textures, "Textures"),
                (Tab::Logs, "Logs"),
            ] {
                ui.selectable_value(&mut self.tab, tab, label);
            }
        });
        ui.separator();
        if self.tab == Tab::Logs {
            self.log.show(ui);
        } else {
            egui::ScrollArea::vertical()
                .id_salt(self.tab)
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    if self.tab == Tab::Overview {
                        self.overview(ui);
                    } else {
                        ui.heading("Reviewed textures");
                        if self.textures.is_empty() {
                            ui.label(
                                "Use Preview changes on Overview to inspect textures by package.",
                            );
                        }
                        for package in &mut self.textures {
                            let prefix = if package.skip_reason.is_some() {
                                "Skipped — "
                            } else {
                                ""
                            };
                            egui::CollapsingHeader::new(format!(
                                "{prefix}{} · {} textures",
                                package.name,
                                package.rows.len()
                            ))
                            .id_salt(&package.name)
                            .show(ui, |ui| {
                                if let Some(reason) = &package.skip_reason {
                                    ui.strong("This group will not be changed.");
                                    ui.label(reason);
                                }
                                if package.rows.is_empty() {
                                    ui.label("No texture entries in this package.");
                                }
                                file_rows(ui, &package.rows, &mut package.page);
                            });
                        }
                    }
                    if let Some(widget) = ui
                        .memory(|m| m.focused())
                        .and_then(|id| ui.ctx().read_response(id))
                        && widget.has_focus()
                        && widget.gained_focus()
                        && widget.rect.top() >= ui.min_rect().top()
                    {
                        widget.scroll_to_me(None);
                    }
                });
        }
        if let Some(widget) = ui
            .memory(|m| m.focused())
            .and_then(|id| ui.ctx().read_response(id))
            && widget.has_focus()
        {
            ui.painter().rect_stroke(
                widget.rect.expand(2.0),
                5,
                (2.0, accent(ui.visuals().dark_mode)),
                egui::StrokeKind::Outside,
            );
        }
    }

    fn overview(&mut self, ui: &mut Ui) {
        egui::Frame::NONE.inner_margin(14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.heading(RichText::new("Texture downscaling").size(28.0).strong());
            let busy = self.worker.is_some();
            section(ui, "Package or library", |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new("Choose package folder…")).clicked()
                        && let Some(path) = rfd::FileDialog::new().set_title("Choose package folder").pick_folder() {
                        self.source = path;
                        self.collection = false;
                        self.aircraft = None;
                        self.output_parent = None;
                        self.output.clear();
                        self.start(ui.ctx(), Task::Aircraft);
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Choose Community or add-on library…")).clicked()
                        && let Some(path) = rfd::FileDialog::new().set_title("Choose Community or a custom add-on library").pick_folder() {
                        self.source = path;
                        self.collection = true;
                        self.aircraft = None;
                        self.output_parent = None;
                        self.update_destination();
                    }
                });
                if self.source.as_os_str().is_empty() {
                    ui.label("Choose the installed add-on folder containing manifest.json and layout.json, or preview a whole library.");
                }
                if self.collection {
                    ui.label("Preview includes packages in category folders and linked directories.");
                    if self.output.as_os_str().is_empty() { ui.label("Choose a save location outside this collection before previewing."); }
                }
                if let Some(aircraft) = &self.aircraft {
                    ui.heading(&aircraft.selected);
                }
                if !self.source.as_os_str().is_empty() { ui.label(self.source.display().to_string()); }
                if let Some(aircraft) = &self.aircraft {
                    ui.label(format!("Automatically included: {}", aircraft.packages.values().cloned().collect::<Vec<_>>().join(", ")));
                }
            });
            section(ui, "Resolution cap", |ui| {
                ui.add_enabled_ui(!busy, |ui| ui.horizontal_wrapped(|ui| {
                    for cap in CAPS {
                        if ui.radio_value(&mut self.cap, cap, cap_label(cap)).changed() { self.update_destination(); }
                    }
                }));
                ui.label(format!("Limit the longest side to {} pixels. Keep smaller textures unchanged.", self.cap));
                ui.label("Lower settings can make cockpit labels harder to read.");
            });
            section(ui, "Destination and preview", |ui| {
                ui.add_enabled_ui(!busy, |ui| ui.horizontal_wrapped(|ui| {
                    let pack = ui.radio_value(&mut self.replace, false, "Create a separate texture pack");
                    let replace = ui.radio_value(&mut self.replace, true, "Replace installed textures");
                    if pack.changed() || replace.changed() {
                        self.update_destination();
                    }
                }));
                ui.label(if self.replace {
                    "Changes installed files after confirmation and a verified full backup."
                } else {
                    "Creates an inactive pack. The installed files stay unchanged."
                });
                if !self.output.as_os_str().is_empty() {
                    let label = if self.replace {"Full backup location"} else {"Pack location"};
                    ui.label(format!("{label}: {}", self.output.display()));
                }
                if ui.add_enabled(!busy && (self.collection || self.aircraft.is_some()), egui::Button::new("Change save location…")).clicked()
                    && let Some(dir) = rfd::FileDialog::new().set_title("Choose a save location outside MSFS").pick_folder() {
                    self.output_parent = Some(dir);
                    self.update_destination();
                }
                if !busy && !self.status.is_empty() {
                    ui.add_space(4.0);
                    let status = ui.strong(&self.status);
                    ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
                }
                if let Some(review) = &mut self.review {
                    ui.add_space(8.0);
                    ui.separator();
                    ui.heading("Preview results");
                    if let Some(batch) = &mut review.batch {
                        collection_results(ui, batch);
                    } else {
                        ui.label(result_heading(ui, review.blocker.is_none()));
                        ui.add_space(4.0);
                        for line in review.summary.lines() {
                            ui.label(line);
                        }
                    }
                    let names: Vec<_> = review.packages.iter().map(|id| self.aircraft.as_ref()
                        .and_then(|a| a.packages.get(id)).unwrap_or(id).as_str()).collect();
                    if !names.is_empty() { ui.label(format!("Included in this preview: {}", names.join(", "))); }
                    if !review.blockers.is_empty() {
                        ui.add_space(4.0);
                        ui.strong("⚠ Build blockers");
                        file_rows(ui, &review.blockers, &mut self.blockers_page);
                    }
                    if !review.rows.is_empty() {
                        ui.collapsing("Reviewed file operations and exclusions", |ui| file_rows(ui, &review.rows, &mut self.details_page));
                    }
                    ui.add_space(6.0);
                    if ui.button("Browse reviewed textures").clicked() { self.tab = Tab::Textures; }
                }
                if busy { return; }
                if self.verified {
                    ui.strong("Enable this pack");
                    ui.label("Close MSFS. Keep the original add-on enabled and disable competing texture packs. Enable the overlay folder containing manifest.json, then restart MSFS.");
                    ui.strong("Return to original textures");
                    ui.label("Close MSFS, disable this texture pack and restart. Verification checks the files on disk; it does not check what MSFS loaded.");
                    if primary(ui, true, "Verify this pack again") { self.start(ui.ctx(), Task::Verify); }
                } else if let Some(review) = self.review.as_ref().filter(|r| r.blocker.is_none()) {
                    if self.collection {
                        let label = if self.replace {
                            ui.label("Close MSFS and all add-on updaters. Every affected package will be backed up and verified before installed files are modified.");
                            "Confirm backups and replace installed textures in all eligible packages"
                        } else { "Create all reviewed inactive packs" };
                        if primary(ui, true, label) && let Some(batch) = self.review.take().and_then(|r| r.batch) {
                            self.start(ui.ctx(), Task::RunCollection(batch));
                        }
                    } else if self.replace {
                        ui.label("Close MSFS and the add-on updater. This will modify your installed packages after verifying a full backup.");
                        if primary(ui, true, "Confirm backup and replace installed textures") {
                            self.start(ui.ctx(), Task::Replace(review.id.clone()));
                        }
                    } else if primary(ui, true, "Create texture pack") {
                        self.start(ui.ctx(), Task::Build(review.id.clone()));
                    }
                } else if primary(ui, (self.collection || self.aircraft.is_some()) && !self.output.as_os_str().is_empty(), "Preview changes") {
                    self.start(ui.ctx(), if self.collection {Task::PreviewCollection(self.replace)} else if self.replace {Task::PreviewReplacement} else {Task::Preview});
                }
                ui.separator();
                if self.collection {
                    ui.label("To verify an existing pack or restore a replacement, use Choose package folder… and select the original add-on for that group.");
                    return;
                }
                if self.replace {
                    ui.label("To undo a completed or interrupted replacement, close MSFS and select the original add-on folder.");
                    if ui.add_enabled(!busy && !self.source.as_os_str().is_empty(), egui::Button::new("Restore originals")).clicked() {
                        self.start(ui.ctx(), Task::Restore);
                    }
                    if let Some(id) = self.retirement.clone() {
                        if primary(ui, !busy, "Confirm archival of the reviewed records") {
                            self.start(ui.ctx(), Task::Retire(id));
                        }
                    } else if ui.add_enabled(!busy && !self.source.as_os_str().is_empty(), egui::Button::new("Review previous replacement or preparation")).clicked() {
                        self.start(ui.ctx(), Task::ReviewRetirement);
                    }
                    return;
                }
                ui.label("Already have a pack? Choose its original add-on and texture size, then select the pack to check.");
                if ui.add_enabled(!busy && !self.source.as_os_str().is_empty(), egui::Button::new("Verify an existing pack…")).clicked()
                    && let Some(path) = rfd::FileDialog::new().set_title("Choose existing pack to verify").pick_folder() {
                    self.output = path;
                    self.invalidate();
                    self.start(ui.ctx(), Task::Verify);
                }
            });
            ui.collapsing("MSFS Downscale Tool licence", |ui| {
                ui.label(include_str!("../../LICENSE"));
            });
            #[cfg(all(windows, feature = "bundled-texconv"))]
            if ui.link("Third-party notices").clicked() {
                self.notices = Some(super::notices::Notices::new(super::THIRD_PARTY_NOTICES));
            }
        });
    }
}
