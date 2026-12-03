use std::path::PathBuf;

use eframe::egui;

use crate::grep_ui::{FileSort, GrepView, History, SavedSearch};
use crate::highlight::Rule;
use crate::rules_ui::Highlighting;
use crate::search::SearchOptions;

const GREP_OPTIONS_KEY: &str = "grep_options";
const GREP_HISTORY_KEY: &str = "grep_history";
const GREP_SAVED_KEY: &str = "grep_saved";
const GREP_FILE_SORT_KEY: &str = "grep_file_sort";
const RULES_KEY: &str = "highlight_rules";
/// Files followed in older versions, which had separate file tabs.
const TAIL_FILES_KEY: &str = "tail_files";
const TABS_KEY: &str = "tabs";
const TAB_KEY: &str = "tab";
const EDITOR_KEY: &str = "editor_command";
const ENCODING_KEY: &str = "encoding";
const ZOOM_KEY: &str = "zoom";
const SOUND_KEY: &str = "alert_sound";
const WRAP_KEY: &str = "wrap";
const SHOW_FILE_KEY: &str = "show_file";

/// Text size steps offered in Settings, as zoom factors.
const ZOOM_STEPS: [f32; 9] = [0.75, 0.85, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5];

#[cfg(target_os = "macos")]
const MOD: &str = "Cmd";
#[cfg(not(target_os = "macos"))]
const MOD: &str = "Ctrl";

pub struct GreptailApp {
    /// The tabs, and the index of the one shown. Each searches its files,
    /// or follows them when it has no search text.
    searches: Vec<GrepView>,
    search: usize,
    /// Shared by all tabs; lent to the one showing while it draws.
    history: History,
    saved: Vec<SavedSearch>,
    /// Settings for new tabs.
    file_sort: FileSort,
    wrap: bool,
    show_viewer: bool,
    /// Command that opens a file at a line, e.g. `code -g {file}:{line}`.
    editor: String,
    /// Encoding label for files without a byte-order mark.
    encoding: String,
    /// Zoom factor (text and controls), changed in Settings or with Ctrl/Cmd +/-.
    zoom: f32,
    /// Alert sound id from `sound::CHOICES`; empty means the default.
    sound: String,
    settings_open: bool,
    highlighting: Highlighting,
    /// Where the shown tab meets the page under it, and its colour.
    tab_join: Option<(egui::Rect, egui::Color32)>,
}

impl GreptailApp {
    /// `paths` come from the command line: files are followed in a new tab,
    /// a folder becomes the folder to search.
    pub fn new(cc: &eframe::CreationContext<'_>, paths: Vec<PathBuf>) -> Self {
        crate::look::apply(&cc.egui_ctx);
        let storage = cc.storage;
        let get = |key| storage.and_then(|s| eframe::get_value::<SearchOptions>(s, key));
        let mut tabs: Vec<SearchOptions> = storage
            .and_then(|s| eframe::get_value(s, TABS_KEY))
            .unwrap_or_default();
        if tabs.is_empty() {
            // Settings from before tabs were kept: the last search, and the
            // files that were followed.
            tabs.push(get(GREP_OPTIONS_KEY).unwrap_or_else(|| SearchOptions {
                subfolders: true,
                ..Default::default()
            }));
            let followed: Vec<PathBuf> = storage
                .and_then(|s| eframe::get_value(s, TAIL_FILES_KEY))
                .unwrap_or_default();
            if !followed.is_empty() {
                tabs.push(crate::follow::options_for(&followed, &tabs[0]));
            }
        }
        let rules = storage
            .and_then(|s| eframe::get_value::<Vec<Rule>>(s, RULES_KEY))
            .unwrap_or_else(Rule::defaults);
        let history = storage
            .and_then(|s| eframe::get_value::<History>(s, GREP_HISTORY_KEY))
            .unwrap_or_default();
        let encoding: String = storage
            .and_then(|s| eframe::get_value(s, ENCODING_KEY))
            .unwrap_or_default();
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
        let wrap = storage
            .and_then(|s| eframe::get_value(s, WRAP_KEY))
            .unwrap_or(false);
        let tab: usize = storage
            .and_then(|s| eframe::get_value(s, TAB_KEY))
            .unwrap_or(0);
        let mut app = Self {
            searches: Vec::new(),
            search: 0,
            history,
            saved: storage
                .and_then(|s| eframe::get_value(s, GREP_SAVED_KEY))
                .unwrap_or_default(),
            file_sort: storage
                .and_then(|s| eframe::get_value(s, GREP_FILE_SORT_KEY))
                .unwrap_or_default(),
            wrap,
            show_viewer: storage
                .and_then(|s| eframe::get_value(s, SHOW_FILE_KEY))
                .unwrap_or(true),
            editor,
            zoom,
            sound,
            settings_open: false,
            encoding,
            highlighting: Highlighting::new(rules),
            tab_join: None,
        };
        for opts in tabs {
            app.add_tab(opts);
        }
        app.search = tab.min(app.searches.len() - 1);
        app.open_paths(paths);
        app
    }

    fn add_tab(&mut self, opts: SearchOptions) {
        let mut grep = GrepView::new(opts, History::default());
        grep.encoding.clone_from(&self.encoding);
        grep.file_sort = self.file_sort;
        grep.wrap = self.wrap;
        self.searches.push(grep);
        self.search = self.searches.len() - 1;
    }

    /// Opens a new tab in the folder of the one shown, or shows the one
    /// shown if it is still unused.
    fn new_tab(&mut self) {
        if self
            .searches
            .get(self.search)
            .is_some_and(|g| !g.has_results() && g.opts.pattern.is_empty())
        {
            return;
        }
        let base = self.searches.get(self.search).map(|g| &g.opts);
        let opts = SearchOptions {
            folders: base.map(|o| o.folders.clone()).unwrap_or_default(),
            exclude: base.map(|o| o.exclude.clone()).unwrap_or_default(),
            subfolders: true,
            ..Default::default()
        };
        self.add_tab(opts);
    }

    /// Follows `paths` in a new tab.
    fn follow_tab(&mut self, paths: &[PathBuf]) {
        let base = self
            .searches
            .get(self.search)
            .map(|g| g.opts.clone())
            .unwrap_or_default();
        self.add_tab(crate::follow::options_for(paths, &base));
    }

    /// One row: the tabs, + for a new one, and Settings.
    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        let mut close = None;
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Settings…").clicked() {
                    self.settings_open = true;
                }
                ui.add_space(8.0);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    egui::ScrollArea::horizontal()
                        .id_salt("tabs")
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                close = self.tabs_ui(ui);
                            });
                        });
                });
            });
        });
        if let Some(i) = close {
            self.searches[i].close();
            self.searches.remove(i);
            if self.search >= i && self.search > 0 {
                self.search -= 1;
            }
        }
        self.search = self.search.min(self.searches.len().saturating_sub(1));
    }

    /// The tab buttons and +. Returns a tab to close.
    fn tabs_ui(&mut self, ui: &mut egui::Ui) -> Option<usize> {
        let mut close = None;
        for (i, g) in self.searches.iter().enumerate() {
            let shown = self.search == i;
            let alert = g.has_alert() && !shown;
            let mut text = egui::RichText::new(g.tab_name());
            if alert {
                text = text.color(egui::Color32::WHITE);
            } else if shown {
                text = text.color(ui.visuals().strong_text_color());
            } else if g.has_new_lines() {
                text = text.strong();
            }
            match tab(ui, text, shown, alert, &g.tab_hover(), &mut self.tab_join) {
                TabClick::Select => self.search = i,
                TabClick::Close => close = Some(i),
                TabClick::None => {}
            }
            ui.add_space(2.0);
        }
        if ui
            .add(egui::Button::new(egui::RichText::new("+").size(16.0)).frame(false))
            .on_hover_text(format!(
                "New tab ({MOD}+T): search files, or pick a file to follow"
            ))
            .clicked()
        {
            self.new_tab();
        }
        let (new, close_key) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::T),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::W),
            )
        });
        if new {
            self.new_tab();
        }
        if close_key && !self.searches.is_empty() {
            close = Some(self.search);
        }
        close
    }

    /// Follows files in a new tab; a folder (the last one given) becomes
    /// the folder to search.
    fn open_paths(&mut self, paths: Vec<PathBuf>) {
        let (dirs, files): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.into_iter().partition(|p| p.is_dir());
        if let Some(dir) = dirs.last() {
            self.new_tab();
            if self.searches.is_empty() {
                self.add_tab(SearchOptions::default());
            }
            let g = &mut self.searches[self.search];
            g.opts.folders = dir.display().to_string();
            g.opts.subfolders = true;
        }
        if !files.is_empty() {
            self.follow_tab(&files);
        }
    }
}

enum TabClick {
    None,
    Select,
    Close,
}

/// A tab: a box with rounded top corners, joined to the page below when
/// it is the one shown, with its own close button.
fn tab(
    ui: &mut egui::Ui,
    text: egui::RichText,
    shown: bool,
    alert: bool,
    hover: &str,
    join: &mut Option<(egui::Rect, egui::Color32)>,
) -> TabClick {
    let v = ui.visuals().clone();
    let fill = if alert {
        egui::Color32::from_rgb(170, 30, 30)
    } else if shown {
        v.panel_fill
    } else if v.dark_mode {
        v.faint_bg_color
    } else {
        v.widgets.inactive.bg_fill
    };
    let stroke = if shown {
        v.widgets.noninteractive.bg_stroke
    } else {
        egui::Stroke::NONE
    };
    let mut click = TabClick::None;
    let frame = egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(egui::CornerRadius {
            nw: 6,
            ne: 6,
            sw: 0,
            se: 0,
        })
        .inner_margin(egui::Margin {
            left: 10,
            right: 4,
            top: 5,
            bottom: 5,
        });
    let r = ui.scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
        frame.show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(
                    egui::Label::new(text)
                        .selectable(false)
                        .sense(egui::Sense::empty()),
                );
                if ui
                    .add(egui::Button::new("×").small().frame(false))
                    .on_hover_text(format!("Close ({MOD}+W)"))
                    .clicked()
                {
                    click = TabClick::Close;
                }
            });
        });
    });
    let rect = r.response.rect;
    let resp = r.response.on_hover_text(hover);
    if !shown && resp.hovered() && !alert {
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius {
                nw: 6,
                ne: 6,
                sw: 0,
                se: 0,
            },
            v.widgets.hovered.bg_stroke,
            egui::StrokeKind::Inside,
        );
    }
    if shown {
        // Join the tab to the page: cover the line under it.
        let bottom = egui::Rect::from_min_max(
            egui::pos2(rect.left() + 1.0, rect.bottom() - 1.0),
            egui::pos2(rect.right() - 1.0, rect.bottom() + 2.0),
        );
        // Painted after the top panel, over its border line but on the
        // same layer, so windows such as Settings stay on top. Only the
        // part of the tab that is scrolled into view.
        let clip = ui.clip_rect();
        let bottom = egui::Rect::from_x_y_ranges(
            bottom.left().max(clip.left())..=bottom.right().min(clip.right()),
            bottom.y_range(),
        );
        if bottom.width() > 0.0 {
            *join = Some((bottom, fill));
        }
    }
    if matches!(click, TabClick::None) {
        if resp.clicked() {
            click = TabClick::Select;
        } else if resp.middle_clicked() {
            click = TabClick::Close;
        }
    }
    resp.context_menu(|ui| {
        if ui.button("Close").clicked() {
            click = TabClick::Close;
        }
    });
    click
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
            self.open_paths(dropped);
        }

        for (i, g) in self.searches.iter_mut().enumerate() {
            g.tick(ui.ctx(), &self.highlighting, self.search == i);
        }

        let frame = egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin {
            left: 8,
            right: 8,
            top: 4,
            bottom: 0,
        });
        self.tab_join = None;
        egui::Panel::top("top_bar")
            .frame(frame)
            .show(ui, |ui| self.top_bar(ui));
        if let Some((rect, fill)) = self.tab_join {
            ui.painter().rect_filled(rect, 0.0, fill);
        }
        if let Some(g) = self.searches.get_mut(self.search) {
            g.wrap = self.wrap;
            g.show_viewer = self.show_viewer;
            g.history = std::mem::take(&mut self.history);
            g.saved = std::mem::take(&mut self.saved);
            g.ui(ui, &self.highlighting);
            self.history = std::mem::take(&mut g.history);
            self.saved = std::mem::take(&mut g.saved);
            self.file_sort = g.file_sort;
            self.wrap = g.wrap;
            self.show_viewer = g.show_viewer;
            if std::mem::take(&mut g.open_highlighting) {
                self.highlighting.editor_open = true;
            }
        } else {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.weak(format!(
                        "+ (or {MOD}+T) opens a tab to search files or follow one. \
                         You can also drop files onto this window."
                    ));
                });
            });
        }
        let follow: Vec<PathBuf> = self
            .searches
            .iter_mut()
            .filter_map(|g| g.follow_request.take())
            .collect();
        for path in follow {
            self.follow_tab(&[path]);
        }
        if self.settings_open {
            self.settings_window(ui.ctx());
        }
        crate::system::set_editor(&self.editor);
        crate::sound::set_sound(&self.sound);
        self.zoom = ui.ctx().zoom_factor();
        for g in &mut self.searches {
            g.encoding.clone_from(&self.encoding);
        }
        crate::system::error_window(ui.ctx());
        if self.highlighting.editor_open {
            self.highlighting.editor(ui.ctx());
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        let tabs: Vec<&SearchOptions> = self.searches.iter().map(|g| &g.opts).collect();
        eframe::set_value(storage, TABS_KEY, &tabs);
        eframe::set_value(storage, TAB_KEY, &self.search);
        eframe::set_value(storage, GREP_HISTORY_KEY, &self.history);
        eframe::set_value(storage, GREP_SAVED_KEY, &self.saved);
        eframe::set_value(storage, GREP_FILE_SORT_KEY, &self.file_sort);
        eframe::set_value(storage, RULES_KEY, &self.highlighting.rules);
        // Followed files are tabs now.
        eframe::set_value(storage, TAIL_FILES_KEY, &Vec::<PathBuf>::new());
        eframe::set_value(storage, EDITOR_KEY, &self.editor);
        eframe::set_value(storage, ENCODING_KEY, &self.encoding);
        eframe::set_value(storage, ZOOM_KEY, &self.zoom);
        eframe::set_value(storage, SOUND_KEY, &self.sound);
        eframe::set_value(storage, WRAP_KEY, &self.wrap);
        eframe::set_value(storage, SHOW_FILE_KEY, &self.show_viewer);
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
                    "Played when a new line in a file tab or live search matches a highlighting rule marked \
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
                     and to files opened from now on.",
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
