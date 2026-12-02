//! The search engine behind the Grep view. It knows nothing about the UI:
//! it walks the folders, searches each file on a worker thread pool, and
//! reports results over a channel.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::sinks::Lossy;
use grep_searcher::{BinaryDetection, SearcherBuilder};
use ignore::{WalkBuilder, WalkState};

/// Stop collecting once this many matching lines are held, to keep memory
/// bounded when a pattern matches nearly everything.
pub const MAX_LINES: u64 = 1_000_000;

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
    pub regex: bool,
    pub match_case: bool,
    pub whole_word: bool,
    /// Report the lines that do not match.
    pub invert: bool,
    pub subfolders: bool,
}

/// A line that matched, with the byte ranges of the matches inside it.
#[derive(Clone, Debug, PartialEq)]
pub struct LineMatch {
    pub line_number: u64,
    pub text: String,
    pub ranges: Vec<(usize, usize)>,
}

#[derive(Debug)]
pub struct FileResult {
    pub path: PathBuf,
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

fn build_globs(list: &str) -> Result<Option<GlobSet>, String> {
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
        .build(&opts.pattern)
        .map_err(|e| e.to_string())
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
    build_matcher(opts)?;
    Ok(())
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

    let (matcher, include, exclude) = match (
        build_matcher(&opts),
        build_globs(&opts.include),
        build_globs(&opts.exclude),
    ) {
        (Ok(m), Ok(i), Ok(e)) => (m, i, e),
        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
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

    let lines_held = Arc::new(AtomicU64::new(0));
    let hit_limit = Arc::new(AtomicBool::new(false));

    walk.build_parallel().run(|| {
        let tx = tx.clone();
        let notify = notify.clone();
        let matcher = matcher.clone();
        let include = include.clone();
        let exclude = exclude.clone();
        let progress = progress.clone();
        let lines_held = lines_held.clone();
        let hit_limit = hit_limit.clone();
        let invert = opts.invert;
        let mut searcher = SearcherBuilder::new()
            .line_number(true)
            .invert_match(invert)
            .binary_detection(BinaryDetection::quit(0))
            .build();

        Box::new(move |entry| {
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
            if include.as_ref().is_some_and(|g| !g.is_match(name))
                || exclude.as_ref().is_some_and(|g| g.is_match(name))
            {
                return WalkState::Continue;
            }

            let path = entry.path();
            let mut lines = Vec::new();
            let result = searcher.search_path(
                &matcher,
                path,
                Lossy(|line_number, line: &str| {
                    let line = line.trim_end_matches(['\n', '\r']);
                    let line = truncate(line, MAX_LINE_BYTES);
                    let ranges = if invert {
                        Vec::new()
                    } else {
                        match_ranges(&matcher, line)
                    };
                    lines.push(LineMatch {
                        line_number,
                        text: line.to_owned(),
                        ranges,
                    });
                    if lines_held.fetch_add(1, Ordering::Relaxed) + 1 >= MAX_LINES {
                        hit_limit.store(true, Ordering::Relaxed);
                        return Ok(false);
                    }
                    Ok(!progress.cancel.load(Ordering::Relaxed))
                }),
            );
            progress.files_searched.fetch_add(1, Ordering::Relaxed);
            match result {
                Err(err) => {
                    let _ = tx.send(SearchEvent::Error {
                        path: path.to_owned(),
                        message: err.to_string(),
                    });
                }
                Ok(()) if !lines.is_empty() => {
                    let _ = tx.send(SearchEvent::File(FileResult {
                        path: path.to_owned(),
                        lines,
                    }));
                    notify();
                }
                Ok(()) => {}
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
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("héllo", 2), "h");
        assert_eq!(truncate("abc", 10), "abc");
    }
}
