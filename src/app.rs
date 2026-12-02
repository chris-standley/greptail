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
const TAIL_RECENT_KEY: &str = "tail_recent";
const TAIL_MERGED_KEY: &str = "tail_merged";
const MODE_KEY: &str = "mode";
const EDITOR_KEY: &str = "editor_command";
const ENCODING_KEY: &str = "encoding";

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum Mode {
    Grep,
    Tail,
}

pub struct GreptailApp {
    mode: Mode,
    /// Command that opens a file at a line, e.g. `code -g {file}:{line}`.
    editor: String,
    /// Encoding label for files without a byte-order mark.
    encoding: String,
    settings_open: bool,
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
        let encoding: String = storage
            .and_then(|s| eframe::get_value(s, ENCODING_KEY))
            .unwrap_or_default();
        let mut tail = TailView::default();
        tail.encoding.clone_from(&encoding);
        tail.recent = storage
            .and_then(|s| eframe::get_value(s, TAIL_RECENT_KEY))
            .unwrap_or_default();
        let tail_files: Vec<PathBuf> = storage
            .and_then(|s| eframe::get_value(s, TAIL_FILES_KEY))
            .unwrap_or_default();
        for path in tail_files {
            tail.open(path, &cc.egui_ctx);
        }
        if storage
            .and_then(|s| eframe::get_value::<bool>(s, TAIL_MERGED_KEY))
            .unwrap_or(false)
        {
            tail.open_merged();
        }
        let editor: String = storage
            .and_then(|s| eframe::get_value(s, EDITOR_KEY))
            .unwrap_or_default();
        Self {
            mode,
            editor,
            settings_open: false,
            grep: {
                let mut grep = GrepView::new(opts, history);
                grep.encoding.clone_from(&encoding);
                grep
            },
            encoding,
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
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Settings…").clicked() {
                        self.settings_open = true;
                    }
                });
            });
        });
        match self.mode {
            Mode::Grep => self.grep.ui(ui, &mut self.highlighting),
            Mode::Tail => self.tail.ui(ui, &mut self.highlighting),
        }
        if self.settings_open {
            self.settings_window(ui.ctx());
        }
        crate::system::set_editor(&self.editor);
        self.grep.encoding.clone_from(&self.encoding);
        self.tail.encoding.clone_from(&self.encoding);
        crate::system::error_window(ui.ctx());
        if self.highlighting.editor_open {
            self.highlighting.editor(ui.ctx());
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, GREP_OPTIONS_KEY, &self.grep.opts);
        eframe::set_value(storage, GREP_HISTORY_KEY, &self.grep.history);
        eframe::set_value(storage, RULES_KEY, &self.highlighting.rules);
        eframe::set_value(storage, TAIL_FILES_KEY, &self.tail.open_paths());
        eframe::set_value(storage, TAIL_RECENT_KEY, &self.tail.recent);
        eframe::set_value(storage, TAIL_MERGED_KEY, &self.tail.has_merged());
        eframe::set_value(storage, MODE_KEY, &self.mode);
        eframe::set_value(storage, EDITOR_KEY, &self.editor);
        eframe::set_value(storage, ENCODING_KEY, &self.encoding);
    }
}

impl GreptailApp {
    fn settings_window(&mut self, ctx: &egui::Context) {
        let mut open = self.settings_open;
        egui::Window::new("Settings")
            .open(&mut open)
            .default_width(560.0)
            .show(ctx, |ui| {
                ui.strong("Editor");
                ui.label(
                    "Command used by \"Open in editor at line\" and by double-clicking a line. \
                     {file} and {line} are filled in; without {file}, the file goes last. \
                     Leave empty to open files with their default app.",
                );
                ui.add(
                    egui::TextEdit::singleline(&mut self.editor)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace)
                        .hint_text("code -g {file}:{line}"),
                );
                ui.add_space(4.0);
                ui.weak("Examples:");
                for example in [
                    "code -g {file}:{line}",
                    r#""C:\Program Files\Notepad++\notepad++.exe" -n{line} "{file}""#,
                    "subl {file}:{line}",
                    "bbedit +{line} {file}",
                    "open -a TextEdit {file}",
                ] {
                    ui.horizontal(|ui| {
                        ui.monospace(example);
                        if ui.small_button("Use").clicked() {
                            self.editor = example.to_owned();
                        }
                    });
                }

                ui.separator();
                ui.strong("Text encoding");
                ui.label(
                    "How to read files that have no byte-order mark. UTF-16 files with a \
                     byte-order mark are always read correctly. Applies to new searches \
                     and to files opened in Tail from now on.",
                );
                egui::ComboBox::from_id_salt("encoding")
                    .width(300.0)
                    .selected_text(crate::encoding::display_name(&self.encoding))
                    .show_ui(ui, |ui| {
                        for (label, name) in crate::encoding::CHOICES {
                            let label = if *label == "utf-8" { "" } else { label };
                            ui.selectable_value(&mut self.encoding, label.to_owned(), *name);
                        }
                    });
            });
        self.settings_open = open;
    }
}
