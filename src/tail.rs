//! Following a growing file. `Tailer` does the reading and knows nothing
//! about threads or the UI; `spawn` runs one on a background thread.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use encoding_rs::{Decoder, Encoding, UTF_8, UTF_16BE, UTF_16LE};

/// How often a followed file is checked for new data.
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

/// When a file is first opened, only this much of its end is loaded.
pub const INITIAL_BYTES: u64 = 64 * 1024 * 1024;

/// Bytes compared to notice that a file was replaced by a new one.
const FINGERPRINT_LEN: usize = 64;

/// Longest chunk read in one go, so a huge burst still shows up in pieces.
const MAX_READ: u64 = 16 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub enum Update {
    /// The file shrank or was replaced; everything shown so far is stale.
    Reset,
    /// New complete lines. `first_line` is the 1-based number of the first.
    Lines {
        first_line: u64,
        lines: Vec<String>,
        /// True for the content that was already there when the file was opened.
        initial: bool,
    },
    /// The file could not be read; reading resumes when it can be.
    Error(String),
}

pub struct Tailer {
    path: PathBuf,
    initial_bytes: u64,
    /// Used when the file has no UTF-16 byte-order mark.
    fallback: &'static Encoding,
    offset: u64,
    fingerprint: Vec<u8>,
    decoder: Option<Decoder>,
    /// Text after the last newline, waiting for the line to be finished.
    pending: String,
    /// Encoding in use, set with the decoder.
    encoding: &'static Encoding,
    /// After a jump: drop text up to the next newline, the rest of a cut line.
    skip_partial: bool,
    lines_seen: u64,
    started: bool,
    failing: bool,
}

impl Tailer {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_initial_bytes(path, INITIAL_BYTES)
    }

    pub fn with_initial_bytes(path: impl Into<PathBuf>, initial_bytes: u64) -> Self {
        Self {
            path: path.into(),
            initial_bytes,
            fallback: UTF_8,
            offset: 0,
            fingerprint: Vec::new(),
            decoder: None,
            pending: String::new(),
            encoding: UTF_8,
            skip_partial: false,
            lines_seen: 0,
            started: false,
            failing: false,
        }
    }

    /// Decodes files without a UTF-16 byte-order mark as `encoding`.
    pub fn with_encoding(mut self, encoding: &'static Encoding) -> Self {
        self.fallback = encoding;
        self
    }

    /// Reads whatever was added since the last call.
    pub fn poll(&mut self) -> Vec<Update> {
        match self.read() {
            Ok(updates) => {
                self.failing = false;
                updates
            }
            Err(_) if self.failing => Vec::new(),
            Err(e) => {
                self.failing = true;
                vec![Update::Error(e.to_string())]
            }
        }
    }

    fn read(&mut self) -> io::Result<Vec<Update>> {
        let mut updates = Vec::new();
        let mut file = File::open(&self.path)?;
        let len = file.metadata()?.len();

        let mut head = vec![0; FINGERPRINT_LEN.min(len as usize)];
        file.read_exact(&mut head)?;
        if self.started {
            let known = self.fingerprint.len().min(head.len());
            let replaced = head[..known] != self.fingerprint[..known];
            if len < self.offset || replaced {
                updates.push(Update::Reset);
                self.reset();
            }
        }
        if self.fingerprint.len() < head.len() {
            self.fingerprint = head.clone();
        }

        let initial = !self.started;
        if self.decoder.is_none() {
            let encoding = match head.as_slice() {
                [0xFF, 0xFE, ..] => UTF_16LE,
                [0xFE, 0xFF, ..] => UTF_16BE,
                _ => self.fallback,
            };
            self.encoding = encoding;
            self.decoder = Some(Encoding::new_decoder_with_bom_removal(encoding));
        }
        self.started = true;

        // Never hold more than `initial_bytes` of new text at once: on first
        // open, after the file was replaced by a big one, or when far behind.
        if len.saturating_sub(self.offset) > self.initial_bytes {
            self.skip_to(&mut file, len - self.initial_bytes)?;
        }

        while self.offset < len {
            let want = (len - self.offset).min(MAX_READ);
            let mut buf = Vec::with_capacity(want as usize);
            file.seek(SeekFrom::Start(self.offset))?;
            (&mut file).take(want).read_to_end(&mut buf)?;
            if buf.is_empty() {
                break;
            }
            self.offset += buf.len() as u64;
            let lines = self.decode_lines(&buf);
            if !lines.is_empty() {
                let first_line = self.lines_seen + 1;
                self.lines_seen += lines.len() as u64;
                updates.push(Update::Lines {
                    first_line,
                    lines,
                    initial,
                });
            }
        }
        Ok(updates)
    }

    /// Jumps ahead to `target` without keeping the text in between, and
    /// counts the lines passed so line numbers stay right. Reading resumes at
    /// the start of the next whole line.
    fn skip_to(&mut self, file: &mut File, target: u64) -> io::Result<()> {
        file.seek(SeekFrom::Start(self.offset))?;
        let utf16 = self.encoding == UTF_16LE || self.encoding == UTF_16BE;
        let mut newlines = 0u64;
        let mut ends_line = self.pending.is_empty() && !self.skip_partial;
        let mut remaining = target - self.offset;
        let mut buf = vec![0; 1024 * 1024];
        let mut text = String::new();
        while remaining > 0 {
            let want = remaining.min(buf.len() as u64) as usize;
            let n = file.read(&mut buf[..want])?;
            if n == 0 {
                break;
            }
            remaining -= n as u64;
            if utf16 {
                // Keep decoding so a character split across the jump stays whole.
                let decoder = self.decoder.as_mut().expect("decoder set before reading");
                text.clear();
                text.reserve(decoder.max_utf8_buffer_length(n).unwrap_or(n * 3));
                let _ = decoder.decode_to_string(&buf[..n], &mut text, false);
                newlines += memchr::memchr_iter(b'\n', text.as_bytes()).count() as u64;
                if let Some(&last) = text.as_bytes().last() {
                    ends_line = last == b'\n';
                }
            } else {
                // Every other encoding writes a newline as the byte 0x0A.
                newlines += memchr::memchr_iter(b'\n', &buf[..n]).count() as u64;
                ends_line = buf[n - 1] == b'\n';
            }
        }
        if !utf16 {
            self.decoder = Some(self.encoding.new_decoder_without_bom_handling());
        }
        self.offset = target - remaining;
        self.lines_seen += newlines;
        self.pending.clear();
        self.skip_partial = !ends_line;
        Ok(())
    }

    fn decode_lines(&mut self, bytes: &[u8]) -> Vec<String> {
        let decoder = self.decoder.as_mut().expect("decoder set before reading");
        let mut text = std::mem::take(&mut self.pending);
        text.reserve(
            decoder
                .max_utf8_buffer_length(bytes.len())
                .unwrap_or(bytes.len() * 3),
        );
        let _ = decoder.decode_to_string(bytes, &mut text, false);
        if self.skip_partial {
            // The rest of the line a jump landed in; it counts as one line.
            match text.find('\n') {
                Some(i) => {
                    text.drain(..=i);
                    self.skip_partial = false;
                    self.lines_seen += 1;
                }
                None => return Vec::new(),
            }
        }
        let mut lines: Vec<String> = text
            .split('\n')
            .map(|l| cap_line(l.strip_suffix('\r').unwrap_or(l)).to_owned())
            .collect();
        self.pending = lines.pop().unwrap_or_default();
        lines
    }

    fn reset(&mut self) {
        self.offset = 0;
        self.fingerprint.clear();
        self.decoder = None;
        self.pending.clear();
        self.skip_partial = false;
        self.lines_seen = 0;
    }
}

/// Lines longer than this are cut, so a file without line breaks can't use
/// up memory.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// `line`, cut to at most `MAX_LINE_BYTES` at a character boundary.
pub fn cap_line(line: &str) -> &str {
    if line.len() <= MAX_LINE_BYTES {
        return line;
    }
    let mut end = MAX_LINE_BYTES;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}

/// Follows `path` on a background thread until `stop` is set. `notify` is
/// called after each batch of updates is sent.
pub fn spawn(
    path: &Path,
    encoding: &'static Encoding,
    stop: Arc<AtomicBool>,
    tx: Sender<Update>,
    notify: impl Fn() + Send + 'static,
) {
    let mut tailer = Tailer::new(path).with_encoding(encoding);
    std::thread::spawn(move || {
        crate::system::lower_thread_priority();
        while !stop.load(Ordering::Relaxed) {
            let updates = tailer.poll();
            if !updates.is_empty() {
                for u in updates {
                    if tx.send(u).is_err() {
                        return;
                    }
                }
                notify();
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};
    use std::io::Write;

    fn append(path: &Path, s: &[u8]) {
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(path)
            .unwrap()
            .write_all(s)
            .unwrap();
    }

    fn lines(updates: &[Update]) -> Vec<(u64, String, bool)> {
        let mut out = Vec::new();
        for u in updates {
            if let Update::Lines {
                first_line,
                lines,
                initial,
            } = u
            {
                for (i, l) in lines.iter().enumerate() {
                    out.push((first_line + i as u64, l.clone(), *initial));
                }
            }
        }
        out
    }

    fn texts(updates: &[Update]) -> Vec<String> {
        lines(updates).into_iter().map(|(_, t, _)| t).collect()
    }

    #[test]
    fn reads_existing_then_appended_lines() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.log");
        fs::write(&p, "one\ntwo\n").unwrap();
        let mut t = Tailer::new(&p);
        let u = t.poll();
        assert_eq!(
            lines(&u),
            [(1, "one".into(), true), (2, "two".into(), true)]
        );
        assert!(t.poll().is_empty());
        append(&p, b"three\r\n");
        assert_eq!(lines(&t.poll()), [(3, "three".into(), false)]);
    }

    #[test]
    fn endless_lines_are_cut_and_numbering_holds() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.log");
        fs::write(&p, "first\n").unwrap();
        let mut t = Tailer::new(&p);
        t.poll();
        // Written in pieces with no newline, as a runaway logger might.
        for _ in 0..5 {
            append(&p, &vec![b'x'; MAX_LINE_BYTES]);
            assert!(t.poll().is_empty());
            assert!(t.pending.len() <= MAX_LINE_BYTES);
        }
        append(&p, b"\nnext\n");
        let got = lines(&t.poll());
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].0, 2);
        assert_eq!(got[0].1.len(), MAX_LINE_BYTES);
        assert_eq!(got[1], (3, "next".into(), false));
    }

    #[test]
    fn readers_never_lock_the_file() {
        // A log writer must be able to keep writing, rename and delete the
        // file while it is being followed.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.log");
        let mut writer = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
            .unwrap();
        writer.write_all(b"one\n").unwrap();
        let mut t = Tailer::new(&p);
        assert_eq!(texts(&t.poll()), ["one"]);
        writer.write_all(b"two\n").unwrap();
        assert_eq!(texts(&t.poll()), ["two"]);
        // Even while one of our reads has the file open (every reader
        // uses File::open, which on Windows shares read, write and delete),
        // the writer can keep writing, rename it and delete it.
        let reader = File::open(&p).unwrap();
        writer.write_all(b"three\n").unwrap();
        drop(writer);
        let old = dir.path().join("a.log.1");
        fs::rename(&p, &old).unwrap();
        fs::write(&p, "fresh\n").unwrap();
        fs::remove_file(&old).unwrap();
        drop(reader);
        assert_eq!(texts(&t.poll()), ["fresh"]);
    }

    #[test]
    fn partial_line_waits_for_newline() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.log");
        fs::write(&p, "par").unwrap();
        let mut t = Tailer::new(&p);
        assert!(texts(&t.poll()).is_empty());
        append(&p, b"tial\nnext");
        assert_eq!(texts(&t.poll()), ["partial"]);
        append(&p, b"\n");
        assert_eq!(texts(&t.poll()), ["next"]);
    }

    #[test]
    fn truncation_resets() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.log");
        fs::write(&p, "old line one\nold line two\n").unwrap();
        let mut t = Tailer::new(&p);
        t.poll();
        fs::write(&p, "new\n").unwrap();
        let u = t.poll();
        assert_eq!(u[0], Update::Reset);
        assert_eq!(lines(&u), [(1, "new".into(), false)]);
    }

    #[test]
    fn replaced_file_resets_even_if_longer() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.log");
        fs::write(&p, "first file\n").unwrap();
        let mut t = Tailer::new(&p);
        t.poll();
        fs::write(&p, "second file is longer\nand has two lines\n").unwrap();
        let u = t.poll();
        assert_eq!(u[0], Update::Reset);
        assert_eq!(texts(&u), ["second file is longer", "and has two lines"]);
    }

    #[test]
    fn rename_rotation_follows_the_new_file() {
        // app.log is renamed to app.log.0 and a fresh app.log is started,
        // possibly a moment later.
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("app.log");
        fs::write(
            &p,
            "before rotation
",
        )
        .unwrap();
        let mut t = Tailer::new(&p);
        t.poll();
        fs::rename(&p, dir.path().join("app.log.0")).unwrap();
        let gap = t.poll();
        assert!(texts(&gap).is_empty());
        fs::write(
            &p,
            "after rotation
",
        )
        .unwrap();
        let u = t.poll();
        assert!(u.contains(&Update::Reset), "{u:?}");
        assert_eq!(lines(&u), [(1, "after rotation".into(), false)]);
        append(&p, b"more\n");
        assert_eq!(lines(&t.poll()), [(2, "more".into(), false)]);
    }

    #[test]
    fn big_file_loads_only_the_end_with_right_line_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.log");
        let content: String = (1..=100).map(|i| format!("line {i:03}\n")).collect();
        fs::write(&p, &content).unwrap();
        // Each line is 9 bytes; 40 bytes lands mid-line, so 4 lines remain.
        let mut t = Tailer::with_initial_bytes(&p, 40);
        let got = lines(&t.poll());
        assert_eq!(got.len(), 4);
        assert_eq!(got[0], (97, "line 097".into(), true));
        assert_eq!(got[3], (100, "line 100".into(), true));
    }

    #[test]
    fn big_utf16_file_loads_only_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("w.log");
        let mut bytes = vec![0xFF, 0xFE];
        let content: String = (1..=100).map(|i| format!("lïne {i:03}\n")).collect();
        for unit in content.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&p, &bytes).unwrap();
        // Each line is 18 bytes; 81 bytes is mid-character and mid-line.
        let mut t = Tailer::with_initial_bytes(&p, 81);
        let got = lines(&t.poll());
        assert_eq!(got.len(), 4, "{got:?}");
        assert_eq!(got[0], (97, "lïne 097".into(), true));
        assert_eq!(got[3], (100, "lïne 100".into(), true));
    }

    #[test]
    fn a_huge_burst_or_replacement_keeps_only_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.log");
        fs::write(&p, "line 001\npart").unwrap();
        let mut t = Tailer::with_initial_bytes(&p, 40);
        assert_eq!(lines(&t.poll()), [(1, "line 001".into(), true)]);
        // The partial "part" line ends in the burst and is line 2.
        let burst: String = (3..=100).map(|i| format!("line {i:03}\n")).collect();
        append(&p, format!("ial\n{burst}").as_bytes());
        let got = lines(&t.poll());
        assert_eq!(got.len(), 4, "{got:?}");
        assert_eq!(got[0], (97, "line 097".into(), false));
        assert_eq!(got[3], (100, "line 100".into(), false));

        // Replaced by a different, bigger file: start again near its end.
        let content: String = (1..=200).map(|i| format!("next {i:03}\n")).collect();
        fs::write(&p, &content).unwrap();
        let u = t.poll();
        assert_eq!(u[0], Update::Reset);
        let got = lines(&u);
        assert_eq!(got.len(), 4, "{got:?}");
        assert_eq!(got[3].0, 200);
        assert_eq!(got[3].1, "next 200");
    }

    #[test]
    fn utf16_files_are_decoded() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("w.log");
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "héllo\r\nwörld\r\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&p, &bytes).unwrap();
        let mut t = Tailer::new(&p);
        assert_eq!(texts(&t.poll()), ["héllo", "wörld"]);
        let mut more = Vec::new();
        for unit in "again\r\n".encode_utf16() {
            more.extend_from_slice(&unit.to_le_bytes());
        }
        append(&p, &more);
        assert_eq!(texts(&t.poll()), ["again"]);
    }

    #[test]
    fn legacy_encoding() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.log");
        fs::write(&p, b"caf\xe9 cr\xe8me\n").unwrap();
        let mut t = Tailer::new(&p).with_encoding(encoding_rs::WINDOWS_1252);
        assert_eq!(texts(&t.poll()), ["café crème"]);
    }

    #[test]
    fn utf8_split_across_reads() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.log");
        let s = "café\n".as_bytes();
        fs::write(&p, &s[..4]).unwrap(); // ends inside "é"
        let mut t = Tailer::new(&p);
        t.poll();
        append(&p, &s[4..]);
        assert_eq!(texts(&t.poll()), ["café"]);
    }

    #[test]
    fn missing_file_reports_once_then_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("later.log");
        let mut t = Tailer::new(&p);
        assert!(matches!(t.poll()[..], [Update::Error(_)]));
        assert!(t.poll().is_empty());
        fs::write(&p, "here now\n").unwrap();
        assert_eq!(texts(&t.poll()), ["here now"]);
    }
}
