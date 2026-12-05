use eframe::egui::{self, Ui};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct SessionLog {
    pub lines: VecDeque<String>,
    first_id: u64,
    rendered_first: u64,
    // First visible entry and the distance scrolled into it; None follows the bottom.
    anchor: Option<(u64, f32)>,
}

impl SessionLog {
    pub const LIMIT: usize = 512;

    pub fn append(&mut self, message: &str) {
        for line in message.lines() {
            if self.lines.len() == Self::LIMIT {
                self.lines.pop_front();
                self.first_id += 1;
            }
            let end = line.floor_char_boundary(4096);
            self.lines.push_back(if end < line.len() {
                format!("{}…", &line[..end])
            } else {
                line.to_owned()
            });
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("Session history");
            if ui
                .add_enabled(!self.lines.is_empty(), egui::Button::new("Copy log"))
                .clicked()
            {
                ui.ctx().copy_text(
                    self.lines
                        .iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join("\n"),
                );
            }
        });
        let output = egui::ScrollArea::vertical()
            .id_salt("session-history")
            .stick_to_bottom(true)
            .animated(false)
            .auto_shrink([false; 2])
            .show_viewport(ui, |ui, viewport| {
                if self.lines.is_empty() {
                    ui.label("Job phases and results will appear here.");
                }
                let top = ui.min_rect().top();
                let mut row_tops = Vec::with_capacity(self.lines.len());
                for (i, line) in self.lines.iter().enumerate() {
                    let id = self.first_id + i as u64;
                    let row = ui
                        .push_id(id, |ui| ui.add(egui::Label::new(line).selectable(true)))
                        .inner;
                    row_tops.push(row.rect.top() - top);
                    if row.gained_focus() {
                        row.scroll_to_me(None);
                    }
                }
                if self.first_id != self.rendered_first
                    && let Some((id, within)) = self.anchor
                {
                    let offset = id
                        .checked_sub(self.first_id)
                        .and_then(|i| row_tops.get(i as usize))
                        .map_or(0.0, |top| top + within);
                    if viewport.top() != offset {
                        ui.scroll_with_delta(egui::vec2(0.0, viewport.top() - offset));
                        ui.ctx()
                            .request_discard("Keep the visible log entry in place");
                    }
                }
                row_tops
            });
        self.rendered_first = self.first_id;
        let offset = output.state.offset.y;
        self.anchor = if offset < output.content_size.y - output.inner_rect.height() {
            let index = output
                .inner
                .partition_point(|top| *top <= offset)
                .saturating_sub(1);
            output
                .inner
                .get(index)
                .map(|top| (self.first_id + index as u64, offset - top))
        } else {
            None
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapped_history_keeps_the_reader_or_follows_the_bottom() {
        let ctx = egui::Context::default();
        let mut log = SessionLog::default();
        let long = "A long message that wraps onto several lines in this narrow window. ".repeat(3);
        for id in 0..SessionLog::LIMIT {
            log.append(if id % 2 == 0 { &long } else { "Short phase" });
        }
        let frame = |log: &mut SessionLog, scroll: f32| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320.0, 240.0),
                )),
                events: vec![egui::Event::PointerMoved(egui::pos2(100.0, 150.0))],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if scroll != 0.0 {
                        ctx.input_mut(|input| input.smooth_scroll_delta.y = scroll);
                    }
                    log.show(ui);
                });
            });
        };
        frame(&mut log, 0.0);
        log.append(&long);
        frame(&mut log, 0.0);
        assert!(log.anchor.is_none(), "new lines must follow the bottom");
        frame(&mut log, 4000.5);
        let anchor = log.anchor.unwrap();
        assert!(anchor.0 > 5 && anchor.1 > 0.0);
        log.append("one\ntwo\nthree");
        frame(&mut log, 0.0);
        assert_eq!(log.anchor, Some(anchor));
        for _ in 0..SessionLog::LIMIT {
            log.append("new entry");
        }
        frame(&mut log, 0.0);
        assert_eq!(log.anchor, Some((log.first_id, 0.0)));
        frame(&mut log, -100_000.0);
        log.append(&long);
        frame(&mut log, 0.0);
        assert!(
            log.anchor.is_none(),
            "returning to the bottom resumes following"
        );
    }
}
