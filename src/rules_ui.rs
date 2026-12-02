//! The window for editing highlighting rules.

use eframe::egui::{self, RichText};

use crate::highlight::{Compiled, Rule};

/// Highlighting rules plus their compiled form and editor state.
pub struct Highlighting {
    pub rules: Vec<Rule>,
    pub compiled: Compiled,
    pub editor_open: bool,
}

impl Highlighting {
    pub fn new(rules: Vec<Rule>) -> Self {
        let mut compiled = Compiled::default();
        compiled.update(&rules);
        Self {
            rules,
            compiled,
            editor_open: false,
        }
    }

    pub fn editor(&mut self, ctx: &egui::Context) {
        let mut open = self.editor_open;
        egui::Window::new("Highlighting rules")
            .open(&mut open)
            .default_size([640.0, 300.0])
            .show(ctx, |ui| self.editor_ui(ui));
        self.editor_open = open;
        self.compiled.update(&self.rules);
    }

    fn editor_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(
            "Lines that match a rule are shown in its colours. \
             The first matching rule in the list wins.",
        );
        ui.add_space(4.0);
        let mut action = None;
        let count = self.rules.len();
        egui::Grid::new("rules_grid")
            .num_columns(9)
            .striped(true)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.strong("On");
                ui.strong("Text or pattern");
                ui.strong("Regex");
                ui.strong("Case");
                ui.strong("Colours");
                ui.strong("Alert")
                    .on_hover_text("Beep when a new line in a followed (tailed) file matches");
                ui.strong("Preview");
                ui.label("");
                ui.label("");
                ui.end_row();

                for (i, rule) in self.rules.iter_mut().enumerate() {
                    ui.checkbox(&mut rule.enabled, "");
                    let error = self
                        .compiled
                        .errors
                        .iter()
                        .find(|(idx, _)| *idx == i)
                        .map(|(_, e)| e.clone());
                    let mut edit = egui::TextEdit::singleline(&mut rule.pattern)
                        .desired_width(220.0)
                        .font(egui::TextStyle::Monospace);
                    if error.is_some() {
                        edit = edit.text_color(ui.visuals().error_fg_color);
                    }
                    let r = ui.add(edit);
                    if let Some(e) = error {
                        r.on_hover_text(e);
                    }
                    ui.checkbox(&mut rule.regex, "");
                    ui.checkbox(&mut rule.match_case, "");
                    ui.horizontal(|ui| {
                        ui.color_edit_button_srgba(&mut rule.text)
                            .on_hover_text("Text colour");
                        ui.color_edit_button_srgba(&mut rule.background)
                            .on_hover_text("Background colour");
                    });
                    ui.checkbox(&mut rule.alert, "")
                        .on_hover_text("Beep when a new line in a followed (tailed) file matches");
                    let sample = if rule.pattern.is_empty() {
                        "Sample"
                    } else {
                        rule.pattern.as_str()
                    };
                    ui.label(
                        RichText::new(format!(" {sample} "))
                            .monospace()
                            .color(rule.text)
                            .background_color(rule.background),
                    );
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(i > 0, egui::Button::new("▲").small())
                            .on_hover_text("Move up")
                            .clicked()
                        {
                            action = Some(Action::Swap(i, i - 1));
                        }
                        if ui
                            .add_enabled(i + 1 < count, egui::Button::new("▼").small())
                            .on_hover_text("Move down")
                            .clicked()
                        {
                            action = Some(Action::Swap(i, i + 1));
                        }
                    });
                    if ui.small_button("Delete").clicked() {
                        action = Some(Action::Delete(i));
                    }
                    ui.end_row();
                }
            });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button("Add rule").clicked() {
                self.rules.push(Rule::default());
            }
            if ui.button("Restore defaults").clicked() {
                self.rules = Rule::defaults();
            }
        });
        match action {
            Some(Action::Swap(a, b)) => self.rules.swap(a, b),
            Some(Action::Delete(i)) => {
                self.rules.remove(i);
            }
            None => {}
        }
    }
}

enum Action {
    Swap(usize, usize),
    Delete(usize),
}
