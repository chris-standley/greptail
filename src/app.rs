use eframe::egui;

use crate::grep_ui::GrepView;
use crate::search::SearchOptions;

const GREP_OPTIONS_KEY: &str = "grep_options";

pub struct GreptailApp {
    grep: GrepView,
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
        Self {
            grep: GrepView::new(opts),
        }
    }
}

impl eframe::App for GreptailApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.grep.ui(ui);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, GREP_OPTIONS_KEY, &self.grep.opts);
    }
}
