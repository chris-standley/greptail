use eframe::egui;

use crate::grep_ui::GrepView;
use crate::highlight::Rule;
use crate::rules_ui::Highlighting;
use crate::search::SearchOptions;

const GREP_OPTIONS_KEY: &str = "grep_options";
const RULES_KEY: &str = "highlight_rules";

pub struct GreptailApp {
    grep: GrepView,
    highlighting: Highlighting,
}

impl GreptailApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let opts = cc
            .storage
            .and_then(|s| eframe::get_value::<SearchOptions>(s, GREP_OPTIONS_KEY))
            .unwrap_or_else(|| SearchOptions {
                subfolders: true,
                ..Default::default()
            });
        let rules = cc
            .storage
            .and_then(|s| eframe::get_value::<Vec<Rule>>(s, RULES_KEY))
            .unwrap_or_else(Rule::defaults);
        Self {
            grep: GrepView::new(opts),
            highlighting: Highlighting::new(rules),
        }
    }
}

impl eframe::App for GreptailApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.grep.ui(ui, &mut self.highlighting);
        if self.highlighting.editor_open {
            self.highlighting.editor(ui.ctx());
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, GREP_OPTIONS_KEY, &self.grep.opts);
        eframe::set_value(storage, RULES_KEY, &self.highlighting.rules);
    }
}
