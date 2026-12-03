//! The Grep view: a search form, the list of files with matches, and the
//! table of matching lines.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver};
use std::time::Instant;

use eframe::egui::{self, Color32, RichText, TextFormat, text::LayoutJob};
use egui_extras::{Column, TableBuilder};
use grep_regex::RegexMatcher;

use crate::export;
use crate::highlight::Style;
use crate::rules_ui::Highlighting;
use crate::search::{self, LineMatch, Progress, SearchEvent, SearchOptions, SearchSummary};
use crate::system;
use crate::tail_buffer::is_match;
use crate::tail_ui::TailView;
use crate::viewer::{self, Viewer};

/// Recently used values, newest first.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct History {
    pub patterns: Vec<String>,
    pub folders: Vec<String>,
    pub includes: Vec<String>,
}

const HISTORY_LEN: usize = 20;

/// A named set of search options the user saved.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SavedSearch {
    pub name: String,
    pub opts: SearchOptions,
}

/// Adds `opts` under `name`, replacing a saved search of the same name.
/// Kept sorted by name.
fn save_search(saved: &mut Vec<SavedSearch>, name: &str, opts: &SearchOptions) {
    let name = name.trim();
    if name.is_empty() {
        return;
    }
    saved.retain(|s| !s.name.eq_ignore_ascii_case(name));
    saved.push(SavedSearch {
        name: name.to_owned(),
        opts: opts.clone(),
    });
    saved.sort_by_key(|s| s.name.to_lowercase());
}

/// How long the form must stay unchanged before the search runs by itself.
const LIVE_DELAY: std::time::Duration = std::time::Duration::from_millis(400);

/// How long a search's texts must stay unchanged to go into the history, so
/// half-typed words don't.
const HISTORY_DELAY: std::time::Duration = std::time::Duration::from_secs(2);

fn remember(list: &mut Vec<String>, value: &str) {
    if value.trim().is_empty() {
        return;
    }
    list.retain(|v| v != value);
    list.insert(0, value.to_owned());
    list.truncate(HISTORY_LEN);
}

impl History {
    fn record(&mut self, opts: &SearchOptions) {
        remember(&mut self.patterns, &opts.pattern);
        remember(&mut self.folders, &opts.folders);
        remember(&mut self.includes, &opts.include);
    }
}

/// A small ▾ button listing earlier values; returns the one picked.
fn history_button(ui: &mut egui::Ui, id: &str, list: &[String]) -> Option<String> {
    let mut picked = None;
    ui.add_enabled_ui(!list.is_empty(), |ui| {
        ui.push_id(id, |ui| {
            ui.menu_button("▾", |ui| {
                for v in list {
                    if ui.add(egui::Button::new(v).truncate()).clicked() {
                        picked = Some(v.clone());
                    }
                }
            })
            .response
            .on_hover_text("Recent");
        });
    });
    picked
}

/// Order of the file list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FileSort {
    #[default]
    Name,
    Matches,
    Modified,
}

impl FileSort {
    fn label(self) -> &'static str {
        match self {
            FileSort::Name => "Name",
            FileSort::Matches => "Most matches",
            FileSort::Modified => "Newest first",
        }
    }
}

/// Indexes into `files` in display order. Ties keep name order.
fn file_order(
    files: &[(&Path, usize, Option<std::time::SystemTime>)],
    sort: FileSort,
) -> Vec<usize> {
    let mut order: Vec<usize> = (0..files.len()).collect();
    match sort {
        FileSort::Name => order.sort_by(|&a, &b| files[a].0.cmp(files[b].0)),
        FileSort::Matches => {
            order.sort_by(|&a, &b| files[b].1.cmp(&files[a].1).then(files[a].0.cmp(files[b].0)))
        }
        FileSort::Modified => {
            order.sort_by(|&a, &b| files[b].2.cmp(&files[a].2).then(files[a].0.cmp(files[b].0)))
        }
    }
    order
}

struct FileEntry {
    /// The file on disk (the archive, for a file inside a .zip).
    path: PathBuf,
    /// The name shown and exported: `path`, or `path/member` inside a .zip.
    shown: PathBuf,
    /// The rows of this file inside `GrepView::rows`; a file's rows are contiguous.
    rows: Range<usize>,
    /// Matching lines, not counting context lines.
    matches: usize,
    /// Looked up the first time the list is sorted by date.
    modified: Option<Option<std::time::SystemTime>>,
}

struct Row {
    file: usize,
    line: LineMatch,
}

struct Running {
    rx: Receiver<SearchEvent>,
    progress: Arc<Progress>,
    started: Instant,
}

impl Drop for Running {
    /// A search that is replaced, or whose tab is closed, stops at once.
    fn drop(&mut self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct GrepView {
    pub opts: SearchOptions,
    /// Wrap long lines in the results table.
    pub wrap: bool,
    /// Show the file around the selected result under the table.
    pub show_viewer: bool,
    wrap_state: crate::wrap::Wrap,
    pub history: History,
    pub saved: Vec<SavedSearch>,
    /// Name typed in the Saved searches menu.
    save_name: String,
    /// Encoding label for files without a byte-order mark, from Settings.
    pub encoding: String,
    files: Vec<FileEntry>,
    rows: Vec<Row>,
    /// Matching lines across all files, not counting context lines.
    matches: usize,
    /// Index into `files` when the table shows a single file.
    file_filter: Option<usize>,
    pub file_sort: FileSort,
    /// `files` indexes in list order, and what it was built for.
    file_order: Vec<usize>,
    file_order_key: Option<(FileSort, u64, usize)>,
    /// "Within results": narrows the table to rows that match (or don't).
    refine: SearchOptions,
    refine_error: Option<String>,
    refine_matcher: Option<RegexMatcher>,
    /// Indexes into `rows` that the table shows, in order.
    shown: Vec<usize>,
    /// What `shown` was built for, and how many rows it has looked at.
    shown_key: Option<(Option<usize>, SearchOptions, u64)>,
    shown_checked: usize,
    /// Bumped whenever `rows` is replaced or reordered.
    generation: u64,
    /// The last search listed files without a match rather than lines.
    without: bool,
    /// A file the user asked to follow; the app opens it in a new tab.
    pub follow_request: Option<PathBuf>,
    /// The search options last run (or tried), the ones last seen in the
    /// form, and when they last changed: a search starts by itself once the
    /// form has been still for `LIVE_DELAY`.
    started: Option<SearchOptions>,
    seen: Option<SearchOptions>,
    changed_at: Option<Instant>,
    /// When the running search's texts go into the history.
    record_at: Option<Instant>,
    /// Keep adding new matching lines after the search finishes.
    live_on: bool,
    live: Option<(crate::live::Live, Receiver<SearchEvent>)>,
    /// Matching lines the live watcher found this frame, for alerts.
    new_texts: Vec<String>,
    /// Rough memory the result lines use, to stop live updates in time.
    held_bytes: u64,
    /// The text of the last search started here.
    searched: Option<String>,
    /// New lines arrived while another tab was shown.
    unseen: bool,
    /// Index into `rows`.
    selected: Option<usize>,
    /// The file around the selected result.
    viewer: Option<Viewer>,
    /// Highlights matches of the last search in the viewer.
    view_matcher: Option<RegexMatcher>,
    scroll_to_selected: bool,
    running: Option<Running>,
    last: Option<(SearchSummary, u64)>,
    errors: Vec<(PathBuf, String)>,
    show_errors: bool,
    form_error: Option<String>,
    export_status: Option<Result<String, String>>,
    /// With no search text: the files the form picks out, followed.
    follow: Option<Follow>,
    /// With no search text and nothing to follow: why.
    follow_note: Option<String>,
    /// The Highlighting… button was clicked; the app opens the editor.
    pub open_highlighting: bool,
}

/// Files followed by a tab with no search text.
struct Follow {
    files: Vec<PathBuf>,
    view: TailView,
    /// When the folder was last looked at for new files, and whether it is
    /// quick enough to keep looking.
    checked: Instant,
    recheck: bool,
}

/// How often a followed folder is looked at for new files.
const FOLLOW_RECHECK: std::time::Duration = std::time::Duration::from_secs(3);

impl GrepView {
    pub fn new(opts: SearchOptions, history: History) -> Self {
        let key = SearchOptions {
            encoding: String::new(),
            ..opts.clone()
        };
        // Restored options wait for a change (or Enter) before searching;
        // with no search text, the files to follow are picked out at once.
        let restored = (!opts.pattern.is_empty()).then_some(key);
        Self {
            started: restored.clone(),
            seen: restored,
            opts,
            history,
            live_on: true,
            show_viewer: true,
            ..Default::default()
        }
    }

    /// Starts watching for new lines, once a search has finished.
    fn start_live(&mut self, ctx: &egui::Context) {
        self.live = None;
        let Some((summary, _)) = &self.last else {
            return;
        };
        if !self.live_on || self.without || summary.cancelled || summary.hit_line_limit {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        let live = crate::live::start(self.opts.clone(), tx, move || ctx.request_repaint());
        self.live = Some((live, rx));
    }

    /// Adds lines found by the live watcher, after the file's other rows.
    fn add_live(&mut self, f: search::FileResult) {
        if self.rows.len() as u64 >= search::MAX_LINES || self.held_bytes >= search::MAX_BYTES {
            self.live = None;
            return;
        }
        self.held_bytes += f.lines.iter().map(search::line_cost).sum::<u64>();
        let matches = f.lines.iter().filter(|l| !l.context).count();
        let n = f.lines.len();
        self.new_texts.extend(
            f.lines
                .iter()
                .filter(|l| !l.context)
                .map(|l| l.text.clone()),
        );
        let existing = self
            .files
            .iter()
            .position(|e| e.path == f.path && e.shown == f.path);
        match existing {
            Some(fi) => {
                let at = self.files[fi].rows.end;
                self.rows.splice(
                    at..at,
                    f.lines.into_iter().map(|line| Row { file: fi, line }),
                );
                for (i, e) in self.files.iter_mut().enumerate() {
                    if i == fi {
                        e.rows.end += n;
                        e.matches += matches;
                    } else if e.rows.start >= at {
                        e.rows.start += n;
                        e.rows.end += n;
                    }
                }
                if let Some(s) = &mut self.selected
                    && *s >= at
                {
                    *s += n;
                }
            }
            None => {
                let file = self.files.len();
                let start = self.rows.len();
                self.rows
                    .extend(f.lines.into_iter().map(|line| Row { file, line }));
                self.files.push(FileEntry {
                    shown: f.path.clone(),
                    path: f.path,
                    rows: start..self.rows.len(),
                    matches,
                    modified: None,
                });
            }
        }
        self.matches += matches;
        self.generation += 1;
    }

    fn poll_live(&mut self) {
        let mut found = Vec::new();
        if let Some((_, rx)) = &self.live {
            while let Ok(ev) = rx.try_recv() {
                if let SearchEvent::File(f) = ev {
                    found.push(f);
                }
            }
        }
        for f in found {
            self.add_live(f);
        }
    }

    /// The options that decide what a search finds (not the encoding, which
    /// comes from Settings).
    fn search_key(&self) -> SearchOptions {
        SearchOptions {
            encoding: String::new(),
            ..self.opts.clone()
        }
    }

    /// Runs the search by itself once the form has stayed unchanged for a
    /// moment, stopping one that is still running. Remembers the texts in
    /// the history once they have been left alone for a while.
    fn auto_search(&mut self, ctx: &egui::Context) {
        let key = self.search_key();
        if self.started.as_ref() == Some(&key) {
            self.changed_at = None;
            if self.record_at.is_some_and(|t| t.elapsed() >= HISTORY_DELAY) {
                self.history.record(&self.opts);
                self.record_at = None;
            } else if self.record_at.is_some() {
                ctx.request_repaint_after(HISTORY_DELAY);
            }
            return;
        }
        if self.seen.as_ref() != Some(&key) {
            self.seen = Some(key);
            self.changed_at = Some(Instant::now());
        }
        let Some(changed) = self.changed_at else {
            return;
        };
        if changed.elapsed() < LIVE_DELAY {
            ctx.request_repaint_after(LIVE_DELAY);
            return;
        }
        self.changed_at = None;
        self.stop();
        if self.opts.pattern.is_empty() {
            self.follow_files(ctx);
        } else {
            self.start(ctx);
        }
    }

    /// With no search text: follows the files the form picks out, keeping
    /// what is already followed if they are the same files.
    fn follow_files(&mut self, ctx: &egui::Context) {
        self.started = Some(self.search_key());
        self.seen = self.started.clone();
        self.form_error = None;
        self.record_at = Some(Instant::now());
        self.clear_results();
        self.refresh_follow(ctx);
    }

    /// Picks out the files to follow again; new ones are added.
    fn refresh_follow(&mut self, ctx: &egui::Context) {
        let started = Instant::now();
        let pick = crate::follow::pick(&self.opts);
        let quick = started.elapsed() < std::time::Duration::from_millis(100);
        self.follow_note = None;
        match pick {
            crate::follow::Pick::Files(files) if !files.is_empty() => {
                if let Some(f) = &mut self.follow {
                    f.checked = Instant::now();
                    f.recheck = quick;
                    if f.files == files {
                        return;
                    }
                }
                let view = TailView::following(&files, &self.encoding, self.wrap, ctx);
                self.follow = Some(Follow {
                    files,
                    view,
                    checked: Instant::now(),
                    recheck: quick,
                });
                return;
            }
            crate::follow::Pick::Files(_) => {
                self.follow_note = Some("No files here match the file names.".into());
            }
            crate::follow::Pick::Nothing => {
                self.follow_note = Some(
                    "Type text to search for, or pick a file (File…) to follow it as it grows."
                        .into(),
                );
            }
            crate::follow::Pick::TooMany(n) => {
                self.follow_note = Some(format!(
                    "{} files match. Narrow the file names to follow at most {}, \
                     or type text to search them.",
                    fmt_count(n as u64),
                    crate::follow::MAX_FILES
                ));
            }
            crate::follow::Pick::Error(e) => self.form_error = Some(e),
        }
        self.follow = None;
    }

    /// Forgets the last search's results.
    fn clear_results(&mut self) {
        self.files.clear();
        self.rows.clear();
        self.matches = 0;
        self.errors.clear();
        self.file_filter = None;
        self.selected = None;
        self.last = None;
        self.generation += 1;
        self.searched = None;
        self.live = None;
        self.viewer = None;
        self.without = false;
    }

    /// Whether the tab follows files (or would) rather than searching.
    fn following(&self) -> bool {
        self.follow.is_some() || self.follow_note.is_some()
    }

    fn start(&mut self, ctx: &egui::Context) {
        self.started = Some(self.search_key());
        self.seen = self.started.clone();
        self.follow = None;
        self.follow_note = None;
        if let Err(e) = search::validate(&self.opts) {
            self.form_error = Some(e);
            return;
        }
        self.form_error = None;
        self.record_at = Some(Instant::now());
        self.opts.encoding = self.encoding.clone();
        self.files.clear();
        self.rows.clear();
        self.held_bytes = 0;
        self.matches = 0;
        self.errors.clear();
        self.file_filter = None;
        self.selected = None;
        self.last = None;
        self.generation += 1;
        self.without = self.opts.files_without_match;
        self.searched = Some(self.opts.pattern.clone());
        self.live = None;
        self.viewer = None;
        self.view_matcher = search::build_highlighter(&self.opts).ok();

        let (tx, rx) = mpsc::channel();
        let progress = Arc::new(Progress::default());
        let opts = self.opts.clone();
        let p = progress.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || search::run(opts, p, tx, move || ctx.request_repaint()));
        self.running = Some(Running {
            rx,
            progress,
            started: Instant::now(),
        });
    }

    fn stop(&self) {
        if let Some(r) = &self.running {
            r.progress.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let Some(running) = &self.running else { return };
        let mut done = None;
        while let Ok(ev) = running.rx.try_recv() {
            match ev {
                SearchEvent::File(f) => {
                    self.held_bytes += f.lines.iter().map(search::line_cost).sum::<u64>();
                    let file = self.files.len();
                    let start = self.rows.len();
                    let matches = f.lines.iter().filter(|l| !l.context).count();
                    self.matches += matches;
                    self.rows
                        .extend(f.lines.into_iter().map(|line| Row { file, line }));
                    let shown = match &f.member {
                        Some(m) => f.path.join(m),
                        None => f.path.clone(),
                    };
                    self.files.push(FileEntry {
                        path: f.path,
                        shown,
                        rows: start..self.rows.len(),
                        matches,
                        modified: None,
                    });
                }
                SearchEvent::Error { path, message } => self.errors.push((path, message)),
                SearchEvent::Done(summary) => done = Some(summary),
            }
        }
        if let Some(summary) = done {
            let searched = running.progress.files_searched.load(Ordering::Relaxed);
            self.running = None;
            self.last = Some((summary, searched));
            self.sort_by_path();
            self.start_live(ctx);
        } else {
            // Keep the elapsed time and file counter moving.
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    /// Results arrive in whatever order the worker threads finish; once the
    /// search ends, order them by path so the list is stable.
    fn sort_by_path(&mut self) {
        self.generation += 1;
        let mut order: Vec<usize> = (0..self.files.len()).collect();
        order.sort_by(|&a, &b| self.files[a].shown.cmp(&self.files[b].shown));
        let mut old_rows: Vec<Option<Row>> = std::mem::take(&mut self.rows)
            .into_iter()
            .map(Some)
            .collect();
        let old_files = std::mem::take(&mut self.files);
        let mut old_files: Vec<Option<FileEntry>> = old_files.into_iter().map(Some).collect();
        for (new_idx, &old_idx) in order.iter().enumerate() {
            let entry = old_files[old_idx].take().expect("each file once");
            let start = self.rows.len();
            for r in entry.rows.clone() {
                let mut row = old_rows[r].take().expect("each row once");
                row.file = new_idx;
                self.rows.push(row);
            }
            self.files.push(FileEntry {
                path: entry.path,
                shown: entry.shown,
                rows: start..self.rows.len(),
                matches: entry.matches,
                modified: entry.modified,
            });
        }
    }

    /// Rows of the chosen file, or all rows.
    fn file_rows(&self) -> Range<usize> {
        match self.file_filter {
            Some(f) => self.files[f].rows.clone(),
            None => 0..self.rows.len(),
        }
    }

    fn update_file_order(&mut self) {
        let key = (self.file_sort, self.generation, self.files.len());
        if self.file_order_key == Some(key) {
            return;
        }
        if self.file_sort == FileSort::Modified {
            for f in &mut self.files {
                if f.modified.is_none() {
                    f.modified = Some(std::fs::metadata(&f.path).and_then(|m| m.modified()).ok());
                }
            }
        }
        let keys: Vec<_> = self
            .files
            .iter()
            .map(|f| (f.shown.as_path(), f.matches, f.modified.flatten()))
            .collect();
        self.file_order = file_order(&keys, self.file_sort);
        self.file_order_key = Some(key);
    }

    fn refining(&self) -> bool {
        !self.refine.pattern.is_empty()
    }

    /// Brings `shown` up to date with the file chosen, the "Within results"
    /// filter, and rows that arrived since the last frame.
    fn update_shown(&mut self) {
        let key = (self.file_filter, self.refine.clone(), self.generation);
        if self.shown_key.as_ref() != Some(&key) {
            self.shown.clear();
            self.shown_checked = 0;
            self.refine_error = None;
            self.refine_matcher = None;
            if self.refining() {
                match search::build_matcher(&self.refine) {
                    Ok(m) => self.refine_matcher = Some(m),
                    Err(e) => self.refine_error = Some(e),
                }
            }
            self.shown_key = Some(key);
        }
        let range = self.file_rows();
        let from = self.shown_checked.max(range.start);
        let to = self.rows.len().min(range.end);
        let invert = self.refine.invert;
        for i in from..to {
            let keep = self
                .refine_matcher
                .as_ref()
                .is_none_or(|m| is_match(m, &self.rows[i].line.text) != invert);
            if keep {
                self.shown.push(i);
            }
        }
        self.shown_checked = self.rows.len();
    }

    /// Call every frame for every search tab, shown or not.
    pub fn tick(&mut self, ctx: &egui::Context, highlighting: &Highlighting, shown: bool) {
        let before = self.rows.len();
        self.poll(ctx);
        self.poll_live();
        if self
            .new_texts
            .iter()
            .any(|t| highlighting.compiled.alerts_on(t))
        {
            crate::sound::alert();
        }
        self.new_texts.clear();
        if let Some(f) = &mut self.follow {
            f.view.poll(highlighting, shown);
            if f.recheck && f.checked.elapsed() >= FOLLOW_RECHECK {
                // New files in the folder are followed too.
                self.refresh_follow(ctx);
            } else if f.recheck {
                ctx.request_repaint_after(FOLLOW_RECHECK);
            }
        }
        if shown {
            self.unseen = false;
        } else if self.rows.len() > before && self.last.is_some() {
            self.unseen = true;
        }
    }

    /// The tab's label: the text searched for, and how many lines matched.
    pub fn tab_name(&self) -> String {
        if let Some(f) = &self.follow {
            return match f.files.as_slice() {
                [one] => format!(
                    "📄 {}",
                    one.file_name()
                        .map_or_else(|| one.display().to_string(), |n| n.to_string_lossy().into())
                ),
                many => format!("📄 {} files", many.len()),
            };
        }
        let Some(full) = self.searched.as_ref() else {
            return match self.opts.pattern.as_str() {
                "" => "New tab".into(),
                // A restored search that hasn't run yet.
                p => format!("🔍 {}", short(p)),
            };
        };
        let text = short(full);
        if self.running.is_some() {
            format!("🔍 {text} …")
        } else if self.without {
            format!(
                "🔍 {text} ({} files without)",
                fmt_count(self.files.len() as u64)
            )
        } else {
            format!("🔍 {text} ({})", fmt_count(self.matches as u64))
        }
    }

    pub fn tab_hover(&self) -> String {
        if let Some(f) = &self.follow {
            let list: Vec<String> = f.files.iter().map(|p| p.display().to_string()).collect();
            return format!("Following\n{}", list.join("\n"));
        }
        match &self.searched {
            Some(t) => format!("Search for “{t}” in {}", self.opts.folders),
            None => "A search that hasn't run yet".into(),
        }
    }

    /// New matching lines arrived while another tab was shown.
    pub fn has_new_lines(&self) -> bool {
        self.unseen || self.follow.as_ref().is_some_and(|f| f.view.has_unseen())
    }

    /// An alert rule matched a followed file's new line while not shown.
    pub fn has_alert(&self) -> bool {
        self.follow.as_ref().is_some_and(|f| f.view.has_alert())
    }

    /// Whether the tab is in use: it has searched or follows files.
    pub fn has_results(&self) -> bool {
        self.searched.is_some() || self.follow.is_some()
    }

    /// Stops any running search, before the tab is closed.
    pub fn close(&self) {
        self.stop();
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, highlighting: &Highlighting) {
        let ctx = ui.ctx().clone();
        self.update_shown();
        egui::Panel::top("grep_form").show(ui, |ui| self.form_ui(ui));
        if self.following() {
            self.follow_ui(ui, highlighting);
            return;
        }
        self.handle_keys(&ctx);
        egui::Panel::bottom("grep_status").show(ui, |ui| self.status_ui(ui));
        self.viewer_ui(ui);
        egui::Panel::left("grep_files")
            .resizable(true)
            .default_size(260.0)
            .show(ui, |ui| self.files_ui(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            self.toolbar_ui(ui);
            self.update_shown();
            self.table_ui(ui, highlighting);
        });

        if self.show_errors {
            self.errors_window(&ctx);
        }
    }

    /// The followed files, with a tab for each when there are several.
    fn follow_ui(&mut self, ui: &mut egui::Ui, highlighting: &Highlighting) {
        let Some(f) = &mut self.follow else {
            let note = self.follow_note.clone().unwrap_or_default();
            egui::CentralPanel::default().show(ui, |ui| {
                ui.centered_and_justified(|ui| {
                    ui.weak(note);
                });
            });
            return;
        };
        if f.view.tab_count() > 1 {
            egui::Panel::top("follow_tabs").show(ui, |ui| {
                ui.add_space(4.0);
                egui::ScrollArea::horizontal()
                    .id_salt("follow_tabs")
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            f.view.tabs_ui(ui, true);
                        });
                    });
                ui.add_space(2.0);
            });
        }
        f.view.wrap = self.wrap;
        f.view.ui(ui, highlighting);
        self.wrap = f.view.wrap;
        if std::mem::take(&mut f.view.open_highlighting) {
            self.open_highlighting = true;
        }
    }

    /// The file around the selected result, in a pane under the table.
    fn viewer_ui(&mut self, ui: &mut egui::Ui) {
        if !self.show_viewer {
            self.viewer = None;
            return;
        }
        let Some(r) = self.selected.and_then(|i| self.rows.get(i)) else {
            self.viewer = None;
            return;
        };
        let f = &self.files[r.file];
        let source = viewer::source_for(&f.path, &f.shown);
        let line = r.line.line_number;
        let title = format!("{} : line {line}", f.shown.display());
        let reuse = self
            .viewer
            .as_mut()
            .is_some_and(|v| v.retarget(&source, line, title.clone()));
        if !reuse {
            self.viewer = Some(Viewer::new(source, line, title, &self.encoding, ui.ctx()));
        }
        if let Some(v) = &mut self.viewer
            && v.ui(ui, self.view_matcher.as_ref())
        {
            self.show_viewer = false;
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let (up, down, copy) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowDown),
                i.events.iter().any(|e| matches!(e, egui::Event::Copy)),
            )
        });
        if self.shown.is_empty() {
            return;
        }
        if down || up {
            let pos = self
                .selected
                .and_then(|s| self.shown.binary_search(&s).ok());
            let next = match pos {
                None => 0,
                Some(p) if down => (p + 1).min(self.shown.len() - 1),
                Some(p) => p.saturating_sub(1),
            };
            self.selected = Some(self.shown[next]);
            self.scroll_to_selected = true;
        }
        if copy && let Some(s) = self.selected {
            ctx.copy_text(self.rows[s].line.text.clone());
        }
    }

    fn form_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        let running = self.running.is_some();
        let following = self.following();
        let mut submit = false;
        egui::Grid::new("grep_form_grid")
            .num_columns(2)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.label("In folder:");
                ui.horizontal(|ui| {
                    let r = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.opts.folders)
                                .desired_width(ui.available_width() - 560.0)
                                .hint_text("Folder or file; separate several with ;"),
                        )
                        .on_hover_text("One or more folders or files, separated by ;");
                    submit |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if let Some(v) = history_button(ui, "hist_folders", &self.history.folders) {
                        self.opts.folders = v;
                    }
                    let start_dir: Option<PathBuf> =
                        search::split_list(&self.opts.folders).next().map(|p| {
                            let p = Path::new(p);
                            match p.parent() {
                                Some(dir) if p.is_file() => dir.to_path_buf(),
                                _ => p.to_path_buf(),
                            }
                        });
                    let dialog = || match &start_dir {
                        Some(dir) => rfd::FileDialog::new().set_directory(dir),
                        None => rfd::FileDialog::new(),
                    };
                    if ui
                        .button("Folder…")
                        .on_hover_text("Choose a folder to search")
                        .clicked()
                        && let Some(dir) = dialog().pick_folder()
                    {
                        self.opts.folders = dir.display().to_string();
                    }
                    if ui
                        .button("File…")
                        .on_hover_text(
                            "Choose one or more files: the folder and file names are filled \
                             in. With no search text, the files are followed as they grow.",
                        )
                        .clicked()
                        && let Some(paths) = dialog().pick_files()
                    {
                        let picked = crate::follow::options_for(&paths, &self.opts);
                        self.opts.folders = picked.folders;
                        self.opts.include = picked.include;
                        self.opts.subfolders = false;
                    }
                    ui.checkbox(&mut self.opts.subfolders, "Include subfolders");
                    ui.checkbox(&mut self.opts.archives, "Search inside .gz and .zip")
                        .on_hover_text(
                            "Also search compressed files. File name patterns apply to the \
                             files inside them (app.log.gz counts as app.log).",
                        );
                });
                ui.end_row();

                ui.label("File names:");
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 102.0) / 2.0;
                    let r = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.opts.include)
                                .desired_width(w)
                                .hint_text("All files, or e.g. *.log;*.txt"),
                        )
                        .on_hover_text(
                            "Only search files whose names match one of these patterns, \
                             separated by ;. Leave empty to search all files.",
                        );
                    submit |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if let Some(v) = history_button(ui, "hist_include", &self.history.includes) {
                        self.opts.include = v;
                    }
                    ui.label("Exclude:");
                    let r = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.opts.exclude)
                                .desired_width(w)
                                .hint_text("e.g. *.gz;archive"),
                        )
                        .on_hover_text(
                            "Skip files and folders whose names match one of these \
                             patterns, separated by ;.",
                        );
                    submit |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                });
                ui.end_row();

                ui.label("");
                let set = [
                    &self.opts.larger_than,
                    &self.opts.smaller_than,
                    &self.opts.modified_within,
                ]
                .iter()
                .any(|v| !v.trim().is_empty());
                egui::CollapsingHeader::new(if set {
                    "Size and date (in use)"
                } else {
                    "Size and date"
                })
                .id_salt("size_and_date")
                .default_open(set)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                    let field = |ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str, tip: &str| {
                        ui.label(label);
                        let r = ui
                            .add(egui::TextEdit::singleline(value).desired_width(90.0).hint_text(hint))
                            .on_hover_text(tip);
                        r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))
                    };
                    submit |= field(
                        ui,
                        "larger than",
                        &mut self.opts.larger_than,
                        "e.g. 500KB",
                        "Skip files this size or smaller. Units: B, KB, MB, GB (KB if none).",
                    );
                    submit |= field(
                        ui,
                        "smaller than",
                        &mut self.opts.smaller_than,
                        "e.g. 2MB",
                        "Skip files this size or larger. Units: B, KB, MB, GB (KB if none).",
                    );
                    submit |= field(
                        ui,
                        "modified within",
                        &mut self.opts.modified_within,
                        "e.g. 12h",
                        "Skip files not modified within this long. Units: m, h, d, w (days if none).",
                    );
                    });
                });
                ui.end_row();

                ui.label("Search for:");
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.opts.pattern)
                            .desired_width(ui.available_width() - 122.0)
                            .font(egui::TextStyle::Monospace)
                            .hint_text(if self.opts.regex {
                                "Regular expression"
                            } else {
                                "Text"
                            }),
                    );
                    submit |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    if !following
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
                    {
                        r.request_focus();
                    }
                    submit |= ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5));
                    if running && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        self.stop();
                    }
                    if let Some(v) = history_button(ui, "hist_pattern", &self.history.patterns) {
                        self.opts.pattern = v;
                    }
                    if running
                        && ui
                            .add_sized([80.0, 20.0], egui::Button::new("Stop"))
                            .on_hover_text("Stop searching (Esc)")
                            .clicked()
                    {
                        self.stop();
                    }
                });
                ui.end_row();

                ui.label("Only lines:");
                ui.horizontal(|ui| {
                    let w = ((ui.available_width() - 270.0) / 2.0).max(80.0);
                    let mut term = |ui: &mut egui::Ui, text: &mut String, hint: &str, tip: &str| {
                        let r = ui
                            .add(
                                egui::TextEdit::singleline(text)
                                    .desired_width(w)
                                    .font(egui::TextStyle::Monospace)
                                    .hint_text(hint),
                            )
                            .on_hover_text(tip);
                        submit |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    };
                    ui.label("also containing");
                    term(
                        ui,
                        &mut self.opts.also,
                        "Optional second text",
                        "Only show lines that contain this as well (same Regex, Case and \
                         Whole word settings)",
                    );
                    ui.label("and not containing");
                    term(
                        ui,
                        &mut self.opts.not,
                        "Optional text to leave out",
                        "Leave out lines that contain this",
                    );
                });
                ui.end_row();

                ui.label("");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.opts.regex, "Regular expression");
                    ui.checkbox(&mut self.opts.match_case, "Match case");
                    ui.checkbox(&mut self.opts.whole_word, "Whole word");
                    ui.checkbox(&mut self.opts.invert, "Lines not matching")
                        .on_hover_text("List the lines that do not contain the text");
                    ui.separator();
                    ui.label("Context lines:");
                    ui.add_enabled(
                        !self.opts.files_without_match,
                        egui::DragValue::new(&mut self.opts.context_lines).range(0..=20),
                    )
                    .on_hover_text("Also show this many lines before and after each match");
                    ui.separator();
                    ui.checkbox(&mut self.opts.files_without_match, "List files without a match")
                        .on_hover_text(
                            "Instead of matching lines, list the text files that don't \
                             contain the text at all",
                        );
                    ui.separator();
                    self.saved_menu(ui);
                });
                ui.end_row();
            });
        if let Some(err) = &self.form_error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        ui.add_space(4.0);
        if submit {
            self.stop();
            if self.opts.pattern.is_empty() {
                self.follow_files(ui.ctx());
            } else {
                self.start(ui.ctx());
            }
            self.history.record(&self.opts);
            self.record_at = None;
        } else {
            self.auto_search(ui.ctx());
        }
    }

    fn saved_menu(&mut self, ui: &mut egui::Ui) {
        // Stay open while typing a name; close on a click outside or a load.
        let config = egui::containers::menu::MenuConfig::new()
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
        let (response, _) = egui::containers::menu::MenuButton::new("Saved searches")
            .config(config)
            .ui(ui, |ui| {
                ui.set_min_width(280.0);
                ui.horizontal(|ui| {
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.save_name)
                            .desired_width(180.0)
                            .hint_text("Name"),
                    );
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let can_save = !self.save_name.trim().is_empty();
                    if ui
                        .add_enabled(can_save, egui::Button::new("Save"))
                        .on_hover_text("Save the search text, folders, file names and options")
                        .clicked()
                        || (enter && can_save)
                    {
                        save_search(&mut self.saved, &self.save_name, &self.opts);
                        self.save_name.clear();
                    }
                });
                if self.saved.is_empty() {
                    ui.weak("No saved searches yet.");
                    return;
                }
                ui.separator();
                let mut load = None;
                let mut delete = None;
                for (i, s) in self.saved.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui
                            .add(egui::Button::new("×").small().frame(false))
                            .on_hover_text("Delete")
                            .clicked()
                        {
                            delete = Some(i);
                        }
                        let tip = format!(
                            "{}\nin {}{}",
                            s.opts.pattern,
                            s.opts.folders,
                            if s.opts.include.is_empty() {
                                String::new()
                            } else {
                                format!("\nfiles {}", s.opts.include)
                            }
                        );
                        if ui
                            .add(egui::Button::new(&s.name).frame(false))
                            .on_hover_text(tip)
                            .clicked()
                        {
                            load = Some(i);
                        }
                    });
                }
                if let Some(i) = load {
                    self.opts = self.saved[i].opts.clone();
                    self.save_name = self.saved[i].name.clone();
                    ui.close();
                }
                if let Some(i) = delete {
                    self.saved.remove(i);
                }
            });
        response.on_hover_text("Save this search, or fill the form from a saved one");
    }

    fn status_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let lines = self.matches;
            let files = self.files.len();
            if self.without {
                let searched = match (&self.running, &self.last) {
                    (Some(r), _) => r.progress.files_searched.load(Ordering::Relaxed),
                    (None, Some((_, n))) => *n,
                    (None, None) => 0,
                };
                if self.running.is_some() {
                    ui.spinner();
                }
                let mut text = format!(
                    "{} files without a match ({} files searched)",
                    fmt_count(files as u64),
                    fmt_count(searched)
                );
                if let Some((summary, _)) = &self.last {
                    text.push_str(&format!(" in {:.2} s", summary.elapsed.as_secs_f32()));
                    if summary.cancelled {
                        text.push_str(" (stopped)");
                    }
                }
                ui.label(text);
            } else if let Some(r) = &self.running {
                ui.spinner();
                ui.label(format!(
                    "Searching… {} files searched, {} matching lines in {} files, {:.1} s",
                    fmt_count(r.progress.files_searched.load(Ordering::Relaxed)),
                    fmt_count(lines as u64),
                    fmt_count(files as u64),
                    r.started.elapsed().as_secs_f32()
                ));
            } else if let Some((summary, searched)) = &self.last {
                let mut text = format!(
                    "{} matching lines in {} files ({} files searched) in {:.2} s",
                    fmt_count(lines as u64),
                    fmt_count(files as u64),
                    fmt_count(*searched),
                    summary.elapsed.as_secs_f32()
                );
                if summary.cancelled {
                    text.push_str(" (stopped)");
                }
                ui.label(text);
                if self.live.is_some() {
                    ui.separator();
                    ui.weak("adding new lines as files grow");
                }
                if self.refining() || self.file_filter.is_some() {
                    ui.separator();
                    ui.label(format!("{} shown", plural(self.shown.len(), "line")));
                }
                if summary.hit_line_limit {
                    ui.colored_label(
                        ui.visuals().warn_fg_color,
                        format!(
                            "Stopped at {} lines to save memory; narrow the search to see the rest.",
                            fmt_count(self.rows.len() as u64)
                        ),
                    );
                }
            } else {
                ui.label("Ready");
            }
            if !self.errors.is_empty() {
                let label = format!("{} could not be read", plural(self.errors.len(), "file"));
                if ui.link(label).clicked() {
                    self.show_errors = true;
                }
            }
        });
    }

    fn files_ui(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.strong("Files");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::ComboBox::from_id_salt("file_sort")
                    .selected_text(self.file_sort.label())
                    .show_ui(ui, |ui| {
                        for s in [FileSort::Name, FileSort::Matches, FileSort::Modified] {
                            ui.selectable_value(&mut self.file_sort, s, s.label());
                        }
                    })
                    .response
                    .on_hover_text("Order of the file list");
            });
        });
        ui.separator();
        self.update_file_order();
        let roots: Vec<PathBuf> = search::split_list(&self.opts.folders)
            .map(PathBuf::from)
            .collect();
        let all_label = if self.without {
            format!("All files ({})", fmt_count(self.files.len() as u64))
        } else {
            format!("All files ({})", fmt_count(self.matches as u64))
        };
        let r = ui.selectable_label(self.file_filter.is_none(), all_label);
        if r.clicked() {
            self.file_filter = None;
        }
        if !self.files.is_empty() {
            r.context_menu(|ui| self.file_list_menu(ui));
        }
        let row_height = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(
            ui,
            row_height,
            self.files.len(),
            |ui, range| {
                for i in range {
                    let i = self.file_order[i];
                    let f = &self.files[i];
                    let text = if self.without {
                        display_path(&f.shown, &roots)
                    } else {
                        format!("{} ({})", display_path(&f.shown, &roots), f.matches)
                    };
                    let r = ui
                        .add(egui::Button::selectable(self.file_filter == Some(i), text).truncate())
                        .on_hover_text(f.shown.display().to_string());
                    if r.clicked() {
                        self.file_filter = Some(i);
                    }
                    r.context_menu(|ui| {
                        if followable(&f.path, &f.shown) && follow_button(ui) {
                            self.follow_request = Some(f.path.clone());
                        }
                        file_menu(ui, &f.path, None);
                    });
                }
            },
        );
    }

    fn toolbar_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let has_lines = !self.shown.is_empty();
            let can_export = (has_lines || !self.files.is_empty()) && self.running.is_none();
            ui.add_enabled_ui(can_export, |ui| {
                ui.menu_button("Export", |ui| {
                    let mut chosen = None;
                    let line_button = |ui: &mut egui::Ui, label: &str| {
                        ui.add_enabled(has_lines, egui::Button::new(label))
                            .clicked()
                    };
                    if line_button(ui, "Save as text (file:line:text)…") {
                        chosen = Some(export::Format::Text);
                    }
                    if line_button(ui, "Save as CSV…") {
                        chosen = Some(export::Format::Csv);
                    }
                    if line_button(ui, "Save matching lines only…") {
                        chosen = Some(export::Format::LinesOnly);
                    }
                    ui.separator();
                    if line_button(ui, "Copy to clipboard (file:line:text)") {
                        let mut out = Vec::new();
                        let _ = export::write(&mut out, export::Format::Text, self.export_rows());
                        ui.ctx()
                            .copy_text(String::from_utf8_lossy(&out).into_owned());
                    }
                    ui.separator();
                    self.file_list_menu(ui);
                    if let Some(format) = chosen {
                        self.export_to_file(format);
                    }
                })
                .response
                .on_hover_text("Export the lines shown in the table");
            });
            ui.checkbox(&mut self.wrap, "Wrap")
                .on_hover_text("Wrap long lines instead of cutting them off");
            ui.checkbox(&mut self.show_viewer, "Show file")
                .on_hover_text("Show the file around the selected line under the results");
            if ui
                .button("Highlighting…")
                .on_hover_text("Colour lines that match a text, and beep for some")
                .clicked()
            {
                self.open_highlighting = true;
            }
            if ui
                .checkbox(&mut self.live_on, "Live")
                .on_hover_text(
                    "Keep adding lines that match as files grow, and search new files \
                     that appear in the folder",
                )
                .changed()
            {
                if self.live_on {
                    self.start_live(ui.ctx());
                } else {
                    self.live = None;
                }
            }
            ui.separator();
            ui.label("Within results:");
            let mut edit = egui::TextEdit::singleline(&mut self.refine.pattern)
                .desired_width(130.0)
                .font(egui::TextStyle::Monospace)
                .hint_text("Only lines with…");
            if self.refine_error.is_some() {
                edit = edit.text_color(ui.visuals().error_fg_color);
            }
            let r = ui.add(edit).on_hover_text(
                "Narrow the table without searching again. Export uses what is shown.",
            );
            if let Some(e) = &self.refine_error {
                r.on_hover_text(e);
            }
            ui.checkbox(&mut self.refine.regex, "Regex");
            ui.checkbox(&mut self.refine.match_case, "Case");
            ui.checkbox(&mut self.refine.invert, "Not matching")
                .on_hover_text("Show the lines that do not match instead");
            match &self.export_status {
                Some(Ok(msg)) => {
                    ui.weak(msg);
                }
                Some(Err(msg)) => {
                    ui.colored_label(ui.visuals().error_fg_color, msg);
                }
                None => {}
            }
        });
        ui.add_space(2.0);
    }

    /// The paths of the files with matches, one per line.
    fn file_list(&self) -> String {
        let mut out = String::new();
        for f in &self.files {
            out.push_str(&f.shown.display().to_string());
            out.push('\n');
        }
        out
    }

    fn file_list_menu(&mut self, ui: &mut egui::Ui) {
        if ui.button("Copy list of files").clicked() {
            ui.ctx().copy_text(self.file_list());
        }
        if ui.button("Save list of files…").clicked()
            && let Some(path) = rfd::FileDialog::new()
                .set_file_name("files.txt")
                .add_filter("Text", &["txt"])
                .save_file()
        {
            self.export_status = Some(match std::fs::write(&path, self.file_list()) {
                Ok(()) => Ok(format!(
                    "Saved {} to {}",
                    plural(self.files.len(), "file name"),
                    path.display()
                )),
                Err(e) => Err(format!("Could not save {}: {e}", path.display())),
            });
        }
    }

    fn export_rows(&self) -> impl Iterator<Item = (&Path, u64, &str, bool)> {
        self.shown.iter().map(|&i| {
            let r = &self.rows[i];
            (
                self.files[r.file].shown.as_path(),
                r.line.line_number,
                r.line.text.as_str(),
                r.line.context,
            )
        })
    }

    fn export_to_file(&mut self, format: export::Format) {
        let (name, ext, label) = match format {
            export::Format::Csv => ("results.csv", "csv", "CSV"),
            _ => ("results.txt", "txt", "Text"),
        };
        let Some(path) = rfd::FileDialog::new()
            .set_file_name(name)
            .add_filter(label, &[ext])
            .save_file()
        else {
            return;
        };
        let result = std::fs::File::create(&path).and_then(|f| {
            let mut out = std::io::BufWriter::new(f);
            export::write(&mut out, format, self.export_rows())
        });
        let count = self.shown.len();
        self.export_status = Some(match result {
            Ok(()) => Ok(format!(
                "Saved {} to {}",
                plural(count, "line"),
                path.display()
            )),
            Err(e) => Err(format!("Could not save {}: {e}", path.display())),
        });
    }

    fn table_ui(&mut self, ui: &mut egui::Ui, highlighting: &Highlighting) {
        if self.shown.is_empty() {
            ui.centered_and_justified(|ui| {
                let msg = if self.refining() && !self.file_rows().is_empty() {
                    if self.refine_error.is_some() {
                        "The Within results pattern is not valid"
                    } else {
                        "No results match Within results"
                    }
                } else if self.without && !self.files.is_empty() {
                    "These files don't contain the text. They are listed on the left; use \
                     Export to copy or save the list."
                } else if self.without && self.last.is_some() {
                    "Every file searched contains the text"
                } else if self.running.is_some() {
                    "Searching…"
                } else if self.last.is_some() {
                    "No matches"
                } else {
                    ""
                };
                ui.weak(msg);
            });
            return;
        }

        let mono = egui::TextStyle::Monospace.resolve(ui.style());
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace) + 4.0;
        let highlight_bg = MATCH_BG;
        let text_color = ui.visuals().text_color();
        let weak_color = ui.visuals().weak_text_color();
        let selected_color = ui.visuals().selection.stroke.color;

        let wrap = self.wrap;
        let line_height = ui.text_style_height(&egui::TextStyle::Monospace);
        let columns = self.wrap_state.columns(ui);
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(if wrap {
                egui::Align::Min
            } else {
                egui::Align::Center
            }))
            .column(Column::initial(180.0).at_least(60.0).clip(true))
            .column(Column::initial(70.0).at_least(40.0))
            .column(Column::remainder().clip(true));
        if self.scroll_to_selected
            && let Some(s) = self.selected
        {
            if let Ok(p) = self.shown.binary_search(&s) {
                table = table.scroll_to_row(p, None);
            }
            self.scroll_to_selected = false;
        }

        let mut clicked = None;
        let mut follow = None;
        table
            .header(20.0, |mut header| {
                header.col(|ui| {
                    ui.strong("File");
                });
                header.col(|ui| {
                    ui.strong("Line");
                });
                header.col(|ui| {
                    ui.strong("Text");
                });
            })
            .body(|body| {
                let rows = &self.rows;
                let heights = self.shown.iter().map(|&i| {
                    if wrap {
                        crate::wrap::lines_for(&rows[i].line.text, columns) as f32 * line_height
                            + 4.0
                    } else {
                        row_height
                    }
                });
                let wrap_state = &mut self.wrap_state;
                body.heterogeneous_rows(heights, |mut row| {
                    let idx = self.shown[row.index()];
                    let r = &self.rows[idx];
                    let path = &self.files[r.file].path;
                    let shown = &self.files[r.file].shown;
                    let selected = self.selected == Some(idx);
                    row.set_selected(selected);
                    let style = if selected {
                        None
                    } else {
                        highlighting.compiled.style_for(&r.line.text)
                    };
                    let text_color = if selected {
                        selected_color
                    } else if r.line.context && style.is_none() {
                        weak_color
                    } else {
                        style.map_or(text_color, |s| s.text)
                    };
                    row.col(|ui| {
                        paint_style(ui, style);
                        let name = shown.file_name().unwrap_or(shown.as_os_str());
                        ui.label(RichText::new(name.to_string_lossy()).color(text_color))
                            .on_hover_text(shown.display().to_string());
                    });
                    row.col(|ui| {
                        paint_style(ui, style);
                        ui.with_layout(
                            egui::Layout::right_to_left(if wrap {
                                egui::Align::Min
                            } else {
                                egui::Align::Center
                            }),
                            |ui| {
                                ui.label(
                                    RichText::new(r.line.line_number.to_string()).color(text_color),
                                );
                            },
                        );
                    });
                    row.col(|ui| {
                        paint_style(ui, style);
                        let mut job = highlighted(&r.line, mono.clone(), text_color, highlight_bg);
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
                        clicked = Some(idx);
                    }
                    if resp.double_clicked() && shown == path {
                        system::open_at_line(&resp.ctx, path, r.line.line_number);
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Copy line").clicked() {
                            ui.ctx().copy_text(r.line.text.clone());
                        }
                        if followable(path, shown) && follow_button(ui) {
                            follow = Some(path.clone());
                        }
                        // Lines inside archives can't be opened at a line.
                        let line = (shown == path).then_some(r.line.line_number);
                        file_menu(ui, path, line);
                    });
                });
            });
        if let Some(c) = clicked {
            self.selected = Some(c);
        }
        if follow.is_some() {
            self.follow_request = follow;
        }
    }

    fn errors_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_errors;
        egui::Window::new("Files that could not be read")
            .open(&mut open)
            .default_size([600.0, 300.0])
            .show(ctx, |ui| {
                egui::ScrollArea::both().show(ui, |ui| {
                    for (path, msg) in &self.errors {
                        if path.as_os_str().is_empty() {
                            ui.label(msg);
                        } else {
                            ui.label(format!("{}: {msg}", path.display()));
                        }
                    }
                });
            });
        self.show_errors = open;
    }
}

/// Fills the cell behind a highlighted line.
fn paint_style(ui: &egui::Ui, style: Option<Style>) {
    if let Some(s) = style {
        ui.painter().rect_filled(
            ui.max_rect().expand2(egui::vec2(4.0, 2.0)),
            0.0,
            s.background,
        );
    }
}

/// The first 24 characters of a tab's search text.
fn short(text: &str) -> String {
    let mut out: String = text.chars().take(24).collect();
    if text.chars().count() > 24 {
        out.push('…');
    }
    out
}

/// Whether a result's file can be followed: not compressed.
fn followable(path: &Path, shown: &Path) -> bool {
    path == shown
        && !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gz") || e.eq_ignore_ascii_case("zip"))
}

fn follow_button(ui: &mut egui::Ui) -> bool {
    ui.button("Follow file")
        .on_hover_text("Open this file in its own tab to watch new lines arrive")
        .clicked()
}

pub fn file_menu(ui: &mut egui::Ui, path: &Path, line: Option<u64>) {
    if ui.button("Copy file path").clicked() {
        ui.ctx().copy_text(path.display().to_string());
    }
    if let Some(line) = line
        && system::editor_configured()
        && ui
            .button(format!("Open in editor at line {line}"))
            .clicked()
    {
        system::open_at_line(ui.ctx(), path, line);
    }
    if ui.button("Open file").clicked() {
        system::open(path);
    }
    if ui.button("Show in folder").clicked() {
        system::reveal(path);
    }
}

fn highlighted(
    line: &LineMatch,
    font: egui::FontId,
    color: Color32,
    highlight_bg: Color32,
) -> LayoutJob {
    highlight_job(&line.text, &line.ranges, font, color, highlight_bg)
}

/// Lays out `text` with the byte `ranges` shown as highlighted matches.
pub fn highlight_job(
    text: &str,
    ranges: &[(usize, usize)],
    font: egui::FontId,
    color: Color32,
    highlight_bg: Color32,
) -> LayoutJob {
    let plain = TextFormat {
        font_id: font.clone(),
        color,
        ..Default::default()
    };
    let hit = TextFormat {
        font_id: font,
        color: Color32::BLACK,
        background: highlight_bg,
        ..Default::default()
    };
    let mut job = LayoutJob::default();
    let mut pos = 0;
    for &(start, end) in ranges {
        if start < pos || end > text.len() {
            continue;
        }
        job.append(&text[pos..start], 0.0, plain.clone());
        job.append(&text[start..end], 0.0, hit.clone());
        pos = end;
    }
    job.append(&text[pos..], 0.0, plain);
    job
}

/// A resizable pane under the results that shows the whole selected line,
/// wrapped, so long lines can be read and part of them copied.
pub fn line_detail(
    ui: &mut egui::Ui,
    id: &str,
    title: &str,
    text: &str,
    ranges: &[(usize, usize)],
) {
    egui::Panel::bottom(id)
        .resizable(true)
        .default_size(90.0)
        .min_size(50.0)
        .show(ui, |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.weak(title);
                if ui.small_button("Copy").clicked() {
                    ui.ctx().copy_text(text.to_owned());
                }
            });
            egui::ScrollArea::vertical()
                .auto_shrink(false)
                .show(ui, |ui| {
                    let font = egui::TextStyle::Monospace.resolve(ui.style());
                    let mut job =
                        highlight_job(text, ranges, font, ui.visuals().text_color(), MATCH_BG);
                    job.wrap.max_width = ui.available_width();
                    ui.add(egui::Label::new(job).wrap().selectable(true));
                });
        });
}

/// Background colour of highlighted matches.
pub const MATCH_BG: Color32 = Color32::from_rgb(255, 220, 80);

/// The path relative to whichever search root contains it.
fn display_path(path: &Path, roots: &[PathBuf]) -> String {
    for root in roots {
        if let Ok(rel) = path.strip_prefix(root)
            && !rel.as_os_str().is_empty()
        {
            return rel.display().to_string();
        }
    }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{} {word}s", fmt_count(n as u64))
    }
}

pub fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_files_can_be_followed() {
        let p = Path::new("/logs/app.log");
        assert!(followable(p, p));
        let gz = Path::new("/logs/app.log.GZ");
        assert!(!followable(gz, gz));
        let zip = Path::new("/logs/old.zip");
        assert!(!followable(zip, &zip.join("app.log")));
    }

    #[test]
    fn counts_get_separators() {
        assert_eq!(fmt_count(0), "0");
        assert_eq!(fmt_count(999), "999");
        assert_eq!(fmt_count(1000), "1,000");
        assert_eq!(fmt_count(1234567), "1,234,567");
    }

    #[test]
    fn paths_are_shown_relative_to_their_root() {
        let roots = vec![PathBuf::from("/var/log")];
        assert_eq!(
            display_path(Path::new("/var/log/app/x.log"), &roots),
            Path::new("app/x.log").display().to_string()
        );
        assert_eq!(display_path(Path::new("/tmp/y.log"), &roots), "y.log");
    }

    #[test]
    fn highlight_splits_text_at_matches() {
        let line = LineMatch {
            line_number: 1,
            text: "an error and an error".into(),
            ranges: vec![(3, 8), (16, 21)],
            context: false,
        };
        let job = highlighted(
            &line,
            egui::FontId::monospace(12.0),
            Color32::WHITE,
            Color32::YELLOW,
        );
        let parts: Vec<_> = job
            .sections
            .iter()
            .map(|s| &job.text[s.byte_range.start.0..s.byte_range.end.0])
            .collect();
        assert_eq!(parts, ["an ", "error", " and an ", "error", ""]);
    }
}

#[cfg(test)]
mod saved_tests {
    use super::*;

    #[test]
    fn saving_replaces_same_name_and_sorts() {
        let mut saved = Vec::new();
        let opts = |p: &str| SearchOptions {
            pattern: p.into(),
            ..Default::default()
        };
        save_search(&mut saved, "Errors", &opts("ERROR"));
        save_search(&mut saved, "  apache ", &opts("GET"));
        save_search(&mut saved, "errors", &opts("ERROR|FATAL"));
        save_search(&mut saved, "   ", &opts("x"));
        let names: Vec<_> = saved.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["apache", "errors"]);
        assert_eq!(saved[1].opts.pattern, "ERROR|FATAL");
    }
}

#[cfg(test)]
mod sort_tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn file_list_orders() {
        let t = |s| Some(SystemTime::UNIX_EPOCH + Duration::from_secs(s));
        let files = [
            (Path::new("b.log"), 5, t(100)),
            (Path::new("a.log"), 5, t(300)),
            (Path::new("c.log"), 9, None),
        ];
        assert_eq!(file_order(&files, FileSort::Name), [1, 0, 2]);
        assert_eq!(file_order(&files, FileSort::Matches), [2, 1, 0]);
        assert_eq!(file_order(&files, FileSort::Modified), [1, 0, 2]);
    }
}
