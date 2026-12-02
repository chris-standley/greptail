use std::path::PathBuf;

use eframe::egui;

use crate::grep_ui::{GrepView, History};
use crate::highlight::Rule;
use crate::rules_ui::Highlighting;
use crate::search::SearchOptions;
use crate::tail_ui::TailView;

const GREP_OPTIONS_KEY: &str = "grep_options";
const GREP_HISTORY_KEY: &str = "grep_history";
const GREP_SAVED_KEY: &str = "grep_saved";
const GREP_FILE_SORT_KEY: &str = "grep_file_sort";
const RULES_KEY: &str = "highlight_rules";
const TAIL_FILES_KEY: &str = "tail_files";
const TAIL_RECENT_KEY: &str = "tail_recent";
const TAIL_MERGED_KEY: &str = "tail_merged";
const TAIL_NEWEST_KEY: &str = "tail_newest";
const MODE_KEY: &str = "mode";
const EDITOR_KEY: &str = "editor_command";
const ENCODING_KEY: &str = "encoding";
const ZOOM_KEY: &str = "zoom";
const SOUND_KEY: &str = "alert_sound";
const GREP_WRAP_KEY: &str = "grep_wrap";
const TAIL_WRAP_KEY: &str = "tail_wrap";

/// Text size steps offered in Settings, as zoom factors.
const ZOOM_STEPS: [f32; 9] = [0.75, 0.85, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5];

#[cfg(target_os = "macos")]
const MOD: &str = "Cmd";
#[cfg(not(target_os = "macos"))]
const MOD: &str = "Ctrl";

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
    /// Zoom factor (text and controls), changed in Settings or with Ctrl/Cmd +/-.
    zoom: f32,
    /// Alert sound id from `sound::CHOICES`; empty means the default.
    sound: String,
    settings_open: bool,
    grep: GrepView,
    tail: TailView,
    highlighting: Highlighting,
}

impl GreptailApp {
    /// `paths` come from the command line: files open in Tail, a folder
    /// becomes the Grep folder.
    pub fn new(cc: &eframe::CreationContext<'_>, paths: Vec<PathBuf>) -> Self {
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
        tail.wrap = storage
            .and_then(|s| eframe::get_value(s, TAIL_WRAP_KEY))
            .unwrap_or(false);
        tail.recent = storage
            .and_then(|s| eframe::get_value(s, TAIL_RECENT_KEY))
            .unwrap_or_default();
        let tail_files: Vec<PathBuf> = storage
            .and_then(|s| eframe::get_value(s, TAIL_FILES_KEY))
            .unwrap_or_default();
        for path in tail_files {
            tail.open(path, &cc.egui_ctx);
        }
        let newest: Vec<(PathBuf, String)> = storage
            .and_then(|s| eframe::get_value(s, TAIL_NEWEST_KEY))
            .unwrap_or_default();
        for (dir, pattern) in newest {
            // A folder that has gone away is dropped quietly.
            let _ = tail.open_newest(dir, pattern, &cc.egui_ctx);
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
        let zoom: f32 = storage
            .and_then(|s| eframe::get_value(s, ZOOM_KEY))
            .filter(|z: &f32| (0.5..=4.0).contains(z))
            .unwrap_or(1.0);
        cc.egui_ctx.set_zoom_factor(zoom);
        let sound: String = storage
            .and_then(|s| eframe::get_value(s, SOUND_KEY))
            .unwrap_or_default();
        let mut app = Self {
            mode,
            editor,
            zoom,
            sound,
            settings_open: false,
            grep: {
                let mut grep = GrepView::new(opts, history);
                grep.encoding.clone_from(&encoding);
                grep.file_sort = storage
                    .and_then(|s| eframe::get_value(s, GREP_FILE_SORT_KEY))
                    .unwrap_or_default();
                grep.wrap = storage
                    .and_then(|s| eframe::get_value(s, GREP_WRAP_KEY))
                    .unwrap_or(false);
                grep.saved = storage
                    .and_then(|s| eframe::get_value(s, GREP_SAVED_KEY))
                    .unwrap_or_default();
                grep
            },
            encoding,
            tail,
            highlighting: Highlighting::new(rules),
        };
        app.open_paths(paths, &cc.egui_ctx);
        app
    }

    /// Opens files in Tail; a folder (the last one given) becomes the Grep
    /// folder and shows Grep.
    fn open_paths(&mut self, paths: Vec<PathBuf>, ctx: &egui::Context) {
        let mut folder = None;
        for path in paths {
            if path.is_dir() {
                folder = Some(path);
            } else {
                self.tail.open(path, ctx);
                self.mode = Mode::Tail;
            }
        }
        if let Some(dir) = folder {
            self.grep.opts.folders = dir.display().to_string();
            self.mode = Mode::Grep;
        }
    }
}

/// File and folder paths given on the command line, made absolute. Options
/// (anything starting with `-`, such as macOS's `-psn_...`) are skipped.
pub fn paths_from_args(args: impl Iterator<Item = std::ffi::OsString>) -> Vec<PathBuf> {
    args.filter(|a| !a.to_string_lossy().starts_with('-'))
        .map(PathBuf::from)
        .map(|p| std::path::absolute(&p).unwrap_or(p))
        .collect()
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
            self.open_paths(dropped, ui.ctx());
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
        if let Some(path) = self.grep.follow_request.take() {
            self.tail.open(path, ui.ctx());
            self.mode = Mode::Tail;
        }
        if self.settings_open {
            self.settings_window(ui.ctx());
        }
        crate::system::set_editor(&self.editor);
        crate::sound::set_sound(&self.sound);
        self.zoom = ui.ctx().zoom_factor();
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
        eframe::set_value(storage, GREP_SAVED_KEY, &self.grep.saved);
        eframe::set_value(storage, GREP_FILE_SORT_KEY, &self.grep.file_sort);
        eframe::set_value(storage, RULES_KEY, &self.highlighting.rules);
        eframe::set_value(storage, TAIL_FILES_KEY, &self.tail.open_paths());
        eframe::set_value(storage, TAIL_RECENT_KEY, &self.tail.recent);
        eframe::set_value(storage, TAIL_MERGED_KEY, &self.tail.has_merged());
        eframe::set_value(storage, TAIL_NEWEST_KEY, &self.tail.newest_watches());
        eframe::set_value(storage, MODE_KEY, &self.mode);
        eframe::set_value(storage, EDITOR_KEY, &self.editor);
        eframe::set_value(storage, ENCODING_KEY, &self.encoding);
        eframe::set_value(storage, ZOOM_KEY, &self.zoom);
        eframe::set_value(storage, SOUND_KEY, &self.sound);
        eframe::set_value(storage, GREP_WRAP_KEY, &self.grep.wrap);
        eframe::set_value(storage, TAIL_WRAP_KEY, &self.tail.wrap);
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
                ui.strong("Text size");
                ui.horizontal(|ui| {
                    let zoom = ctx.zoom_factor();
                    let smaller = ZOOM_STEPS.iter().rev().find(|&&z| z < zoom - 0.01);
                    let larger = ZOOM_STEPS.iter().find(|&&z| z > zoom + 0.01);
                    if ui
                        .add_enabled(smaller.is_some(), egui::Button::new("Smaller"))
                        .clicked()
                        && let Some(&z) = smaller
                    {
                        ctx.set_zoom_factor(z);
                    }
                    ui.label(format!("{:.0}%", zoom * 100.0));
                    if ui
                        .add_enabled(larger.is_some(), egui::Button::new("Larger"))
                        .clicked()
                        && let Some(&z) = larger
                    {
                        ctx.set_zoom_factor(z);
                    }
                    if ui
                        .add_enabled((zoom - 1.0).abs() > 0.01, egui::Button::new("Reset"))
                        .clicked()
                    {
                        ctx.set_zoom_factor(1.0);
                    }
                });
                ui.weak(format!(
                    "{} + and {} − also change it; {} 0 resets.",
                    MOD, MOD, MOD
                ));

                ui.separator();
                ui.strong("Alert sound");
                ui.label(
                    "Played when a new line in Tail matches a highlighting rule marked \
                     Alert, at most once a second.",
                );
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("alert_sound")
                        .width(260.0)
                        .selected_text(crate::sound::label(&self.sound))
                        .show_ui(ui, |ui| {
                            for (id, label) in crate::sound::CHOICES {
                                if ui
                                    .selectable_value(&mut self.sound, (*id).to_owned(), *label)
                                    .clicked()
                                {
                                    crate::sound::set_sound(id);
                                    crate::sound::test();
                                }
                            }
                        });
                    if ui.button("Test").clicked() {
                        crate::sound::set_sound(&self.sound);
                        crate::sound::test();
                    }
                });
                if cfg!(target_os = "windows") {
                    ui.weak(
                        "Uses the sounds set in Windows Sound settings; if a sound is set \
                         to (None) there, nothing plays.",
                    );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn args_become_absolute_paths_without_options() {
        let args = ["-psn_0_123", "app.log", "/var/log"].map(std::ffi::OsString::from);
        let paths = paths_from_args(args.into_iter());
        assert_eq!(paths.len(), 2);
        assert!(paths[0].is_absolute());
        assert!(paths[0].ends_with("app.log"));
        assert!(paths[1].is_absolute() && paths[1].ends_with("var/log"));
    }
}
