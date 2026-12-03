//! The search engine behind the Grep view. It knows nothing about the UI:
//! it walks the folders, searches each file on a worker thread pool, and
//! reports results over a channel.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkMatch};
use ignore::{WalkBuilder, WalkState};

/// Stop collecting once this many matching lines are held, to keep memory
/// bounded when a pattern matches nearly everything.
pub const MAX_LINES: u64 = 1_000_000;

/// Stop collecting once the lines held use about this much memory, so long
/// lines can't use up the machine's memory either.
pub const MAX_BYTES: u64 = 256 * 1024 * 1024;

/// Rough memory a held line uses: its text, match ranges and bookkeeping.
pub fn line_cost(l: &LineMatch) -> u64 {
    (l.text.len() + l.ranges.len() * 16 + 64) as u64
}

/// Regex programs bigger than this are refused, so a pattern can't use up memory.
const REGEX_SIZE_LIMIT: usize = 10 * 1024 * 1024;

/// Memory each regex may use for its match cache.
const REGEX_CACHE_LIMIT: usize = 16 * 1024 * 1024;

/// Threads one search uses: half the processors, so the machine's own
/// services keep the rest.
fn search_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 8))
}

/// Most memory one file's search may use for its buffer (the longest line).
const SEARCH_HEAP_LIMIT: usize = 64 * 1024 * 1024;

/// Lines longer than this are cut when stored for display.
const MAX_LINE_BYTES: usize = 4096;

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SearchOptions {
    /// One or more folders or files, separated by `;`.
    pub folders: String,
    /// File name patterns to include, such as `*.log;*.txt`. Empty means all files.
    pub include: String,
    /// File or folder name patterns to skip, such as `*.gz;node_modules`.
    pub exclude: String,
    pub pattern: String,
    /// Matching lines must also contain this. Empty means no condition.
    pub also: String,
    /// Matching lines must not contain this. Empty means no condition.
    pub not: String,
    pub regex: bool,
    pub match_case: bool,
    pub whole_word: bool,
    /// Report the lines that do not match.
    pub invert: bool,
    pub subfolders: bool,
    /// Only files larger than this, such as `500KB` or `2MB`. Empty means no limit.
    pub larger_than: String,
    /// Only files smaller than this.
    pub smaller_than: String,
    /// Only files modified within this long, such as `30m`, `12h` or `7d`.
    pub modified_within: String,
    /// Lines to show before and after each match.
    pub context_lines: u8,
    /// Also search inside .gz and .zip files.
    pub archives: bool,
    /// List the (text) files that contain no match, instead of matching lines.
    pub files_without_match: bool,
    /// Encoding label for files without a byte-order mark; empty means UTF-8.
    #[serde(skip)]
    pub encoding: String,
}

/// Limits on file size and age, parsed from `SearchOptions`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileLimits {
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub max_age: Option<Duration>,
}

impl FileLimits {
    pub fn from_options(opts: &SearchOptions) -> Result<Self, String> {
        Ok(Self {
            min_size: parse_size(&opts.larger_than).map_err(|e| format!("Larger than: {e}"))?,
            max_size: parse_size(&opts.smaller_than).map_err(|e| format!("Smaller than: {e}"))?,
            max_age: parse_age(&opts.modified_within)
                .map_err(|e| format!("Modified within: {e}"))?,
        })
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub(crate) fn allows(&self, meta: &std::fs::Metadata, now: SystemTime) -> bool {
        let len = meta.len();
        if self.min_size.is_some_and(|m| len <= m) || self.max_size.is_some_and(|m| len >= m) {
            return false;
        }
        if let Some(age) = self.max_age {
            let Ok(modified) = meta.modified() else {
                return false;
            };
            // Files dated in the future count as new.
            if now.duration_since(modified).is_ok_and(|d| d > age) {
                return false;
            }
        }
        true
    }
}

/// Parses sizes like `500`, `500KB`, `2 MB` or `1.5GB`. A bare number is KB.
pub fn parse_size(s: &str) -> Result<Option<u64>, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let num: f64 = num
        .parse()
        .map_err(|_| format!("'{s}' is not a size like 500KB or 2MB"))?;
    let mult: u64 = match unit.trim().to_ascii_lowercase().as_str() {
        "" | "k" | "kb" => 1024,
        "b" | "bytes" => 1,
        "m" | "mb" => 1024 * 1024,
        "g" | "gb" => 1024 * 1024 * 1024,
        _ => return Err(format!("'{s}' is not a size like 500KB or 2MB")),
    };
    Ok(Some((num * mult as f64) as u64))
}

/// Parses ages like `30m`, `12h`, `7d` or `2w`. A bare number is days.
pub fn parse_age(s: &str) -> Result<Option<Duration>, String> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(None);
    }
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let num: f64 = num
        .parse()
        .map_err(|_| format!("'{s}' is not a time like 30m, 12h or 7d"))?;
    let secs: f64 = match unit.trim().to_ascii_lowercase().as_str() {
        "s" | "sec" | "secs" | "seconds" => 1.0,
        "m" | "min" | "mins" | "minutes" => 60.0,
        "h" | "hr" | "hrs" | "hours" => 3600.0,
        "" | "d" | "day" | "days" => 86400.0,
        "w" | "wk" | "weeks" => 7.0 * 86400.0,
        _ => return Err(format!("'{s}' is not a time like 30m, 12h or 7d")),
    };
    Ok(Some(Duration::from_secs_f64(num * secs)))
}

/// A line that matched, with the byte ranges of the matches inside it.
#[derive(Clone, Debug, PartialEq)]
pub struct LineMatch {
    pub line_number: u64,
    pub text: String,
    pub ranges: Vec<(usize, usize)>,
    /// A line shown around a match, not a match itself.
    pub context: bool,
}

/// What a `Collector` needs from the search as a whole.
struct CollectCtx<'a> {
    matcher: &'a RegexMatcher,
    invert: bool,
    lines_held: &'a AtomicU64,
    bytes_held: &'a AtomicU64,
    hit_limit: &'a AtomicBool,
    cancel: &'a AtomicBool,
    /// Only find out whether a file matches at all.
    first_only: bool,
}

/// What searching one file found.
struct Collected {
    lines: Vec<LineMatch>,
    /// At least one match (also set in `first_only` mode, where `lines` stays empty).
    found: bool,
    /// The file looked binary, so the search stopped.
    binary: bool,
}

impl<'a> CollectCtx<'a> {
    /// Runs `search` with a fresh collector and returns what it found.
    fn collect(
        &self,
        search: impl FnOnce(&mut Collector<'a>) -> std::io::Result<()>,
    ) -> std::io::Result<Collected> {
        let mut c = Collector {
            matcher: self.matcher,
            invert: self.invert,
            lines: Vec::new(),
            lines_held: self.lines_held,
            bytes_held: self.bytes_held,
            hit_limit: self.hit_limit,
            cancel: self.cancel,
            first_only: self.first_only,
            found: false,
            binary: false,
        };
        search(&mut c)?;
        Ok(Collected {
            lines: c.lines,
            found: c.found,
            binary: c.binary,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Archive {
    Gz,
    Zip,
}

pub(crate) fn is_archive(name: &std::ffi::OsStr) -> bool {
    archive_kind(name).is_some()
}

fn archive_kind(name: &std::ffi::OsStr) -> Option<Archive> {
    let name = name.to_string_lossy().to_ascii_lowercase();
    if name.ends_with(".gz") {
        Some(Archive::Gz)
    } else if name.ends_with(".zip") {
        Some(Archive::Zip)
    } else {
        None
    }
}

/// Collects matching and context lines for one file.
struct Collector<'a> {
    matcher: &'a RegexMatcher,
    invert: bool,
    lines: Vec<LineMatch>,
    lines_held: &'a AtomicU64,
    bytes_held: &'a AtomicU64,
    hit_limit: &'a AtomicBool,
    cancel: &'a AtomicBool,
    first_only: bool,
    found: bool,
    binary: bool,
}

impl Collector<'_> {
    fn push(&mut self, line_number: Option<u64>, bytes: &[u8], context: bool) -> bool {
        let text = String::from_utf8_lossy(bytes);
        let text = truncate(text.trim_end_matches(['\n', '\r']), MAX_LINE_BYTES);
        // Context lines next to inverted matches are the lines that match.
        let ranges = if self.invert == context {
            match_ranges(self.matcher, text)
        } else {
            Vec::new()
        };
        let line = LineMatch {
            line_number: line_number.unwrap_or(0),
            text: text.to_owned(),
            ranges,
            context,
        };
        let cost = line_cost(&line);
        self.lines.push(line);
        let bytes = self.bytes_held.fetch_add(cost, Ordering::Relaxed) + cost;
        if self.lines_held.fetch_add(1, Ordering::Relaxed) + 1 >= MAX_LINES || bytes >= MAX_BYTES {
            self.hit_limit.store(true, Ordering::Relaxed);
            return false;
        }
        !self.cancel.load(Ordering::Relaxed)
    }
}

impl Sink for Collector<'_> {
    type Error = std::io::Error;

    fn matched(&mut self, _: &Searcher, m: &SinkMatch<'_>) -> Result<bool, Self::Error> {
        self.found = true;
        if self.first_only {
            return Ok(false);
        }
        Ok(self.push(m.line_number(), m.bytes(), false))
    }

    fn binary_data(&mut self, _: &Searcher, _: u64) -> Result<bool, Self::Error> {
        self.binary = true;
        Ok(false)
    }

    fn context(&mut self, _: &Searcher, c: &SinkContext<'_>) -> Result<bool, Self::Error> {
        Ok(self.push(c.line_number(), c.bytes(), true))
    }
}

#[derive(Debug)]
pub struct FileResult {
    pub path: PathBuf,
    /// The file inside `path` when `path` is a .zip archive.
    pub member: Option<String>,
    pub lines: Vec<LineMatch>,
}

#[derive(Debug)]
pub enum SearchEvent {
    File(FileResult),
    Error { path: PathBuf, message: String },
    Done(SearchSummary),
}

#[derive(Clone, Debug, Default)]
pub struct SearchSummary {
    pub elapsed: Duration,
    pub cancelled: bool,
    pub hit_line_limit: bool,
}

/// Shared counters the UI can read while a search runs.
#[derive(Default)]
pub struct Progress {
    pub files_searched: AtomicU64,
    pub cancel: AtomicBool,
}

pub fn split_list(s: &str) -> impl Iterator<Item = &str> {
    s.split(';').map(str::trim).filter(|p| !p.is_empty())
}

pub(crate) fn build_globs(list: &str) -> Result<Option<GlobSet>, String> {
    let mut builder = GlobSetBuilder::new();
    let mut any = false;
    for pat in split_list(list) {
        let glob = GlobBuilder::new(pat)
            .case_insensitive(true)
            .literal_separator(true)
            .build()
            .map_err(|e| format!("Bad file pattern '{pat}': {e}"))?;
        builder.add(glob);
        any = true;
    }
    if !any {
        return Ok(None);
    }
    builder.build().map(Some).map_err(|e| e.to_string())
}

pub fn build_matcher(opts: &SearchOptions) -> Result<RegexMatcher, String> {
    RegexMatcherBuilder::new()
        .fixed_strings(!opts.regex)
        .case_insensitive(!opts.match_case)
        .word(opts.whole_word)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_CACHE_LIMIT)
        .build(&opts.pattern)
        .map_err(|e| e.to_string())
}

/// A matcher for one extra term, with the same settings as the main one.
fn build_term(opts: &SearchOptions, term: &str) -> Result<Option<RegexMatcher>, String> {
    if term.is_empty() {
        return Ok(None);
    }
    build_matcher(&SearchOptions {
        pattern: term.to_owned(),
        ..opts.clone()
    })
    .map(Some)
}

/// The matcher a search runs: the main text, on lines that also contain
/// `also` and don't contain `not`.
pub fn build_line_matcher(opts: &SearchOptions) -> Result<LineMatcher, String> {
    Ok(LineMatcher {
        main: build_matcher(opts)?,
        also: build_term(opts, &opts.also).map_err(|e| format!("Also contains: {e}"))?,
        not: build_term(opts, &opts.not).map_err(|e| format!("But not: {e}"))?,
    })
}

/// Highlights the main text and the `also` text.
pub fn build_highlighter(opts: &SearchOptions) -> Result<RegexMatcher, String> {
    if opts.also.is_empty() {
        return build_matcher(opts);
    }
    RegexMatcherBuilder::new()
        .fixed_strings(!opts.regex)
        .case_insensitive(!opts.match_case)
        .word(opts.whole_word)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_CACHE_LIMIT)
        .build_many(&[&opts.pattern, &opts.also])
        .map_err(|e| e.to_string())
}

/// Matches of `main` on lines that also match `also` and don't match `not`.
#[derive(Clone, Debug)]
pub struct LineMatcher {
    main: RegexMatcher,
    also: Option<RegexMatcher>,
    not: Option<RegexMatcher>,
}

impl LineMatcher {
    fn line_ok(&self, line: &[u8]) -> bool {
        self.also
            .as_ref()
            .is_none_or(|m| m.is_match(line).unwrap_or(false))
            && !self
                .not
                .as_ref()
                .is_some_and(|m| m.is_match(line).unwrap_or(false))
    }
}

impl Matcher for LineMatcher {
    type Captures = grep_matcher::NoCaptures;
    type Error = grep_matcher::NoError;

    fn find_at(
        &self,
        haystack: &[u8],
        mut at: usize,
    ) -> Result<Option<grep_matcher::Match>, Self::Error> {
        loop {
            let Some(m) = self.main.find_at(haystack, at)? else {
                return Ok(None);
            };
            if self.also.is_none() && self.not.is_none() {
                return Ok(Some(m));
            }
            // The whole line (or lines) around the match.
            let start = memchr::memrchr(b'\n', &haystack[..m.start()]).map_or(0, |i| i + 1);
            let end =
                memchr::memchr(b'\n', &haystack[m.end()..]).map_or(haystack.len(), |i| m.end() + i);
            if self.line_ok(&haystack[start..end]) {
                return Ok(Some(m));
            }
            if end >= haystack.len() {
                return Ok(None);
            }
            at = end + 1;
        }
    }

    fn new_captures(&self) -> Result<Self::Captures, Self::Error> {
        Ok(grep_matcher::NoCaptures::new())
    }

    fn line_terminator(&self) -> Option<grep_matcher::LineTerminator> {
        self.main.line_terminator()
    }
}

/// Checks the options and returns a description of the first problem.
pub fn validate(opts: &SearchOptions) -> Result<(), String> {
    if split_list(&opts.folders).next().is_none() {
        return Err("Choose a folder to search.".into());
    }
    if opts.pattern.is_empty() {
        return Err("Enter the text to search for.".into());
    }
    for folder in split_list(&opts.folders) {
        if !Path::new(folder).exists() {
            return Err(format!("Folder not found: {folder}"));
        }
    }
    build_globs(&opts.include)?;
    build_globs(&opts.exclude)?;
    FileLimits::from_options(opts)?;
    build_line_matcher(opts)?;
    Ok(())
}

fn build_searcher(opts: &SearchOptions, context: usize) -> Searcher {
    SearcherBuilder::new()
        .line_number(true)
        .invert_match(opts.invert)
        .before_context(context)
        .after_context(context)
        .binary_detection(BinaryDetection::quit(0))
        // A file with no line breaks can't make the search hold it all in
        // memory; such a file is reported as unreadable instead.
        .heap_limit(Some(SEARCH_HEAP_LIMIT))
        .encoding(
            Some(crate::encoding::for_label(&opts.encoding))
                .filter(|e| *e != encoding_rs::UTF_8)
                .and_then(|e| grep_searcher::Encoding::new(e.name()).ok()),
        )
        .build()
}

/// Searches `bytes`, whole lines from a file whose first line is line
/// `first_line`, and returns the lines found.
pub fn search_bytes(
    opts: &SearchOptions,
    matcher: &LineMatcher,
    highlighter: &RegexMatcher,
    bytes: &[u8],
    first_line: u64,
) -> std::io::Result<Vec<LineMatch>> {
    let lines_held = AtomicU64::new(0);
    let bytes_held = AtomicU64::new(0);
    let hit_limit = AtomicBool::new(false);
    let cancel = AtomicBool::new(false);
    let ctx = CollectCtx {
        matcher: highlighter,
        invert: opts.invert,
        lines_held: &lines_held,
        bytes_held: &bytes_held,
        hit_limit: &hit_limit,
        cancel: &cancel,
        first_only: false,
    };
    let mut searcher = build_searcher(opts, opts.context_lines as usize);
    let mut found = ctx.collect(|c| searcher.search_slice(matcher, bytes, c))?;
    for l in &mut found.lines {
        l.line_number += first_line - 1;
    }
    Ok(found.lines)
}

/// Runs a search to completion on the calling thread, using a pool of worker
/// threads for the files. Call it from a background thread. `notify` is called
/// after each event is sent so the UI can wake up.
pub fn run(
    opts: SearchOptions,
    progress: Arc<Progress>,
    tx: Sender<SearchEvent>,
    notify: impl Fn() + Send + Sync + Clone + 'static,
) {
    let started = Instant::now();
    let finish = |tx: &Sender<SearchEvent>, summary: SearchSummary| {
        let _ = tx.send(SearchEvent::Done(summary));
        notify();
    };

    let highlighter = match build_highlighter(&opts) {
        Ok(h) => h,
        Err(e) => {
            let _ = tx.send(SearchEvent::Error {
                path: PathBuf::new(),
                message: e,
            });
            finish(&tx, SearchSummary::default());
            return;
        }
    };
    let (matcher, include, exclude, limits) = match (
        build_line_matcher(&opts),
        build_globs(&opts.include),
        build_globs(&opts.exclude),
        FileLimits::from_options(&opts),
    ) {
        (Ok(m), Ok(i), Ok(e), Ok(l)) => (m, i, e, l),
        (Err(e), _, _, _) | (_, Err(e), _, _) | (_, _, Err(e), _) | (_, _, _, Err(e)) => {
            let _ = tx.send(SearchEvent::Error {
                path: PathBuf::new(),
                message: e,
            });
            finish(&tx, SearchSummary::default());
            return;
        }
    };

    let mut roots = split_list(&opts.folders);
    let Some(first) = roots.next() else {
        finish(&tx, SearchSummary::default());
        return;
    };
    let mut walk = WalkBuilder::new(first);
    for root in roots {
        walk.add(root);
    }
    // Search everything: log folders are often git-ignored or hidden.
    walk.standard_filters(false)
        .threads(search_threads())
        .follow_links(false)
        .max_depth(if opts.subfolders { None } else { Some(1) });
    if let Some(exclude) = exclude.clone() {
        // Skip excluded folders entirely. The roots themselves are never skipped.
        walk.filter_entry(move |entry| {
            entry.depth() == 0
                || !entry.file_type().is_some_and(|t| t.is_dir())
                || !exclude.is_match(entry.file_name())
        });
    }

    let limits = (!limits.is_empty()).then_some(limits);
    let now = SystemTime::now();
    let lines_held = Arc::new(AtomicU64::new(0));
    let bytes_held = Arc::new(AtomicU64::new(0));
    let hit_limit = Arc::new(AtomicBool::new(false));

    walk.build_parallel().run(|| {
        let tx = tx.clone();
        let notify = notify.clone();
        let matcher = matcher.clone();
        let highlighter = highlighter.clone();
        let include = include.clone();
        let exclude = exclude.clone();
        let limits = limits.clone();
        let progress = progress.clone();
        let lines_held = lines_held.clone();
        let bytes_held = bytes_held.clone();
        let hit_limit = hit_limit.clone();
        let invert = opts.invert;
        let archives = opts.archives;
        let without = opts.files_without_match;
        let context = if without {
            0
        } else {
            opts.context_lines as usize
        };
        let mut searcher = build_searcher(&opts, context);
        let mut lowered = false;

        Box::new(move |entry| {
            if !lowered {
                // Leave the machine's own services first call on processor and disk.
                crate::system::lower_thread_priority();
                lowered = true;
            }
            if progress.cancel.load(Ordering::Relaxed) || hit_limit.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            let entry = match entry {
                Ok(e) => e,
                Err(err) => {
                    let _ = tx.send(SearchEvent::Error {
                        path: PathBuf::new(),
                        message: err.to_string(),
                    });
                    return WalkState::Continue;
                }
            };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                return WalkState::Continue;
            }
            let name = entry.file_name();
            if exclude.as_ref().is_some_and(|g| g.is_match(name)) {
                return WalkState::Continue;
            }
            let archive = if archives { archive_kind(name) } else { None };
            // An archive's own name needn't match: what's inside it must.
            let included =
                |name: &std::ffi::OsStr| include.as_ref().is_none_or(|g| g.is_match(name));
            match archive {
                None if !included(name) => return WalkState::Continue,
                Some(Archive::Gz) if !included(Path::new(name).file_stem().unwrap_or(name)) => {
                    return WalkState::Continue;
                }
                _ => {}
            }
            if let Some(limits) = &limits
                && !entry.metadata().is_ok_and(|m| limits.allows(&m, now))
            {
                return WalkState::Continue;
            }

            let path = entry.path();
            let ctx = CollectCtx {
                matcher: &highlighter,
                invert,
                lines_held: &lines_held,
                bytes_held: &bytes_held,
                hit_limit: &hit_limit,
                cancel: &progress.cancel,
                first_only: without,
            };
            let stopped =
                || progress.cancel.load(Ordering::Relaxed) || hit_limit.load(Ordering::Relaxed);
            let report = |member: Option<String>, result: std::io::Result<Collected>| {
                progress.files_searched.fetch_add(1, Ordering::Relaxed);
                match result {
                    Err(_) if stopped() => {}
                    Err(err) => {
                        let _ = tx.send(SearchEvent::Error {
                            path: match &member {
                                Some(m) => path.join(m),
                                None => path.to_owned(),
                            },
                            message: err.to_string(),
                        });
                    }
                    // Binary files are skipped either way.
                    Ok(c) if without && !c.found && !c.binary => {
                        let _ = tx.send(SearchEvent::File(FileResult {
                            path: path.to_owned(),
                            member,
                            lines: Vec::new(),
                        }));
                        notify();
                    }
                    Ok(c) if !without && !c.lines.is_empty() => {
                        let _ = tx.send(SearchEvent::File(FileResult {
                            path: path.to_owned(),
                            member,
                            lines: c.lines,
                        }));
                        notify();
                    }
                    Ok(_) => {}
                }
            };
            match archive {
                None => report(
                    None,
                    std::fs::File::open(path).and_then(|f| {
                        ctx.collect(|c| {
                            searcher.search_reader(
                                &matcher,
                                Stoppable {
                                    inner: f,
                                    stopped: &stopped,
                                },
                                c,
                            )
                        })
                    }),
                ),
                Some(Archive::Gz) => report(
                    None,
                    std::fs::File::open(path).and_then(|f| {
                        let reader = flate2::read::MultiGzDecoder::new(std::io::BufReader::new(f));
                        ctx.collect(|c| {
                            searcher.search_reader(
                                &matcher,
                                Stoppable {
                                    inner: reader,
                                    stopped: &stopped,
                                },
                                c,
                            )
                        })
                    }),
                ),
                Some(Archive::Zip) => {
                    let zip = std::fs::File::open(path).and_then(|f| {
                        zip::ZipArchive::new(std::io::BufReader::new(f))
                            .map_err(std::io::Error::other)
                    });
                    let mut zip = match zip {
                        Ok(z) => z,
                        Err(e) => {
                            report(None, Err(e));
                            return WalkState::Continue;
                        }
                    };
                    for i in 0..zip.len() {
                        if stopped() {
                            break;
                        }
                        let member = match zip.by_index(i) {
                            Ok(m) => m,
                            Err(e) => {
                                report(Some(format!("#{i}")), Err(std::io::Error::other(e)));
                                continue;
                            }
                        };
                        if member.is_dir() {
                            continue;
                        }
                        let member_name = match member.name() {
                            Ok(n) => n.into_owned(),
                            Err(_) => format!("#{i}"),
                        };
                        let file_name = Path::new(&member_name)
                            .file_name()
                            .unwrap_or_default()
                            .to_owned();
                        if !included(&file_name)
                            || exclude.as_ref().is_some_and(|g| g.is_match(&file_name))
                        {
                            continue;
                        }
                        report(
                            Some(member_name),
                            ctx.collect(|c| {
                                searcher.search_reader(
                                    &matcher,
                                    Stoppable {
                                        inner: member,
                                        stopped: &stopped,
                                    },
                                    c,
                                )
                            }),
                        );
                    }
                }
            }
            WalkState::Continue
        })
    });

    finish(
        &tx,
        SearchSummary {
            elapsed: started.elapsed(),
            cancelled: progress.cancel.load(Ordering::Relaxed),
            hit_line_limit: hit_limit.load(Ordering::Relaxed),
        },
    );
}

/// Byte ranges of every match of `matcher` in `line`.
/// A reader that fails once `stopped` says so, so Stop takes effect inside
/// a huge file or archive, not only between files.
pub(crate) struct Stoppable<'a, R> {
    pub inner: R,
    pub stopped: &'a dyn Fn() -> bool,
}

impl<R: std::io::Read> std::io::Read for Stoppable<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if (self.stopped)() {
            return Err(std::io::Error::other("search stopped"));
        }
        self.inner.read(buf)
    }
}

pub fn match_ranges(matcher: &RegexMatcher, line: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let _ = matcher.find_iter(line.as_bytes(), |m| {
        if m.start() < m.end() {
            ranges.push((m.start(), m.end()));
        }
        true
    });
    ranges
}

fn truncate(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;

    fn search(opts: SearchOptions) -> (Vec<FileResult>, Vec<String>, SearchSummary) {
        let (tx, rx) = mpsc::channel();
        run(opts, Arc::new(Progress::default()), tx, || {});
        let mut files = Vec::new();
        let mut errors = Vec::new();
        let mut summary = None;
        for ev in rx {
            match ev {
                SearchEvent::File(f) => files.push(f),
                SearchEvent::Error { message, .. } => errors.push(message),
                SearchEvent::Done(s) => summary = Some(s),
            }
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        (files, errors, summary.expect("done event"))
    }

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(
            root.join("a.log"),
            "start\nERROR disk full\nok\nerror again\n",
        )
        .unwrap();
        fs::write(root.join("b.txt"), "nothing here\nTerror\n").unwrap();
        fs::write(root.join("c.bin"), b"ERROR\0binary").unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub").join("d.log"), "ERROR deep\n").unwrap();
        fs::create_dir(root.join("skipme")).unwrap();
        fs::write(root.join("skipme").join("e.log"), "ERROR hidden\n").unwrap();
        dir
    }

    fn opts(dir: &tempfile::TempDir, pattern: &str) -> SearchOptions {
        SearchOptions {
            folders: dir.path().display().to_string(),
            pattern: pattern.into(),
            subfolders: true,
            ..Default::default()
        }
    }

    fn names(files: &[FileResult]) -> Vec<String> {
        files
            .iter()
            .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    fn texts(files: &[FileResult]) -> Vec<(u64, String, bool)> {
        files
            .iter()
            .flat_map(|f| &f.lines)
            .map(|l| (l.line_number, l.text.clone(), l.context))
            .collect()
    }

    #[test]
    fn a_file_without_line_breaks_is_not_held_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let mut big = b"ERROR ".to_vec();
        big.resize(SEARCH_HEAP_LIMIT + 1024 * 1024, b'x');
        fs::write(dir.path().join("huge.log"), &big).unwrap();
        fs::write(dir.path().join("small.log"), "ERROR here\n").unwrap();
        let (files, errors, _) = search(opts(&dir, "error"));
        assert_eq!(names(&files), ["small.log"]);
        assert_eq!(errors.len(), 1, "{errors:?}");
    }

    #[test]
    fn stop_ends_reading_inside_a_file() {
        use std::io::Read;
        let stop = AtomicBool::new(false);
        let stopped = || stop.load(Ordering::Relaxed);
        let mut r = Stoppable {
            inner: std::io::repeat(b'x'),
            stopped: &stopped,
        };
        let mut buf = [0; 8];
        assert_eq!(r.read(&mut buf).unwrap(), 8);
        stop.store(true, Ordering::Relaxed);
        assert!(r.read(&mut buf).is_err());

        // A stopped search reports no errors for the files it gave up on.
        let dir = fixture();
        let (tx, rx) = mpsc::channel();
        let progress = Arc::new(Progress::default());
        progress.cancel.store(true, Ordering::Relaxed);
        run(opts(&dir, "error"), progress, tx, || {});
        assert!(rx.iter().all(|e| !matches!(e, SearchEvent::Error { .. })));
    }

    #[test]
    fn a_huge_regex_is_refused() {
        let mut o = SearchOptions {
            pattern: r"\w{1000}{1000}".into(),
            regex: true,
            ..Default::default()
        };
        assert!(build_matcher(&o).is_err());
        o.pattern = r"\w{50}".into();
        assert!(build_matcher(&o).is_ok());
    }

    #[test]
    fn also_and_not_terms() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("x.log"),
            "timeout db01
timeout db02
ok db01
timeout db01 retry
last
",
        )
        .unwrap();
        let mut o = opts(&dir, "timeout");
        o.also = "db01".into();
        let (files, errors, _) = search(o.clone());
        assert!(errors.is_empty(), "{errors:?}");
        let lines = texts(&files);
        assert_eq!(
            lines.iter().map(|l| l.0).collect::<Vec<_>>(),
            [1, 4],
            "{lines:?}"
        );
        // Both terms are highlighted.
        assert_eq!(files[0].lines[0].ranges, [(0, 7), (8, 12)]);

        o.not = "retry".into();
        let (files, _, _) = search(o.clone());
        assert_eq!(texts(&files).iter().map(|l| l.0).collect::<Vec<_>>(), [1]);

        // Context lines still come from around the kept matches only.
        o.context_lines = 1;
        let (files, _, _) = search(o.clone());
        assert_eq!(
            texts(&files),
            [
                (1, "timeout db01".to_owned(), false),
                (2, "timeout db02".to_owned(), true)
            ]
        );

        // Lines not matching: everything except the kept line.
        o.context_lines = 0;
        o.invert = true;
        let (files, _, _) = search(o);
        assert_eq!(
            texts(&files).iter().map(|l| l.0).collect::<Vec<_>>(),
            [2, 3, 4, 5]
        );
    }

    #[test]
    fn literal_case_insensitive_by_default() {
        let dir = fixture();
        let (files, errors, _) = search(opts(&dir, "error"));
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(names(&files), ["a.log", "b.txt", "e.log", "d.log"]);
        let a = &files[0];
        assert_eq!(
            a.lines.iter().map(|l| l.line_number).collect::<Vec<_>>(),
            [2, 4]
        );
        assert_eq!(a.lines[0].text, "ERROR disk full");
        assert_eq!(a.lines[0].ranges, [(0, 5)]);
    }

    #[test]
    fn files_without_match_lists_text_files_only() {
        let dir = fixture();
        let mut o = opts(&dir, "disk");
        o.files_without_match = true;
        o.context_lines = 3;
        let (files, errors, _) = search(o);
        assert!(errors.is_empty(), "{errors:?}");
        // a.log matches; c.bin is binary.
        assert_eq!(names(&files), ["b.txt", "e.log", "d.log"]);
        assert!(files.iter().all(|f| f.lines.is_empty()));
    }

    #[test]
    fn match_case_and_whole_word() {
        let dir = fixture();
        let mut o = opts(&dir, "ERROR");
        o.match_case = true;
        let (files, _, _) = search(o.clone());
        assert_eq!(names(&files), ["a.log", "e.log", "d.log"]);

        o.match_case = false;
        o.whole_word = true;
        let (files, _, _) = search(o);
        // "Terror" in b.txt is not a whole word match.
        assert!(!names(&files).contains(&"b.txt".to_string()));
    }

    #[test]
    fn regex_mode() {
        let dir = fixture();
        let mut o = opts(&dir, r"^error\s+a\w+$");
        o.regex = true;
        let (files, _, _) = search(o);
        assert_eq!(names(&files), ["a.log"]);
        assert_eq!(files[0].lines.len(), 1);
        assert_eq!(files[0].lines[0].ranges, [(0, 11)]);
    }

    #[test]
    fn literal_mode_escapes_regex() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("x.txt"), "a.c\nabc\n").unwrap();
        let (files, _, _) = search(opts(&dir, "a.c"));
        assert_eq!(files[0].lines.len(), 1);
        assert_eq!(files[0].lines[0].text, "a.c");
    }

    #[test]
    fn include_exclude_and_subfolders() {
        let dir = fixture();
        let mut o = opts(&dir, "error");
        o.include = "*.LOG".into();
        o.exclude = "skipme".into();
        let (files, _, _) = search(o.clone());
        assert_eq!(names(&files), ["a.log", "d.log"]);

        o.subfolders = false;
        let (files, _, _) = search(o);
        assert_eq!(names(&files), ["a.log"]);
    }

    #[test]
    fn invert_lists_non_matching_lines() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("x.txt"), "keep\ndrop\nkeep too\n").unwrap();
        let mut o = opts(&dir, "drop");
        o.invert = true;
        let (files, _, _) = search(o);
        let lines: Vec<_> = files[0].lines.iter().map(|l| l.line_number).collect();
        assert_eq!(lines, [1, 3]);
        assert!(files[0].lines[0].ranges.is_empty());
    }

    #[test]
    fn utf16_with_bom_is_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "hello\nERROR utf16\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(dir.path().join("w.log"), bytes).unwrap();
        let (files, _, _) = search(opts(&dir, "error"));
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].lines[0].text, "ERROR utf16");
        assert_eq!(files[0].lines[0].line_number, 2);
    }

    #[test]
    fn legacy_encoding() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("x.txt"), b"caf\xe9 ERROR\n").unwrap();
        let mut o = opts(&dir, "café");
        let (files, _, _) = search(o.clone());
        assert!(files.is_empty(), "not found when read as UTF-8");
        o.encoding = "windows-1252".into();
        let (files, _, _) = search(o);
        assert_eq!(files[0].lines[0].text, "café ERROR");
        assert_eq!(files[0].lines[0].ranges, [(0, 5)]);
    }

    #[test]
    fn crlf_is_trimmed() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("x.txt"), "one\r\nERROR two\r\n").unwrap();
        let (files, _, _) = search(opts(&dir, "error"));
        assert_eq!(files[0].lines[0].text, "ERROR two");
    }

    #[test]
    fn validate_reports_problems() {
        let dir = fixture();
        assert!(validate(&opts(&dir, "")).is_err());
        let mut o = opts(&dir, "(");
        o.regex = true;
        assert!(validate(&o).is_err());
        o.regex = false;
        assert!(validate(&o).is_ok());
        o.folders = "/definitely/not/here".into();
        assert!(validate(&o).is_err());
    }

    #[test]
    fn single_file_root() {
        let dir = fixture();
        let mut o = opts(&dir, "error");
        o.folders = dir.path().join("a.log").display().to_string();
        let (files, _, _) = search(o);
        assert_eq!(names(&files), ["a.log"]);
    }

    #[test]
    fn sizes_and_ages_parse() {
        assert_eq!(parse_size(""), Ok(None));
        assert_eq!(parse_size("500"), Ok(Some(500 * 1024)));
        assert_eq!(parse_size("2 MB"), Ok(Some(2 * 1024 * 1024)));
        assert_eq!(parse_size("1.5gb"), Ok(Some(1536 * 1024 * 1024)));
        assert_eq!(parse_size("10b"), Ok(Some(10)));
        assert!(parse_size("lots").is_err());
        assert!(parse_size("5 parsecs").is_err());
        assert_eq!(parse_age("30m"), Ok(Some(Duration::from_secs(1800))));
        assert_eq!(parse_age("12h"), Ok(Some(Duration::from_secs(43200))));
        assert_eq!(parse_age("2"), Ok(Some(Duration::from_secs(172800))));
        assert_eq!(parse_age("1w"), Ok(Some(Duration::from_secs(604800))));
        assert!(parse_age("soon").is_err());
    }

    #[test]
    fn size_and_age_limits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::write(root.join("small.log"), "hit\n").unwrap();
        fs::write(root.join("big.log"), format!("hit\n{}", "x".repeat(4000))).unwrap();
        fs::write(root.join("old.log"), "hit\n").unwrap();
        let old = SystemTime::now() - Duration::from_secs(3 * 86400);
        fs::File::options()
            .write(true)
            .open(root.join("old.log"))
            .unwrap()
            .set_modified(old)
            .unwrap();

        let mut o = opts(&dir, "hit");
        o.larger_than = "1KB".into();
        assert_eq!(names(&search(o.clone()).0), ["big.log"]);

        o.larger_than.clear();
        o.smaller_than = "1KB".into();
        assert_eq!(names(&search(o.clone()).0), ["old.log", "small.log"]);

        o.modified_within = "1d".into();
        assert_eq!(names(&search(o.clone()).0), ["small.log"]);

        o.modified_within = "abc".into();
        assert!(validate(&o).is_err());
    }

    #[test]
    fn context_lines_surround_matches() {
        let dir = tempfile::tempdir().unwrap();
        let text: String = (1..=10).map(|i| format!("line {i}\n")).collect();
        fs::write(dir.path().join("x.txt"), text).unwrap();
        let mut o = opts(&dir, "line 5");
        o.context_lines = 2;
        let (files, _, _) = search(o);
        let got: Vec<_> = files[0]
            .lines
            .iter()
            .map(|l| (l.line_number, l.context, l.ranges.is_empty()))
            .collect();
        assert_eq!(
            got,
            [
                (3, true, true),
                (4, true, true),
                (5, false, false),
                (6, true, true),
                (7, true, true)
            ]
        );
    }

    #[test]
    fn searches_inside_gz_and_zip() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let mut gz = flate2::write::GzEncoder::new(
            fs::File::create(root.join("app.log.gz")).unwrap(),
            flate2::Compression::default(),
        );
        gz.write_all(b"one\nERROR in gz\n").unwrap();
        gz.finish().unwrap();

        let mut zip = zip::ZipWriter::new(fs::File::create(root.join("old.zip")).unwrap());
        let opts_zip = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        zip.start_file("logs/a.log", opts_zip).unwrap();
        zip.write_all(b"ERROR in zip\n").unwrap();
        zip.start_file("notes.txt", opts_zip).unwrap();
        zip.write_all(b"ERROR in txt\n").unwrap();
        zip.finish().unwrap();

        let mut o = opts(&dir, "error");
        let (files, _, _) = search(o.clone());
        assert!(files.is_empty(), "archives are skipped unless asked for");

        o.archives = true;
        o.include = "*.log".into();
        let (mut files, errors, _) = search(o);
        assert!(errors.is_empty(), "{errors:?}");
        files.sort_by(|a, b| (&a.path, &a.member).cmp(&(&b.path, &b.member)));
        let got: Vec<_> = files
            .iter()
            .map(|f| {
                (
                    f.path.file_name().unwrap().to_string_lossy().into_owned(),
                    f.member.clone(),
                    f.lines[0].text.clone(),
                    f.lines[0].line_number,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("app.log.gz".into(), None, "ERROR in gz".into(), 2),
                (
                    "old.zip".into(),
                    Some("logs/a.log".into()),
                    "ERROR in zip".into(),
                    1
                ),
            ]
        );
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("héllo", 2), "h");
        assert_eq!(truncate("abc", 10), "abc");
    }
}
