//! The Tail view: follow several files at once, one tab each, plus an
//! optional "All files" tab that interleaves new lines from every file.

use std::collections::VecDeque;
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

/// Where a tab's lines come from.
enum Source {
    /// One followed file.
    File {
        rx: Receiver<Update>,
        stop: Arc<AtomicBool>,
    },
    /// New lines from every file, in arrival order. Line "numbers" in
    /// `lines` are arrival sequence numbers; `origins` holds the real file
    /// and line number of each, front to back alongside `lines`.
    Merged {
        origins: VecDeque<(Arc<PathBuf>, u64)>,
        next: u64,
    },
}

/// Re-check a "newest in folder" tab this often.
const WATCH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

/// A tab that follows the newest file in a folder matching a pattern.
struct Watch {
    dir: PathBuf,
    pattern: String,
    matcher: globset::GlobMatcher,
    encoding: String,
    ctx: egui::Context,
    last_scan: std::time::Instant,
    /// Files switched to since opening.
    switches: u32,
    /// Opened as a numbered log (`app.log.3`): only move on to a newer file
    /// with a higher number, so opening an old archive doesn't jump away.
    auto: bool,
}

struct Tab {
    /// Empty for the merged tab.
    path: PathBuf,
    /// Shared with the merged tab's origins.
    shared_path: Arc<PathBuf>,
    lines: LineBuffer,
    /// The filter as typed; `applied_filter` is what `lines` uses now.
    filter: SearchOptions,
    applied_filter: SearchOptions,
    filter_error: Option<String>,
    source: Source,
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
    watch: Option<Watch>,
}

impl Tab {
    fn open(path: PathBuf, encoding: &str, ctx: &egui::Context) -> Self {
        let source = file_source(&path, encoding, ctx);
        Self::new(path, source)
    }

    /// A tab that follows the newest file in `dir` matching `pattern`.
    fn open_newest(
        dir: PathBuf,
        pattern: String,
        encoding: &str,
        ctx: &egui::Context,
    ) -> Result<Self, String> {
        let matcher = crate::newest::matcher(&pattern)?;
        let path = crate::newest::newest(&dir, &matcher)
            .map_err(|e| format!("Can't read {}: {e}", dir.display()))?
            .unwrap_or_else(|| dir.join(&pattern));
        let mut tab = Self::open(path, encoding, ctx);
        tab.watch = Some(Watch {
            dir,
            pattern,
            matcher,
            encoding: encoding.to_owned(),
            ctx: ctx.clone(),
            last_scan: std::time::Instant::now(),
            switches: 0,
            auto: false,
        });
        Ok(tab)
    }

    /// A file tab. A numbered log such as `app.log.3` also follows on to
    /// `app.log.4` when that becomes the newest file.
    fn open_file(path: PathBuf, encoding: &str, ctx: &egui::Context) -> Self {
        let mut tab = Self::open(path.clone(), encoding, ctx);
        let rotation = crate::newest::rotation_pattern(&path)
            .and_then(|p| Some((crate::newest::matcher(&p).ok()?, p)));
        if let (Some((matcher, pattern)), Some(dir)) = (rotation, path.parent()) {
            tab.watch = Some(Watch {
                dir: dir.to_path_buf(),
                pattern,
                matcher,
                encoding: encoding.to_owned(),
                ctx: ctx.clone(),
                last_scan: std::time::Instant::now(),
                switches: 0,
                auto: true,
            });
        }
        tab
    }

    /// A tab opened as a file, rather than "newest in folder".
    fn is_file_tab(&self) -> bool {
        !self.is_merged() && self.watch.as_ref().is_none_or(|w| w.auto)
    }

    /// For a "newest in folder" tab, switches to a newer file if one has
    /// appeared. The lines of the old file are cleared.
    fn check_newest(&mut self) {
        let Some(w) = &mut self.watch else { return };
        // Nothing else wakes the UI if the old file goes quiet.
        w.ctx.request_repaint_after(WATCH_INTERVAL);
        if w.last_scan.elapsed() < WATCH_INTERVAL {
            return;
        }
        w.last_scan = std::time::Instant::now();
        let Ok(Some(newest)) = crate::newest::newest(&w.dir, &w.matcher) else {
            return;
        };
        if newest == self.path {
            return;
        }
        if w.auto {
            let number = crate::newest::rotation_number;
            match (number(&newest), number(&self.path)) {
                (Some(new), Some(old)) if new > old => {}
                _ => return,
            }
        }
        w.switches += 1;
        let source = file_source(&newest, &w.encoding, &w.ctx);
        if let Source::File { stop, .. } = &self.source {
            stop.store(true, Ordering::Relaxed);
        }
        self.source = source;
        self.shared_path = Arc::new(newest.clone());
        self.path = newest;
        self.clear();
        self.error = None;
        self.resets = 0;
    }

    fn merged() -> Self {
        Self::new(
            PathBuf::new(),
            Source::Merged {
                origins: VecDeque::new(),
                next: 1,
            },
        )
    }

    fn new(path: PathBuf, source: Source) -> Self {
        Self {
            shared_path: Arc::new(path.clone()),
            path,
            lines: LineBuffer::default(),
            filter: SearchOptions::default(),
            applied_filter: SearchOptions::default(),
            filter_error: None,
            source,
            follow: true,
            muted: false,
            unseen: false,
            alerted: false,
            error: None,
            resets: 0,
            selected: None,
            scroll_to: None,
            watch: None,
        }
    }

    fn is_merged(&self) -> bool {
        matches!(self.source, Source::Merged { .. })
    }

    /// The file and line number that shown line `number` came from.
    fn origin(&self, number: u64) -> Option<(&std::path::Path, u64)> {
        match &self.source {
            Source::File { .. } => Some((&self.path, number)),
            Source::Merged { origins, next } => {
                let i = (number + origins.len() as u64).checked_sub(*next)?;
                origins.get(i as usize).map(|(p, n)| (p.as_path(), *n))
            }
        }
    }

    /// Adds a line to the merged tab.
    fn push_merged(&mut self, path: &Arc<PathBuf>, number: u64, text: String) {
        if let Source::Merged { origins, next } = &mut self.source {
            self.lines.push(*next, text);
            origins.push_back((path.clone(), number));
            *next += 1;
        }
    }

    fn trim(&mut self) {
        self.lines.trim(MAX_LINES);
        if let Source::Merged { origins, .. } = &mut self.source {
            let excess = origins.len().saturating_sub(self.lines.total());
            origins.drain(..excess);
        }
    }

    fn clear(&mut self) {
        self.lines.clear();
        self.selected = None;
        if let Source::Merged { origins, .. } = &mut self.source {
            origins.clear();
        }
    }

    fn name(&self) -> String {
        if self.is_merged() {
            return "All files".into();
        }
        if let Some(w) = self.watch.as_ref().filter(|w| !w.auto) {
            return format!("Newest {}", w.pattern);
        }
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

fn file_source(path: &std::path::Path, encoding: &str, ctx: &egui::Context) -> Source {
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let ctx = ctx.clone();
    tail::spawn(
        path,
        crate::encoding::for_label(encoding),
        stop.clone(),
        tx,
        move || ctx.request_repaint(),
    );
    Source::File { rx, stop }
}

impl Drop for Tab {
    fn drop(&mut self) {
        if let Source::File { stop, .. } = &self.source {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

#[derive(Default)]
pub struct TailView {
    tabs: Vec<Tab>,
    /// Wrap long lines.
    pub wrap: bool,
    wrap_state: crate::wrap::Wrap,
    active: usize,
    /// Encoding label for files without a byte-order mark, from Settings.
    pub encoding: String,
    /// Recently opened files, newest first.
    pub recent: Vec<PathBuf>,
    /// The "Newest in folder" form.
    newest_dir: String,
    newest_pattern: String,
    newest_error: Option<String>,
    goto: String,
    find: SearchOptions,
    /// `find` compiled, and the options it was compiled from.
    find_matcher: Option<(SearchOptions, Result<RegexMatcher, String>)>,
    find_status: Option<String>,
}

impl TailView {
    pub fn open_paths(&self) -> Vec<PathBuf> {
        self.tabs
            .iter()
            .filter(|t| t.is_file_tab())
            .map(|t| t.path.clone())
            .collect()
    }

    /// (folder, pattern) of each "newest in folder" tab.
    pub fn newest_watches(&self) -> Vec<(PathBuf, String)> {
        self.tabs
            .iter()
            .filter_map(|t| t.watch.as_ref())
            .filter(|w| !w.auto)
            .map(|w| (w.dir.clone(), w.pattern.clone()))
            .collect()
    }

    /// Opens a tab following the newest file in `dir` matching `pattern`,
    /// or switches to it if one is open.
    pub fn open_newest(
        &mut self,
        dir: PathBuf,
        pattern: String,
        ctx: &egui::Context,
    ) -> Result<(), String> {
        if let Some(i) = self.tabs.iter().position(|t| {
            t.watch
                .as_ref()
                .is_some_and(|w| !w.auto && w.dir == dir && w.pattern == pattern)
        }) {
            self.active = i;
            return Ok(());
        }
        let tab = Tab::open_newest(dir, pattern, &self.encoding, ctx)?;
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        Ok(())
    }

    pub fn has_merged(&self) -> bool {
        self.tabs.iter().any(Tab::is_merged)
    }

    /// Opens the "All files" tab, or switches to it.
    pub fn open_merged(&mut self) {
        match self.tabs.iter().position(Tab::is_merged) {
            Some(i) => self.active = i,
            None => {
                self.tabs.push(Tab::merged());
                self.active = self.tabs.len() - 1;
            }
        }
    }

    /// Opens `path` in a new tab, or switches to it if it is already open.
    pub fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        if let Some(i) = self
            .tabs
            .iter()
            .position(|t| t.is_file_tab() && t.path == path)
        {
            self.active = i;
            return;
        }
        self.recent.retain(|p| *p != path);
        self.recent.insert(0, path.clone());
        self.recent.truncate(RECENT_LEN);
        self.tabs.push(Tab::open_file(path, &self.encoding, ctx));
        self.active = self.tabs.len() - 1;
    }

    /// Reads new lines for every tab. Call every frame, even when the Tail
    /// view is hidden, so alerts still sound.
    pub fn poll(&mut self, highlighting: &Highlighting, visible: bool) {
        let merged = self.tabs.iter().position(Tab::is_merged);
        let mut to_merge = Vec::new();
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let shown = visible && i == self.active;
            tab.check_newest();
            let Source::File { rx, .. } = &tab.source else {
                continue;
            };
            while let Ok(update) = rx.try_recv() {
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
                            let number = first_line + n as u64;
                            if !initial {
                                if highlighting.compiled.alerts_on(&text) {
                                    alert = true;
                                }
                                if merged.is_some() {
                                    to_merge.push((tab.shared_path.clone(), number, text.clone()));
                                }
                            }
                            tab.lines.push(number, text);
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
        if let Some(m) = merged {
            let tab = &mut self.tabs[m];
            if !to_merge.is_empty() && !(visible && m == self.active) {
                tab.unseen = true;
            }
            for (path, number, text) in to_merge {
                tab.push_merged(&path, number, text);
            }
            tab.trim();
            if visible && m == self.active {
                tab.unseen = false;
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, highlighting: &Highlighting) {
        egui::Panel::top("tail_toolbar").show(ui, |ui| self.toolbar_ui(ui));
        egui::Panel::bottom("tail_status").show(ui, |ui| self.status_ui(ui));
        let find = self.find_matcher().cloned();
        if let Some(tab) = self.tabs.get(self.active)
            && let Some((n, text)) = tab
                .selected
                .and_then(|n| tab.lines.position(n))
                .and_then(|p| tab.lines.get(p))
            && let Some((path, line)) = tab.origin(*n)
        {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let ranges = find
                .as_ref()
                .map(|m| search::match_ranges(m, text))
                .unwrap_or_default();
            line_detail(
                ui,
                "tail_detail",
                &format!("{name} : line {line}"),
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

    fn goto_ui(&mut self, ui: &mut egui::Ui) {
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
            let merged = self.tabs.get(self.active).is_some_and(Tab::is_merged);
            ui.separator();
            ui.add_enabled_ui(!merged, |ui| self.goto_ui(ui));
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
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F)) {
                r.request_focus();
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

    /// Open file…, Recent and Newest in folder…, for the app's top bar.
    /// True if a tab was opened.
    pub fn open_buttons(&mut self, ui: &mut egui::Ui) -> bool {
        let before = (self.tabs.len(), self.active);
        if ui
            .button("Open file…")
            .on_hover_text("Follow files as they grow")
            .clicked()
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
        self.newest_menu(ui);
        before != (self.tabs.len(), self.active)
    }

    fn toolbar_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if self.tabs.iter().filter(|t| !t.is_merged()).count() >= 2
                && !self.has_merged()
                && ui
                    .button("All files")
                    .on_hover_text(
                        "Open a tab that shows new lines from every open file, \
                         in the order they arrive",
                    )
                    .clicked()
            {
                self.open_merged();
            }
            if !self.tabs.is_empty() {
                ui.checkbox(&mut self.wrap, "Wrap")
                    .on_hover_text("Wrap long lines instead of cutting them off");
            }
            if let Some(tab) = self.tabs.get_mut(self.active) {
                ui.separator();
                ui.checkbox(&mut tab.follow, "Follow")
                    .on_hover_text("Keep the newest lines in view");
                if !tab.is_merged() {
                    ui.checkbox(&mut tab.muted, "Mute alerts")
                        .on_hover_text("Don't beep for this file");
                }
                if ui
                    .button("Clear")
                    .on_hover_text("Hide the lines shown so far; new lines still appear")
                    .clicked()
                {
                    tab.clear();
                }
            }
        });
        if !self.tabs.is_empty() {
            ui.add_space(2.0);
            self.filter_find_ui(ui);
        }
        ui.add_space(2.0);
    }

    fn newest_menu(&mut self, ui: &mut egui::Ui) {
        if self.newest_pattern.is_empty() {
            self.newest_pattern = "*.log".into();
        }
        let config = egui::containers::menu::MenuConfig::new()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let (response, _) = egui::containers::menu::MenuButton::new("Newest in folder…")
            .config(config)
            .ui(ui, |ui| {
                ui.set_min_width(420.0);
                ui.label(
                    "Follow the most recently changed file in a folder, and move to a \
                     newer one when it appears (for logs that start a new file each day).",
                );
                egui::Grid::new("newest_grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Folder:");
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.newest_dir)
                                    .desired_width(280.0)
                                    .hint_text("Folder"),
                            );
                            if ui.button("Browse…").clicked()
                                && let Some(d) = rfd::FileDialog::new().pick_folder()
                            {
                                self.newest_dir = d.display().to_string();
                            }
                        });
                        ui.end_row();
                        ui.label("File names:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.newest_pattern)
                                .desired_width(180.0)
                                .hint_text("e.g. app-*.log"),
                        );
                        ui.end_row();
                    });
                let ready = !self.newest_dir.trim().is_empty();
                if ui.add_enabled(ready, egui::Button::new("Follow")).clicked() {
                    let dir = PathBuf::from(self.newest_dir.trim());
                    let pattern = self.newest_pattern.trim().to_owned();
                    match self.open_newest(dir, pattern, ui.ctx()) {
                        Ok(()) => {
                            self.newest_error = None;
                            ui.close();
                        }
                        Err(e) => self.newest_error = Some(e),
                    }
                }
                if let Some(e) = &self.newest_error {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
            });
        response.on_hover_text("Follow the newest file in a folder that matches a pattern");
    }

    /// The tab buttons, for the app's tab row. `shown` is false while
    /// another view is showing. True if a tab was clicked.
    pub fn tabs_ui(&mut self, ui: &mut egui::Ui, shown: bool) -> bool {
        let mut close = None;
        let mut clicked = false;
        {
            {
                {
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
                        let hover = if tab.is_merged() {
                            "New lines from every open file".to_owned()
                        } else {
                            tab.path.display().to_string()
                        };
                        let r = ui
                            .selectable_label(shown && self.active == i, text)
                            .on_hover_text(hover);
                        if r.clicked() {
                            self.active = i;
                            clicked = true;
                        }
                        if r.middle_clicked() {
                            close = Some(i);
                        }
                        r.context_menu(|ui| {
                            if ui.button("Close").clicked() {
                                close = Some(i);
                            }
                            if !tab.is_merged() {
                                file_menu(ui, &tab.path, None);
                            }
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
                }
            }
        }
        if let Some(i) = close {
            self.tabs.remove(i);
            if self.active >= i && self.active > 0 {
                self.active -= 1;
            }
        }
        clicked
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    fn status_ui(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let Some(tab) = self.tabs.get(self.active) else {
                ui.label(format!("{} files open", self.tabs.len()));
                return;
            };
            if tab.is_merged() {
                ui.label(format!(
                    "New lines from {} files, oldest at the top",
                    self.tabs.len() - 1
                ));
            } else if let Some(w) = tab.watch.as_ref().filter(|w| w.auto) {
                ui.label(tab.path.display().to_string());
                ui.separator();
                ui.weak(match w.switches {
                    0 => "moves on to the next numbered file when it starts".to_owned(),
                    1 => "moved on to a newer numbered file once".to_owned(),
                    n => format!("moved on to a newer numbered file {n} times"),
                })
                .on_hover_text(format!(
                    "Follows {} in {}",
                    w.pattern,
                    w.dir.display()
                ));
            } else if let Some(w) = &tab.watch {
                ui.label(format!(
                    "Newest {} in {}: {}",
                    w.pattern,
                    w.dir.display(),
                    tab.path
                        .file_name()
                        .map(|n| n.to_string_lossy())
                        .unwrap_or_default()
                ))
                .on_hover_text(tab.path.display().to_string());
                if w.switches > 0 {
                    ui.separator();
                    ui.weak(format!(
                        "switched to a newer file {}",
                        if w.switches == 1 {
                            "once".to_owned()
                        } else {
                            format!("{} times", w.switches)
                        }
                    ));
                }
            } else {
                ui.label(tab.path.display().to_string());
            }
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
        let wrap = self.wrap;
        let columns = self.wrap_state.columns(ui);
        let line_height = ui.text_style_height(&egui::TextStyle::Monospace);
        let wrap_state = &mut self.wrap_state;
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

        let merged = tab.is_merged();
        let mut clicked = None;
        let mut table = TableBuilder::new(ui);
        if let Some(n) = tab.scroll_to.take()
            && let Some(p) = tab.lines.position(n)
        {
            table = table.scroll_to_row(p, Some(egui::Align::Center));
        }
        table = table
            .id_salt(&tab.path)
            .striped(true)
            .resizable(true)
            .stick_to_bottom(tab.follow)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(if wrap {
                egui::Align::Min
            } else {
                egui::Align::Center
            }))
            .column(Column::initial(70.0).at_least(40.0));
        if merged {
            table = table.column(Column::initial(140.0).at_least(40.0).clip(true));
        }
        table
            .column(Column::remainder().clip(true))
            .header(20.0, |mut header| {
                header.col(|ui| {
                    ui.strong("Line");
                });
                if merged {
                    header.col(|ui| {
                        ui.strong("File");
                    });
                }
                header.col(|ui| {
                    ui.strong("Text");
                });
            })
            .body(|body| {
                let lines = &tab.lines;
                let heights = (0..lines.len()).map(|i| match lines.get(i) {
                    Some((_, text)) if wrap => {
                        crate::wrap::lines_for(text, columns) as f32 * line_height + 4.0
                    }
                    _ => row_height,
                });
                body.heterogeneous_rows(heights, |mut row| {
                    let Some((number, text)) = tab.lines.get(row.index()) else {
                        return;
                    };
                    let Some((path, line)) = tab.origin(*number) else {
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
                        ui.with_layout(
                            egui::Layout::right_to_left(if wrap {
                                egui::Align::Min
                            } else {
                                egui::Align::Center
                            }),
                            |ui| {
                                ui.label(RichText::new(line.to_string()).color(color));
                            },
                        );
                    });
                    if merged {
                        row.col(|ui| {
                            paint(ui);
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy())
                                .unwrap_or_default();
                            ui.add(
                                egui::Label::new(RichText::new(name).color(color))
                                    .truncate()
                                    .selectable(false),
                            )
                            .on_hover_text(path.display().to_string());
                        });
                    }
                    row.col(|ui| {
                        paint(ui);
                        let ranges = find
                            .as_ref()
                            .map(|m| search::match_ranges(m, text))
                            .unwrap_or_default();
                        let mut job = highlight_job(text, &ranges, mono.clone(), color, MATCH_BG);
                        wrap_state.measure(ui);
                        if wrap {
                            crate::wrap::wrap_job(&mut job, ui);
                            ui.add(egui::Label::new(job).wrap().selectable(false));
                        } else {
                            ui.add(egui::Label::new(job).truncate().selectable(false));
                        }
                    });
                    let resp = row.response();
                    if resp.clicked() || resp.secondary_clicked() {
                        clicked = Some(*number);
                    }
                    if resp.double_clicked() {
                        system::open_at_line(&resp.ctx, path, line);
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Copy line").clicked() {
                            ui.ctx().copy_text(text.clone());
                        }
                        file_menu(ui, path, Some(line));
                    });
                });
            });
        if let Some(c) = clicked {
            tab.selected = Some(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_tab_maps_rows_back_to_their_files() {
        let a = Arc::new(PathBuf::from("a.log"));
        let b = Arc::new(PathBuf::from("b.log"));
        let mut tab = Tab::merged();
        tab.push_merged(&a, 10, "a10".into());
        tab.push_merged(&b, 3, "b3".into());
        tab.push_merged(&a, 11, "a11".into());
        let row = |tab: &Tab, i| {
            let (n, text) = tab.lines.get(i).unwrap();
            let (p, line) = tab.origin(*n).unwrap();
            (p.to_str().unwrap().to_owned(), line, text.clone())
        };
        assert_eq!(row(&tab, 1), ("b.log".into(), 3, "b3".into()));

        tab.lines.trim(2);
        tab.trim();
        assert_eq!(tab.lines.total(), 2);
        assert_eq!(row(&tab, 0), ("b.log".into(), 3, "b3".into()));
        assert_eq!(row(&tab, 1), ("a.log".into(), 11, "a11".into()));

        tab.clear();
        tab.push_merged(&b, 4, "b4".into());
        assert_eq!(row(&tab, 0), ("b.log".into(), 4, "b4".into()));
    }
}
