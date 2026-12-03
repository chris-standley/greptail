//! The file viewer under the Grep results: the lines around the selected
//! match, read in the background, scrollable through the rest of the file.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};

use crate::search::Stoppable;

use eframe::egui::{self, RichText};
use grep_regex::RegexMatcher;

use crate::grep_ui::{MATCH_BG, highlight_job};

/// Lines kept either side of the match. Smaller files are kept whole.
const WINDOW: u64 = 50_000;

/// Where the lines come from.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    File(PathBuf),
    /// A .gz file, read decompressed.
    Gz(PathBuf),
    /// A member of a .zip file.
    Zip(PathBuf, String),
}

/// Lines read from a file, around a line of interest.
#[derive(Debug, Default, PartialEq)]
pub struct Loaded {
    /// Line number of `lines[0]`.
    pub first: u64,
    pub lines: Vec<String>,
    /// Lines in the whole file.
    pub total: u64,
}

/// Reads the lines within `WINDOW` of line `around` (1-based). The file is
/// streamed, so only those lines are held in memory, and lines longer than
/// `MAX_LINE_BYTES` are cut.
pub fn load(
    source: &Source,
    around: u64,
    encoding: &'static encoding_rs::Encoding,
    stop: &AtomicBool,
) -> std::io::Result<Loaded> {
    let stopped = || stop.load(Ordering::Relaxed);
    let open = |p: &Path| {
        std::fs::File::open(p).map(|f| Stoppable {
            inner: f,
            stopped: &stopped,
        })
    };
    match source {
        Source::File(p) => read_lines(BufReader::new(open(p)?), around, encoding),
        Source::Gz(p) => read_lines(
            BufReader::new(flate2::read::MultiGzDecoder::new(BufReader::new(open(p)?))),
            around,
            encoding,
        ),
        Source::Zip(p, member) => {
            let mut zip = zip::ZipArchive::new(BufReader::new(std::fs::File::open(p)?))
                .map_err(std::io::Error::other)?;
            let entry = zip.by_name(member).map_err(std::io::Error::other)?;
            let entry = Stoppable {
                inner: entry,
                stopped: &stopped,
            };
            read_lines(BufReader::new(entry), around, encoding)
        }
    }
}

/// Lines longer than this are cut.
const MAX_LINE_BYTES: usize = crate::tail::MAX_LINE_BYTES;

fn read_lines(
    mut reader: impl BufRead,
    around: u64,
    encoding: &'static encoding_rs::Encoding,
) -> std::io::Result<Loaded> {
    let head = reader.fill_buf()?;
    let utf16 = match head {
        [0xFF, 0xFE, ..] => Some(encoding_rs::UTF_16LE),
        [0xFE, 0xFF, ..] => Some(encoding_rs::UTF_16BE),
        _ => None,
    };
    match utf16 {
        // Turned into UTF-8 as it streams past.
        Some(enc) => window(
            BufReader::new(Utf16Reader::new(reader, enc)),
            around,
            encoding_rs::UTF_8,
        ),
        None => window(reader, around, encoding),
    }
}

/// Most memory the lines shown around a result may use.
const MAX_BYTES: usize = 64 * 1024 * 1024;

/// Keeps the lines near `around` from a stream of 8-bit or UTF-8 text.
fn window(
    mut reader: impl BufRead,
    around: u64,
    encoding: &'static encoding_rs::Encoding,
) -> std::io::Result<Loaded> {
    let keep = around.saturating_sub(WINDOW).max(1)..=around.saturating_add(WINDOW);
    let mut out = Loaded {
        first: *keep.start(),
        ..Default::default()
    };
    let mut lines = std::collections::VecDeque::new();
    let mut bytes_held = 0;
    let mut full = false;
    let mut buf = Vec::new();
    let mut n = 0;
    loop {
        buf.clear();
        let wanted = keep.contains(&(n + 1)) && !full;
        if !next_line(&mut reader, &mut buf, wanted)? {
            break;
        }
        n += 1;
        out.total = n;
        if !wanted {
            continue;
        }
        let mut bytes = buf.as_slice();
        if n == 1 {
            bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        }
        while let [rest @ .., b'\n' | b'\r'] = bytes {
            bytes = rest;
        }
        let text = if encoding == encoding_rs::UTF_8 {
            String::from_utf8_lossy(bytes)
        } else {
            encoding.decode_without_bom_handling(bytes).0
        };
        let text = crate::tail::cap_line(&text).to_owned();
        // Long lines: keep at most `MAX_BYTES`, half of it before the line.
        bytes_held += text.len() + 32;
        lines.push_back(text);
        if n < around {
            while bytes_held > MAX_BYTES / 2 && lines.len() > 1 {
                bytes_held -= lines.pop_front().map_or(0, |l| l.len() + 32);
                out.first += 1;
            }
        } else if bytes_held > MAX_BYTES {
            full = true;
        }
    }
    out.lines = lines.into();
    Ok(out)
}

/// Reads one line, keeping at most `MAX_LINE_BYTES` of it in `buf` (none if
/// `keep` is false). False at the end of the input.
fn next_line(reader: &mut impl BufRead, buf: &mut Vec<u8>, keep: bool) -> std::io::Result<bool> {
    let mut any = false;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(any);
        }
        any = true;
        let (take, done) = match memchr::memchr(b'\n', chunk) {
            Some(i) => (i + 1, true),
            None => (chunk.len(), false),
        };
        if keep && buf.len() < MAX_LINE_BYTES {
            let room = MAX_LINE_BYTES - buf.len();
            buf.extend_from_slice(&chunk[..take.min(room)]);
        }
        reader.consume(take);
        if done {
            return Ok(true);
        }
    }
}

/// Decodes a UTF-16 stream (with its byte-order mark) to UTF-8 as it is read.
struct Utf16Reader<R> {
    inner: R,
    decoder: encoding_rs::Decoder,
    out: Vec<u8>,
    pos: usize,
    done: bool,
}

impl<R: BufRead> Utf16Reader<R> {
    fn new(inner: R, enc: &'static encoding_rs::Encoding) -> Self {
        Self {
            inner,
            decoder: enc.new_decoder_with_bom_removal(),
            out: Vec::new(),
            pos: 0,
            done: false,
        }
    }
}

impl<R: BufRead> Read for Utf16Reader<R> {
    fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
        while self.pos == self.out.len() && !self.done {
            let src = self.inner.fill_buf()?;
            let last = src.is_empty();
            self.out.clear();
            self.pos = 0;
            self.out.resize(
                self.decoder
                    .max_utf8_buffer_length(src.len())
                    .unwrap_or(src.len() * 3 + 16),
                0,
            );
            let (_, read, written, _) = self.decoder.decode_to_utf8(src, &mut self.out, last);
            self.out.truncate(written);
            self.inner.consume(read);
            self.done = last;
        }
        let n = dst.len().min(self.out.len() - self.pos);
        dst[..n].copy_from_slice(&self.out[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// What the viewer shows: the selected match and the file around it.
pub struct Viewer {
    source: Source,
    line: u64,
    title: String,
    state: State,
    /// Scroll to the match on the next frame.
    scroll: bool,
    /// Tells the loading thread to give up, once this viewer is gone.
    stop: Arc<AtomicBool>,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

enum State {
    Loading(Receiver<std::io::Result<Loaded>>),
    Ready(Loaded),
    Failed(String),
}

impl Viewer {
    pub fn new(
        source: Source,
        line: u64,
        title: String,
        encoding: &str,
        ctx: &egui::Context,
    ) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let enc = crate::encoding::for_label(encoding);
        let ctx = ctx.clone();
        let s = source.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            crate::system::lower_thread_priority();
            let loaded = load(&s, line, enc, &stopped);
            if !stopped.load(Ordering::Relaxed) {
                let _ = tx.send(loaded);
                ctx.request_repaint();
            }
        });
        Self {
            source,
            line,
            title,
            state: State::Loading(rx),
            scroll: true,
            stop,
        }
    }

    /// Whether this viewer shows `line` of `source`. Lines of the same file
    /// that are already loaded just scroll.
    pub fn retarget(&mut self, source: &Source, line: u64, title: String) -> bool {
        if *source != self.source {
            return false;
        }
        if let State::Ready(l) = &self.state
            && !(l.first..l.first + l.lines.len() as u64).contains(&line)
        {
            return false;
        }
        if self.line != line {
            self.line = line;
            self.title = title;
            self.scroll = true;
        }
        true
    }

    fn poll(&mut self) {
        if let State::Loading(rx) = &self.state {
            self.state = match rx.try_recv() {
                Ok(Ok(l)) => State::Ready(l),
                Ok(Err(e)) => State::Failed(format!("Can't read the file: {e}")),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => State::Failed("Can't read the file".into()),
            };
        }
    }

    /// A resizable pane at the bottom of `ui`. True if Hide was clicked.
    pub fn ui(&mut self, ui: &mut egui::Ui, matcher: Option<&RegexMatcher>) -> bool {
        let mut hide = false;
        self.poll();
        egui::Panel::bottom("grep_viewer")
            .resizable(true)
            .default_size(220.0)
            .min_size(60.0)
            .show(ui, |ui| {
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    hide = ui
                        .small_button("Hide")
                        .on_hover_text("Hide this pane (show it again with Show file)")
                        .clicked();
                    ui.weak(&self.title);
                    if let State::Ready(l) = &self.state {
                        if let Some(text) = line_text(l, self.line)
                            && ui.small_button("Copy line").clicked()
                        {
                            ui.ctx().copy_text(text.to_owned());
                        }
                        if ui
                            .small_button("Back to match")
                            .on_hover_text("Scroll back to the selected line")
                            .clicked()
                        {
                            self.scroll = true;
                        }
                        let shown = l.lines.len() as u64;
                        if shown < l.total {
                            ui.weak(format!(
                                "showing lines {}–{} of {}",
                                l.first,
                                l.first + shown - 1,
                                crate::grep_ui::fmt_count(l.total)
                            ));
                        }
                    }
                });
                match &self.state {
                    State::Loading(_) => {
                        ui.weak("Loading…");
                        ui.allocate_space(ui.available_size());
                    }
                    State::Failed(e) => {
                        ui.colored_label(ui.visuals().error_fg_color, e);
                        ui.allocate_space(ui.available_size());
                    }
                    State::Ready(l) => {
                        let scroll = std::mem::take(&mut self.scroll);
                        lines_ui(ui, l, self.line, matcher, scroll);
                    }
                }
            });
        hide
    }
}

fn line_text(l: &Loaded, line: u64) -> Option<&str> {
    let i = line.checked_sub(l.first)?;
    l.lines.get(usize::try_from(i).ok()?).map(String::as_str)
}

fn lines_ui(
    ui: &mut egui::Ui,
    l: &Loaded,
    target: u64,
    matcher: Option<&RegexMatcher>,
    scroll: bool,
) {
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
    ui.spacing_mut().item_spacing.y = 2.0;
    let spacing = 2.0;
    let digits = (l.first + l.lines.len() as u64).to_string().len();
    let text_color = ui.visuals().text_color();
    let weak = ui.visuals().weak_text_color();
    let selected_bg = ui.visuals().selection.bg_fill;
    let selected_text = ui.visuals().selection.stroke.color;
    let mut area = egui::ScrollArea::both().auto_shrink(false);
    if scroll && let Some(i) = target.checked_sub(l.first) {
        // Put the match about a third of the way down.
        let above = (ui.available_height() / 3.0).max(0.0);
        let y = i as f32 * (row_height + spacing) - above;
        area = area.vertical_scroll_offset(y.max(0.0));
    }
    area.show_rows(ui, row_height, l.lines.len(), |ui, range| {
        for i in range {
            let n = l.first + i as u64;
            let text = &l.lines[i];
            ui.horizontal(|ui| {
                let is_target = n == target;
                if is_target {
                    let rect = egui::Rect::from_min_size(
                        ui.cursor().min,
                        egui::vec2(ui.available_width().max(ui.clip_rect().width()), row_height),
                    );
                    ui.painter()
                        .rect_filled(rect.expand2(egui::vec2(2.0, 1.0)), 0.0, selected_bg);
                }
                // Not selectable, so copying lines copies only their text.
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{n:>digits$}"))
                            .font(font.clone())
                            .color(if is_target { selected_text } else { weak }),
                    )
                    .selectable(false),
                );
                let ranges = matcher
                    .map(|m| crate::search::match_ranges(m, text))
                    .unwrap_or_default();
                let color = if is_target { selected_text } else { text_color };
                let job = highlight_job(text, &ranges, font.clone(), color, MATCH_BG);
                ui.add(egui::Label::new(job).extend().selectable(true));
            });
        }
    });
}

/// The viewer source for a result in `path`, shown as `shown`.
pub fn source_for(path: &Path, shown: &Path) -> Source {
    if let Ok(member) = shown.strip_prefix(path)
        && !member.as_os_str().is_empty()
    {
        let member = member.to_string_lossy().replace('\\', "/");
        return Source::Zip(path.to_owned(), member);
    }
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gz"))
    {
        Source::Gz(path.to_owned())
    } else {
        Source::File(path.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(n: u64) -> String {
        (1..=n).map(|i| format!("line {i}\n")).collect()
    }

    #[test]
    fn small_files_are_read_whole() {
        let l = read_lines(lines(5).as_bytes(), 3, encoding_rs::UTF_8).unwrap();
        assert_eq!(l.first, 1);
        assert_eq!(l.total, 5);
        assert_eq!(l.lines.len(), 5);
        assert_eq!(line_text(&l, 3), Some("line 3"));
    }

    #[test]
    fn big_files_keep_a_window_around_the_line() {
        let text = lines(WINDOW * 3);
        let l = read_lines(text.as_bytes(), WINDOW * 2, encoding_rs::UTF_8).unwrap();
        assert_eq!(l.first, WINDOW);
        assert_eq!(l.total, WINDOW * 3);
        assert_eq!(l.lines.len() as u64, WINDOW * 2 + 1);
        assert_eq!(
            line_text(&l, WINDOW * 2).unwrap(),
            format!("line {}", WINDOW * 2)
        );
    }

    #[test]
    fn long_lines_keep_memory_bounded() {
        let long = "y".repeat(crate::tail::MAX_LINE_BYTES);
        let text: String = (1..=130).map(|i| format!("{i} {long}\n")).collect();
        let l = read_lines(text.as_bytes(), 65, encoding_rs::UTF_8).unwrap();
        assert_eq!(l.total, 130);
        let held: usize = l.lines.iter().map(String::len).sum();
        assert!(held <= MAX_BYTES + crate::tail::MAX_LINE_BYTES, "{held}");
        assert!(l.lines.len() < 130);
        assert!(line_text(&l, 65).unwrap().starts_with("65 y"));
        assert!(line_text(&l, 64).unwrap().starts_with("64 y"));
        assert!(line_text(&l, 66).unwrap().starts_with("66 y"));
    }

    #[test]
    fn crlf_bom_and_utf16() {
        let l = read_lines(&b"\xEF\xBB\xBFone\r\ntwo"[..], 1, encoding_rs::UTF_8).unwrap();
        assert_eq!(l.lines, ["one", "two"]);
        let mut utf16 = vec![0xFF, 0xFE];
        for u in "a\r\nb\n".encode_utf16() {
            utf16.extend(u.to_le_bytes());
        }
        let l = read_lines(&utf16[..], 1, encoding_rs::UTF_8).unwrap();
        assert_eq!(l.lines, ["a", "b"]);
        let l = read_lines(&b"caf\xE9\n"[..], 1, encoding_rs::WINDOWS_1252).unwrap();
        assert_eq!(l.lines, ["café"]);
    }

    #[test]
    fn endless_lines_are_cut() {
        let mut text = vec![b'x'; MAX_LINE_BYTES * 3];
        text.extend_from_slice(b"\nnext\n");
        let l = read_lines(&text[..], 1, encoding_rs::UTF_8).unwrap();
        assert_eq!(l.total, 2);
        assert_eq!(l.lines[0].len(), MAX_LINE_BYTES);
        assert_eq!(l.lines[1], "next");
    }

    #[test]
    fn sources() {
        let p = Path::new("/logs/a.zip");
        assert_eq!(
            source_for(p, &p.join("dir/b.log")),
            Source::Zip(p.into(), "dir/b.log".into())
        );
        assert_eq!(
            source_for(Path::new("/x.log.gz"), Path::new("/x.log.gz")),
            Source::Gz("/x.log.gz".into())
        );
    }
}
