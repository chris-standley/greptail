//! Keeps a finished search up to date: new lines added to the searched
//! files, and new files in the searched folders, are searched as they
//! appear, and what they match is sent like the first results.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use ignore::WalkBuilder;

use crate::search::{self, FileResult, SearchEvent, SearchOptions};

/// How often the folders are checked for new lines.
pub const INTERVAL: Duration = Duration::from_secs(1);

/// At most this much new text is read from one file per check.
const MAX_CHUNK: u64 = 64 * 1024 * 1024;

/// Stops the watcher when dropped.
pub struct Live {
    stop: Arc<AtomicBool>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// What has been searched of one file.
struct Seen {
    /// Bytes searched so far (always whole lines).
    offset: u64,
    /// Lines in those bytes; counted the first time the file grows.
    lines: Option<u64>,
}

/// Starts watching the files `opts` searches. Sizes are noted now, so only
/// lines added from now on are searched.
pub fn start(
    opts: SearchOptions,
    tx: Sender<SearchEvent>,
    notify: impl Fn() + Send + 'static,
) -> Live {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    std::thread::spawn(move || {
        crate::system::lower_thread_priority();
        watch(&opts, &tx, &notify, &s);
    });
    Live { stop }
}

fn watch(opts: &SearchOptions, tx: &Sender<SearchEvent>, notify: &dyn Fn(), stop: &AtomicBool) {
    let (Ok(matcher), Ok(highlighter), Ok(include), Ok(exclude)) = (
        search::build_line_matcher(opts),
        search::build_highlighter(opts),
        search::build_globs(&opts.include),
        search::build_globs(&opts.exclude),
    ) else {
        return;
    };
    let mut seen: HashMap<PathBuf, Seen> = HashMap::new();
    for (path, len) in files(opts, include.as_ref(), exclude.as_ref()) {
        seen.insert(
            path,
            Seen {
                offset: len,
                lines: None,
            },
        );
    }
    let mut pause = INTERVAL;
    loop {
        let waited = std::time::Instant::now();
        while waited.elapsed() < pause {
            std::thread::sleep(INTERVAL / 10);
            if stop.load(Ordering::Relaxed) {
                return;
            }
        }
        let checked = std::time::Instant::now();
        for (path, len) in files(opts, include.as_ref(), exclude.as_ref()) {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let state = seen.entry(path.clone()).or_insert(Seen {
                offset: 0,
                lines: Some(0),
            });
            if len < state.offset {
                // Truncated or replaced: start again from the top.
                *state = Seen {
                    offset: 0,
                    lines: Some(0),
                };
            }
            if len == state.offset {
                continue;
            }
            let lines = match read_new(&path, state, len) {
                Ok(Some(bytes)) => {
                    let first = state.lines.unwrap_or(0) + 1;
                    state.offset += bytes.len() as u64;
                    state.lines = state
                        .lines
                        .map(|n| n + memchr::memchr_iter(b'\n', &bytes).count() as u64);
                    search::search_bytes(opts, &matcher, &highlighter, &bytes, first)
                        .unwrap_or_default()
                }
                Ok(None) => continue,
                Err(_) => continue,
            };
            if !lines.is_empty() {
                let _ = tx.send(SearchEvent::File(FileResult {
                    path,
                    member: None,
                    lines,
                }));
                notify();
            }
        }
        // Checking a big folder tree takes a while; then check less often,
        // so watching never keeps the disk or a processor busy.
        pause = INTERVAL.max(checked.elapsed() * 4);
    }
}

/// The new whole lines of `path` after `state.offset`, if any. Counts the
/// lines before them first, if that hasn't been done yet.
fn read_new(
    path: &std::path::Path,
    state: &mut Seen,
    len: u64,
) -> std::io::Result<Option<Vec<u8>>> {
    let mut f = std::fs::File::open(path)?;
    if state.lines.is_none() {
        let mut counted = 0u64;
        let mut buf = vec![0u8; 1 << 20];
        let mut left = state.offset;
        while left > 0 {
            let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            let n = f.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            counted += memchr::memchr_iter(b'\n', &buf[..n]).count() as u64;
            left -= n as u64;
        }
        state.lines = Some(counted);
    }
    f.seek(SeekFrom::Start(state.offset))?;
    let mut bytes = Vec::new();
    f.take((len - state.offset).min(MAX_CHUNK))
        .read_to_end(&mut bytes)?;
    // Leave a line that is still being written for next time.
    match memchr::memrchr(b'\n', &bytes) {
        Some(end) => {
            bytes.truncate(end + 1);
            Ok(Some(bytes))
        }
        // A whole chunk with no line break: skip it rather than read it
        // again every second.
        None if bytes.len() as u64 == MAX_CHUNK => {
            state.offset += MAX_CHUNK;
            Ok(None)
        }
        None => Ok(None),
    }
}

/// Every plain file the search covers, with its size. Archives are left out.
pub(crate) fn files(
    opts: &SearchOptions,
    include: Option<&globset::GlobSet>,
    exclude: Option<&globset::GlobSet>,
) -> Vec<(PathBuf, u64)> {
    let mut roots = search::split_list(&opts.folders);
    let Some(first) = roots.next() else {
        return Vec::new();
    };
    let mut walk = WalkBuilder::new(first);
    for root in roots {
        walk.add(root);
    }
    walk.standard_filters(false)
        .follow_links(false)
        .max_depth(if opts.subfolders { None } else { Some(1) });
    if let Some(exclude) = exclude.cloned() {
        walk.filter_entry(move |entry| {
            entry.depth() == 0
                || !entry.file_type().is_some_and(|t| t.is_dir())
                || !exclude.is_match(entry.file_name())
        });
    }
    walk.build()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
        .filter(|e| {
            let name = e.file_name();
            !search::is_archive(name)
                && !exclude.is_some_and(|g| g.is_match(name))
                && include.is_none_or(|g| g.is_match(name))
        })
        // Not the directory entry's size: on Windows that can lag behind a
        // file another program still has open for writing.
        .filter_map(|e| Some((e.path().to_owned(), std::fs::metadata(e.path()).ok()?.len())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::sync::mpsc;

    fn next_lines(rx: &mpsc::Receiver<SearchEvent>) -> (PathBuf, Vec<(u64, String)>) {
        match rx.recv_timeout(Duration::from_secs(10)).expect("an update") {
            SearchEvent::File(f) => (
                f.path,
                f.lines
                    .into_iter()
                    .map(|l| (l.line_number, l.text))
                    .collect(),
            ),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn new_lines_and_new_files_are_searched() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("a.log");
        fs::write(&log, "old ERROR\nfine\n").unwrap();
        fs::write(dir.path().join("skip.txt"), "").unwrap();
        let (tx, rx) = mpsc::channel();
        let opts = SearchOptions {
            folders: dir.path().display().to_string(),
            pattern: "error".into(),
            include: "*.log".into(),
            subfolders: true,
            ..Default::default()
        };
        let live = start(opts, tx, || {});
        std::thread::sleep(INTERVAL / 2);

        let mut f = fs::OpenOptions::new().append(true).open(&log).unwrap();
        // The half-written last line waits until it is finished.
        f.write_all(b"ok\nnew ERROR one\nhalf ERR").unwrap();
        let (path, lines) = next_lines(&rx);
        assert_eq!(path, log);
        assert_eq!(lines, [(4, "new ERROR one".to_owned())]);
        f.write_all(b"OR done\n").unwrap();
        assert_eq!(next_lines(&rx).1, [(5, "half ERROR done".to_owned())]);

        fs::write(dir.path().join("b.log"), "x\nERROR in new file\n").unwrap();
        fs::write(dir.path().join("skip.txt"), "ERROR not included\n").unwrap();
        let (path, lines) = next_lines(&rx);
        assert!(path.ends_with("b.log"));
        assert_eq!(lines, [(2, "ERROR in new file".to_owned())]);

        // Truncated and started again.
        fs::write(&log, "ERROR after rotation\n").unwrap();
        assert_eq!(next_lines(&rx).1, [(1, "ERROR after rotation".to_owned())]);
        drop(live);
    }
}
