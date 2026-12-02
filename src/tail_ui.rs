//! The Tail view: follow several files at once, one tab each.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};

use grep_regex::RegexMatcher;

use crate::grep_ui::{MATCH_BG, file_menu, fmt_count, highlight_job, line_detail};
use crate::rules_ui::Highlighting;
use crate::search::{self, SearchOptions};
use crate::tail::{self, Update};
use crate::tail_buffer::{Filter, LineBuffer};
use crate::{sound, system};

const RECENT_LEN: usize = 20;

/// Lines kept per file; older ones are dropped as new ones arrive.
pub const MAX_LINES: usize = 1_000_000;

struct Tab {
    path: PathBuf,
    lines: LineBuffer,
    /// The filter as typed; `applied_filter` is what `lines` uses now.
    filter: SearchOptions,
    applied_filter: SearchOptions,
    filter_error: Option<String>,
    rx: Receiver<Update>,
    stop: Arc<AtomicBool>,
    follow: bool,
    muted: bool,
    /// New lines arrived while another tab was shown.
    unseen: bool,
    /// An alert rule matched while another tab was shown.
    alerted: bool,
    error: Option<String>,
    resets: u32,
    selected: Option<u64>,
    /// Scroll to this line on the next frame.
    scroll_to: Option<u64>,
}

impl Tab {
    fn open(path: PathBuf, encoding: &str, ctx: &egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let ctx = ctx.clone();
        tail::spawn(
            &path,
            crate::encoding::for_label(encoding),
            stop.clone(),
            tx,
            move || ctx.request_repaint(),
        );
        Self {
            path,
            lines: LineBuffer::default(),
            filter: SearchOptions::default(),
            applied_filter: SearchOptions::default(),
            filter_error: None,
            rx,
            stop,
            follow: true,
            muted: false,
            unseen: false,
            alerted: false,
            error: None,
            resets: 0,
            selected: None,
            scroll_to: None,
        }
    }

    fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }

    /// Rebuilds the filtered view if the filter was edited.
    fn apply_filter(&mut self) {
        if self.filter == self.applied_filter {
            return;
        }
        self.applied_filter = self.filter.clone();
        self.filter_error = None;
        if self.filter.pattern.is_empty() {
            self.lines.set_filter(None);
            return;
        }
        match search::build_matcher(&self.filter) {
            Ok(matcher) => self.lines.set_filter(Some(Filter {
                matcher,
                invert: self.filter.invert,
            })),
            Err(e) => {
                self.filter_error = Some(e);
                self.lines.set_filter(None);
            }
        }
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct TailView {
    tabs: Vec<Tab>,
    active: usize,
    /// Encoding label for files without a byte-order mark, from Settings.
    pub encoding: String,
    /// Recently opened files, newest first.
    pub recent: Vec<PathBuf>,
    goto: String,
    find: SearchOptions,
    /// `find` compiled, and the options it was compiled from.
    find_matcher: Option<(SearchOptions, Result<RegexMatcher, String>)>,
    find_status: Option<String>,
}

impl TailView {
    pub fn open_paths(&self) -> Vec<PathBuf> {
        self.tabs.iter().map(|t| t.path.clone()).collect()
    }

    /// Opens `path` in a new tab, or switches to it if it is already open.
    pub fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            self.active = i;
            return;
        }
        self.recent.retain(|p| *p != path);
        self.recent.insert(0, path.clone());
        self.recent.truncate(RECENT_LEN);
        self.tabs.push(Tab::open(path, &self.encoding, ctx));
        self.active = self.tabs.len() - 1;
    }

    /// Reads new lines for every tab. Call every frame, even when the Tail
    /// view is hidden, so alerts still sound.
    pub fn poll(&mut self, highlighting: &Highlighting, visible: bool) {
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let shown = visible && i == self.active;
            while let Ok(update) = tab.rx.try_recv() {
                match update {
                    Update::Reset => {
                        tab.lines.clear();
                        tab.resets += 1;
                        tab.selected = None;
                    }
                    Update::Error(e) => tab.error = Some(e),
                    Update::Lines {
                        first_line,
                        lines,
                        initial,
                    } => {
                        tab.error = None;
                        let mut alert = false;
                        for (n, text) in lines.into_iter().enumerate() {
                            if !initial && highlighting.compiled.alerts_on(&text) {
                                alert = true;
                            }
                            tab.lines.push(first_line + n as u64, text);
                        }
                        tab.lines.trim(MAX_LINES);
                        if !initial && !shown {
                            tab.unseen = true;
                        }
                        if alert {
                            if !tab.muted {
                                sound::alert();
                            }
                            if !shown {
                                tab.alerted = true;
                            }
                        }
                    }
                }
            }
            if shown {
                tab.unseen = false;
                tab.alerted = false;
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, highlighting: &mut Highlighting) {
        egui::Panel::top("tail_toolbar").show(ui, |ui| self.toolbar_ui(ui, highlighting));
        egui::Panel::bottom("tail_status").show(ui, |ui| self.status_ui(ui));
        let find = self.find_matcher().cloned();
        if let Some(tab) = self.tabs.get(self.active)
            && let Some((n, text)) = tab
                .selected
                .and_then(|n| tab.lines.position(n))
                .and_then(|p| tab.lines.get(p))
        {
            let ranges = find
                .as_ref()
                .map(|m| search::match_ranges(m, text))
                .unwrap_or_default();
            line_detail(
                ui,
                "tail_detail",
                &format!("{} : line {n}", tab.name()),
                text,
                &ranges,
            );
        }
        egui::CentralPanel::default().show(ui, |ui| {
            if self.tabs.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.weak("Open a file to follow it, or drop files onto this window.");
                });
                return;
            }
            self.table_ui(ui, highlighting);
        });
    }

    /// The compiled find pattern, if there is a valid one.
    fn find_matcher(&mut self) -> Option<&RegexMatcher> {
        if self.find.pattern.is_empty() {
            return None;
        }
        if self
            .find_matcher
            .as_ref()
            .is_none_or(|(o, _)| *o != self.find)
        {
            self.find_matcher = Some((self.find.clone(), search::build_matcher(&self.find)));
        }
        self.find_matcher
            .as_ref()
            .and_then(|(_, m)| m.as_ref().ok())
    }

    fn find_next(&mut self, forward: bool) {
        let Some(matcher) = self.find_matcher().cloned() else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        match tab.lines.find(&matcher, tab.selected, forward) {
            Some(n) => {
                tab.selected = Some(n);
                tab.scroll_to = Some(n);
                tab.follow = false;
                let count = tab.lines.count(&matcher);
                self.find_status = Some(format!("{} matching lines", fmt_count(count as u64)));
            }
            None => self.find_status = Some("Not found".into()),
        }
    }

    fn filter_find_ui(&mut self, ui: &mut egui::Ui) {
        let mut find = None;
        ui.horizontal(|ui| {
            if let Some(tab) = self.tabs.get_mut(self.active) {
                ui.label("Filter:");
                let mut edit = egui::TextEdit::singleline(&mut tab.filter.pattern)
                    .desired_width(200.0)
                    .font(egui::TextStyle::Monospace)
                    .hint_text("Show only lines containing…");
                if tab.filter_error.is_some() {
                    edit = edit.text_color(ui.visuals().error_fg_color);
                }
                let r = ui.add(edit);
                if let Some(e) = &tab.filter_error {
                    r.on_hover_text(e);
                }
                ui.checkbox(&mut tab.filter.regex, "Regex");
                ui.checkbox(&mut tab.filter.match_case, "Case");
                ui.checkbox(&mut tab.filter.invert, "Not matching")
                    .on_hover_text("Show the lines that do not match instead");
                tab.apply_filter();
            }
            ui.separator();
            ui.label("Line:");
            let r = ui
                .add(
                    egui::TextEdit::singleline(&mut self.goto)
                        .desired_width(70.0)
                        .hint_text("Go to"),
                )
                .on_hover_text("Type a line number and press Enter (Ctrl+G)");
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::G)) {
                r.request_focus();
            }
            if r.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                && let Ok(n) = self.goto.trim().parse::<u64>()
                && let Some(tab) = self.tabs.get_mut(self.active)
                && let Some(n) = tab.lines.nearest_shown(n)
            {
                tab.selected = Some(n);
                tab.scroll_to = Some(n);
                tab.follow = false;
            }
            ui.separator();
            ui.label("Find:");
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.find.pattern)
                    .desired_width(200.0)
                    .font(egui::TextStyle::Monospace),
            );
            if r.changed() {
                self.find_status = None;
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                find = Some(!ui.input(|i| i.modifiers.shift));
                r.request_focus();
            }
            ui.checkbox(&mut self.find.regex, "Regex");
            ui.checkbox(&mut self.find.match_case, "Case");
            if ui
                .button("▲")
                .on_hover_text("Previous (Shift+F3)")
                .clicked()
            {
                find = Some(false);
            }
            if ui.button("▼").on_hover_text("Next (F3)").clicked() {
                find = Some(true);
            }
            let invalid = !self.find.pattern.is_empty() && self.find_matcher().is_none();
            if invalid {
                ui.colored_label(ui.visuals().error_fg_color, "Invalid pattern");
            } else if let Some(status) = &self.find_status {
                ui.weak(status);
            }
        });
        if ui.input(|i| i.key_pressed(egui::Key::F3)) {
            find = Some(!ui.input(|i| i.modifiers.shift));
        }
        if let Some(forward) = find {
            self.find_next(forward);
        }
    }

    fn toolbar_ui(&mut self, ui: &mut egui::Ui, highlighting: &mut Highlighting) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Open file…").clicked()
                && let Some(paths) = rfd::FileDialog::new().pick_files()
            {
                for p in paths {
                    self.open(p, ui.ctx());
                }
            }
            let mut reopen = None;
            ui.add_enabled_ui(!self.recent.is_empty(), |ui| {
                ui.menu_button("Recent", |ui| {
                    for p in &self.recent {
                        let open = self.tabs.iter().any(|t| t.path == *p);
                        let label = p.display().to_string();
                        if ui
                            .add(egui::Button::new(label).truncate().selected(open))
                            .clicked()
                        {
                            reopen = Some(p.clone());
                        }
                    }
                    ui.separator();
                    if ui.button("Clear list").clicked() {
                        self.recent
                            .retain(|p| self.tabs.iter().any(|t| t.path == *p));
                    }
                });
            });
            if let Some(p) = reopen {
                self.open(p, ui.ctx());
            }
            if ui.button("Highlighting…").clicked() {
                highlighting.editor_open = true;
            }
            if let Some(tab) = self.tabs.get_mut(self.active) {
                ui.separator();
                ui.checkbox(&mut tab.follow, "Follow")
                    .on_hover_text("Keep the newest lines in view");
                ui.checkbox(&mut tab.muted, "Mute alerts")
                    .on_hover_text("Don't beep for this file");
                if ui
                    .button("Clear")
                    .on_hover_text("Hide the lines shown so far; new lines still appear")
                    .clicked()
                {
                    tab.lines.clear();
                    tab.selected = None;
                }
            }
        });
        if !self.tabs.is_empty() {
            ui.add_space(2.0);
            self.tabs_ui(ui);
            ui.add_space(2.0);
            self.filter_find_ui(ui);
        }
        ui.add_space(2.0);
    }

    fn tabs_ui(&mut self, ui: &mut egui::Ui) {
        let mut close = None;
        egui::ScrollArea::horizontal()
            .id_salt("tail_tabs")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, tab) in self.tabs.iter().enumerate() {
                        let mut text = RichText::new(tab.name());
                        if tab.alerted {
                            text = text
                                .color(Color32::WHITE)
                                .background_color(Color32::from_rgb(170, 30, 30));
                        } else if tab.unseen {
                            text = text.strong();
                        }
                        if tab.error.is_some() {
                            text = text.italics();
                        }
                        let r = ui
                            .selectable_label(self.active == i, text)
                            .on_hover_text(tab.path.display().to_string());
                        if r.clicked() {
                            self.active = i;
                        }
                        if r.middle_clicked() {
                            close = Some(i);
                        }
                        r.context_menu(|ui| {
                            if ui.button("Close").clicked() {
                                close = Some(i);
                            }
                            file_menu(ui, &tab.path, None);
                        });
                        if ui
                            .add(egui::Button::new("×").small().frame(false))
                            .on_hover_text("Close")
                            .clicked()
                        {
                            close = Some(i);
                        }
                        ui.add_space(6.0);
                    }
                });
            });
        if let Some(i) = close {
            self.tabs.remove(i);
            if self.active >= i && self.active > 0 {
                self.active -= 1;
            }
        }
    }

    fn status_ui(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let Some(tab) = self.tabs.get(self.active) else {
                ui.label(format!("{} files open", self.tabs.len()));
                return;
            };
            ui.label(tab.path.display().to_string());
            ui.separator();
            if tab.lines.is_filtered() {
                ui.label(format!(
                    "{} of {} lines shown",
                    fmt_count(tab.lines.len() as u64),
                    fmt_count(tab.lines.total() as u64)
                ));
            } else {
                ui.label(format!("{} lines", fmt_count(tab.lines.total() as u64)));
            }
            if tab.lines.total() >= MAX_LINES {
                ui.weak(format!(
                    "(only the newest {} are kept)",
                    fmt_count(MAX_LINES as u64)
                ));
            }
            if tab.resets > 0 {
                ui.separator();
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "File was truncated or replaced; reloaded from the start",
                );
            }
            if let Some(e) = &tab.error {
                ui.separator();
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
        });
    }

    fn table_ui(&mut self, ui: &mut egui::Ui, highlighting: &Highlighting) {
        let find = self.find_matcher().cloned();
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let mono = egui::TextStyle::Monospace.resolve(ui.style());
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace) + 4.0;
        let text_color = ui.visuals().text_color();

        if !ui.ctx().egui_wants_keyboard_input()
            && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)))
            && let Some(sel) = tab.selected
            && let Some((_, text)) = tab.lines.position(sel).and_then(|p| tab.lines.get(p))
        {
            ui.ctx().copy_text(text.clone());
        }

        let mut clicked = None;
        let mut table = TableBuilder::new(ui);
        if let Some(n) = tab.scroll_to.take()
            && let Some(p) = tab.lines.position(n)
        {
            table = table.scroll_to_row(p, Some(egui::Align::Center));
        }
        table
            .id_salt(&tab.path)
            .striped(true)
            .resizable(true)
            .stick_to_bottom(tab.follow)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(70.0).at_least(40.0))
            .column(Column::remainder().clip(true))
            .header(20.0, |mut header| {
                header.col(|ui| {
                    ui.strong("Line");
                });
                header.col(|ui| {
                    ui.strong("Text");
                });
            })
            .body(|body| {
                body.rows(row_height, tab.lines.len(), |mut row| {
                    let Some((number, text)) = tab.lines.get(row.index()) else {
                        return;
                    };
                    let selected = tab.selected == Some(*number);
                    row.set_selected(selected);
                    let style = if selected {
                        None
                    } else {
                        highlighting.compiled.style_for(text)
                    };
                    let color = style.map_or(text_color, |s| s.text);
                    let paint = |ui: &egui::Ui| {
                        if let Some(s) = style {
                            ui.painter().rect_filled(
                                ui.max_rect().expand2(egui::vec2(4.0, 2.0)),
                                0.0,
                                s.background,
                            );
                        }
                    };
                    row.col(|ui| {
                        paint(ui);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(number.to_string()).color(color));
                        });
                    });
                    row.col(|ui| {
                        paint(ui);
                        let ranges = find
                            .as_ref()
                            .map(|m| search::match_ranges(m, text))
                            .unwrap_or_default();
                        let job = highlight_job(text, &ranges, mono.clone(), color, MATCH_BG);
                        ui.add(egui::Label::new(job).truncate().selectable(false));
                    });
                    let resp = row.response();
                    if resp.clicked() || resp.secondary_clicked() {
                        clicked = Some(*number);
                    }
                    if resp.double_clicked() {
                        system::open_at_line(&resp.ctx, &tab.path, *number);
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Copy line").clicked() {
                            ui.ctx().copy_text(text.clone());
                        }
                        file_menu(ui, &tab.path, Some(*number));
                    });
                });
            });
        if let Some(c) = clicked {
            tab.selected = Some(c);
        }
    }
}
