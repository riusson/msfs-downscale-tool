use eframe::egui;

pub(super) struct Notices {
    query: String,
    matches: Vec<&'static str>,
}

impl Notices {
    pub(super) fn new(document: &'static str) -> Self {
        Self {
            query: String::new(),
            matches: document.split('\x1e').collect(),
        }
    }

    fn search(&mut self, document: &'static str) {
        let query = self.query.trim().to_lowercase();
        self.matches = document
            .split('\x1e')
            .filter(|section| query.is_empty() || section.to_lowercase().contains(&query))
            .collect();
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, document: &'static str) -> bool {
        ui.heading("Third-party notices");
        let back = ui.button("Back to aircraft texture pack").clicked();
        let label = ui.label("Search components, credits and licence text");
        let search = ui
            .text_edit_singleline(&mut self.query)
            .labelled_by(label.id);
        if search.changed() {
            self.search(document);
        }
        if self.matches.is_empty() {
            ui.label("No matching notices.");
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for section in &self.matches {
                if let Some((title, body)) = section.split_once('\n') {
                    ui.collapsing(title, |ui| {
                        ui.add(egui::Label::new(body).wrap().selectable(true));
                    });
                }
            }
        });
        back
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_titles_and_credits_and_can_be_cleared() {
        let document = "Hack Regular\nSource Foundry Authors\x1eConverter\nMicrosoft";
        let mut notices = Notices::new(document);
        for (query, count) in [("HACK", 1), ("foundry", 1), ("unknown", 0), (" ", 2)] {
            notices.query = query.to_string();
            notices.search(document);
            assert_eq!(notices.matches.len(), count);
        }
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(!notices.show(ui, document));
            });
        });
    }
}
