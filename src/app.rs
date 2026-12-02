use std::path::PathBuf;

use eframe::egui;

use crate::grep_ui::{GrepView, History};
use crate::highlight::Rule;
use crate::rules_ui::Highlighting;
use crate::search::SearchOptions;
use crate::tail_ui::TailView;

const GREP_OPTIONS_KEY: &str = "grep_options";
const GREP_HISTORY_KEY: &str = "grep_history";
const RULES_KEY: &str = "highlight_rules";
const TAIL_FILES_KEY: &str = "tail_files";
const MODE_KEY: &str = "mode";

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Mode {
    Grep,
    Tail,
}

pub struct GreptailApp {
    mode: Mode,
    grep: GrepView,
    tail: TailView,
    highlighting: Highlighting,
}

impl GreptailApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let storage = cc.storage;
        let opts = storage
            .and_then(|s| eframe::get_value::<SearchOptions>(s, GREP_OPTIONS_KEY))
            .unwrap_or_else(|| SearchOptions {
                subfolders: true,
                ..Default::default()
            });
        let rules = storage
            .and_then(|s| eframe::get_value::<Vec<Rule>>(s, RULES_KEY))
            .unwrap_or_else(Rule::defaults);
        let history = storage
            .and_then(|s| eframe::get_value::<History>(s, GREP_HISTORY_KEY))
            .unwrap_or_default();
        let mode = storage
            .and_then(|s| eframe::get_value(s, MODE_KEY))
            .unwrap_or(Mode::Grep);
        let mut tail = TailView::default();
        let tail_files: Vec<PathBuf> = storage
            .and_then(|s| eframe::get_value(s, TAIL_FILES_KEY))
            .unwrap_or_default();
        for path in tail_files {
            tail.open(path, &cc.egui_ctx);
        }
        Self {
            mode,
            grep: GrepView::new(opts, history),
            tail,
            highlighting: Highlighting::new(rules),
        }
    }
}

impl eframe::App for GreptailApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let dropped: Vec<PathBuf> = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        if !dropped.is_empty() {
            self.mode = Mode::Tail;
            for path in dropped {
                self.tail.open(path, ui.ctx());
            }
        }

        self.tail.poll(&self.highlighting, self.mode == Mode::Tail);

        egui::Panel::top("mode_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.mode, Mode::Grep, "Grep")
                    .on_hover_text("Search files");
                ui.selectable_value(&mut self.mode, Mode::Tail, "Tail")
                    .on_hover_text("Follow files as they grow");
            });
        });
        match self.mode {
            Mode::Grep => self.grep.ui(ui, &mut self.highlighting),
            Mode::Tail => self.tail.ui(ui, &mut self.highlighting),
        }
        if self.highlighting.editor_open {
            self.highlighting.editor(ui.ctx());
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, GREP_OPTIONS_KEY, &self.grep.opts);
        eframe::set_value(storage, GREP_HISTORY_KEY, &self.grep.history);
        eframe::set_value(storage, RULES_KEY, &self.highlighting.rules);
        eframe::set_value(storage, TAIL_FILES_KEY, &self.tail.open_paths());
        eframe::set_value(storage, MODE_KEY, &self.mode);
    }
}
