//! The lines held for one followed file, with an optional filter that hides
//! the lines that don't match, and searching within what's shown.

use std::collections::VecDeque;

use grep_matcher::Matcher;
use grep_regex::RegexMatcher;

pub struct Filter {
    pub matcher: RegexMatcher,
    /// Show the lines that do *not* match.
    pub invert: bool,
}

impl Filter {
    fn keeps(&self, text: &str) -> bool {
        is_match(&self.matcher, text) != self.invert
    }
}

pub fn is_match(matcher: &RegexMatcher, text: &str) -> bool {
    matcher.is_match(text.as_bytes()).unwrap_or(false)
}

#[derive(Default)]
pub struct LineBuffer {
    /// (line number, text). Line numbers are consecutive.
    lines: VecDeque<(u64, String)>,
    filter: Option<Filter>,
    /// Line numbers that pass the filter, in order. Unused without a filter.
    view: Vec<u64>,
    /// Index into `view` of the first entry still in `lines`.
    view_start: usize,
    /// Rough memory used by `lines`, from `line_cost`.
    bytes: usize,
}

/// Most memory one tab's lines may use; older lines are dropped past this,
/// so a log with very long lines can't use up the machine's memory.
pub const MAX_BYTES: usize = 128 * 1024 * 1024;

/// Memory one held line uses: its text plus bookkeeping.
fn line_cost(text: &str) -> usize {
    text.len() + 48
}

impl LineBuffer {
    pub fn total(&self) -> usize {
        self.lines.len()
    }

    /// Number of lines shown (after filtering).
    pub fn len(&self) -> usize {
        match self.filter {
            Some(_) => self.view.len() - self.view_start,
            None => self.lines.len(),
        }
    }

    pub fn is_filtered(&self) -> bool {
        self.filter.is_some()
    }

    fn by_number(&self, number: u64) -> Option<&(u64, String)> {
        let first = self.lines.front()?.0;
        self.lines.get(number.checked_sub(first)? as usize)
    }

    /// The `i`th shown line.
    pub fn get(&self, i: usize) -> Option<&(u64, String)> {
        match self.filter {
            Some(_) => self.by_number(*self.view.get(self.view_start + i)?),
            None => self.lines.get(i),
        }
    }

    /// Position among the shown lines of line `number`, if it is shown.
    pub fn position(&self, number: u64) -> Option<usize> {
        match self.filter {
            Some(_) => self.view[self.view_start..].binary_search(&number).ok(),
            None => {
                let first = self.lines.front()?.0;
                let i = number.checked_sub(first)? as usize;
                (i < self.lines.len()).then_some(i)
            }
        }
    }

    /// The shown line closest to line `number`: itself if shown, else the
    /// next shown line after it, else the last one.
    pub fn nearest_shown(&self, number: u64) -> Option<u64> {
        let len = self.len();
        if len == 0 {
            return None;
        }
        let pos = match self.filter {
            Some(_) => match self.view[self.view_start..].binary_search(&number) {
                Ok(p) | Err(p) => p,
            },
            None => {
                let first = self.lines.front()?.0;
                number.saturating_sub(first) as usize
            }
        };
        self.get(pos.min(len - 1)).map(|(n, _)| *n)
    }

    pub fn push(&mut self, number: u64, text: String) {
        if let Some(f) = &self.filter
            && f.keeps(&text)
        {
            self.view.push(number);
        }
        self.bytes += line_cost(&text);
        self.lines.push_back((number, text));
    }

    /// Drops the oldest lines so at most `max` remain, using at most
    /// `MAX_BYTES` of memory.
    pub fn trim(&mut self, max: usize) {
        self.trim_to(max, MAX_BYTES);
    }

    fn trim_to(&mut self, max: usize, max_bytes: usize) {
        let mut excess = self.lines.len().saturating_sub(max);
        let mut bytes = self.bytes;
        for (_, text) in self.lines.iter().take(excess) {
            bytes -= line_cost(text);
        }
        while bytes > max_bytes && excess < self.lines.len() {
            bytes -= line_cost(&self.lines[excess].1);
            excess += 1;
        }
        if excess == 0 {
            return;
        }
        self.bytes = bytes;
        self.lines.drain(..excess);
        let first = self.lines.front().map_or(u64::MAX, |l| l.0);
        while self.view.get(self.view_start).is_some_and(|&n| n < first) {
            self.view_start += 1;
        }
        // Compact now and then rather than on every trim.
        if self.view_start > 4096 && self.view_start > self.view.len() / 2 {
            self.view.drain(..self.view_start);
            self.view_start = 0;
        }
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.bytes = 0;
        self.view.clear();
        self.view_start = 0;
    }

    pub fn set_filter(&mut self, filter: Option<Filter>) {
        self.view.clear();
        self.view_start = 0;
        if let Some(f) = &filter {
            self.view = self
                .lines
                .iter()
                .filter(|(_, t)| f.keeps(t))
                .map(|(n, _)| *n)
                .collect();
        }
        self.filter = filter;
    }

    /// The next shown line after (or before) line `from` that `matcher`
    /// matches, wrapping around. With no `from`, starts at the top (or bottom).
    pub fn find(&self, matcher: &RegexMatcher, from: Option<u64>, forward: bool) -> Option<u64> {
        let len = self.len();
        if len == 0 {
            return None;
        }
        let start = match from.and_then(|n| self.position(n)) {
            Some(p) if forward => p + 1,
            Some(p) => p + len - 1,
            None if forward => 0,
            None => len - 1,
        };
        (0..len)
            .map(|k| {
                if forward {
                    (start + k) % len
                } else {
                    (start + len - k) % len
                }
            })
            .filter_map(|i| self.get(i))
            .find(|(_, t)| is_match(matcher, t))
            .map(|(n, _)| *n)
    }

    /// How many shown lines `matcher` matches.
    pub fn count(&self, matcher: &RegexMatcher) -> usize {
        (0..self.len())
            .filter_map(|i| self.get(i))
            .filter(|(_, t)| is_match(matcher, t))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::{SearchOptions, build_matcher};

    fn matcher(p: &str) -> RegexMatcher {
        build_matcher(&SearchOptions {
            pattern: p.into(),
            ..Default::default()
        })
        .unwrap()
    }

    fn buffer(lines: &[&str]) -> LineBuffer {
        let mut b = LineBuffer::default();
        for (i, l) in lines.iter().enumerate() {
            b.push(i as u64 + 1, l.to_string());
        }
        b
    }

    fn shown(b: &LineBuffer) -> Vec<u64> {
        (0..b.len()).map(|i| b.get(i).unwrap().0).collect()
    }

    #[test]
    fn filter_shows_matching_and_follows_new_lines() {
        let mut b = buffer(&["a error", "b ok", "c error"]);
        b.set_filter(Some(Filter {
            matcher: matcher("error"),
            invert: false,
        }));
        assert_eq!(shown(&b), [1, 3]);
        b.push(4, "d ok".into());
        b.push(5, "e ERROR".into());
        assert_eq!(shown(&b), [1, 3, 5]);
        assert_eq!(b.position(5), Some(2));
        assert_eq!(b.position(4), None);

        b.set_filter(Some(Filter {
            matcher: matcher("error"),
            invert: true,
        }));
        assert_eq!(shown(&b), [2, 4]);

        b.set_filter(None);
        assert_eq!(shown(&b), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn trimming_drops_old_lines_from_the_filtered_view() {
        let mut b = buffer(&["x", "y", "x", "y", "x"]);
        b.set_filter(Some(Filter {
            matcher: matcher("x"),
            invert: false,
        }));
        b.trim(3);
        assert_eq!(b.total(), 3);
        assert_eq!(shown(&b), [3, 5]);
        b.trim(0);
        assert_eq!(b.len(), 0);
    }

    #[test]
    fn trimming_keeps_memory_bounded() {
        let mut b = buffer(&["aaaa", "bb", "cccccc", "d"]);
        let cost = |t: &str| line_cost(t);
        b.trim_to(10, cost("cccccc") + cost("d"));
        assert_eq!(b.total(), 2);
        assert_eq!(b.get(0).map(|l| l.0), Some(3));
        assert_eq!(b.bytes, cost("cccccc") + cost("d"));
        b.trim_to(10, 0);
        assert_eq!(b.total(), 0);
        assert_eq!(b.bytes, 0);
    }

    #[test]
    fn nearest_shown_line() {
        let mut b = buffer(&["a", "x", "b", "x", "c"]);
        assert_eq!(b.nearest_shown(3), Some(3));
        assert_eq!(b.nearest_shown(0), Some(1));
        assert_eq!(b.nearest_shown(99), Some(5));
        b.set_filter(Some(Filter {
            matcher: matcher("x"),
            invert: false,
        }));
        assert_eq!(b.nearest_shown(3), Some(4));
        assert_eq!(b.nearest_shown(2), Some(2));
        assert_eq!(b.nearest_shown(5), Some(4));
        assert_eq!(LineBuffer::default().nearest_shown(1), None);
    }

    #[test]
    fn find_wraps_both_ways() {
        let b = buffer(&["hit", "miss", "hit", "miss"]);
        let m = matcher("hit");
        assert_eq!(b.find(&m, None, true), Some(1));
        assert_eq!(b.find(&m, Some(1), true), Some(3));
        assert_eq!(b.find(&m, Some(3), true), Some(1));
        assert_eq!(b.find(&m, None, false), Some(3));
        assert_eq!(b.find(&m, Some(3), false), Some(1));
        assert_eq!(b.find(&m, Some(1), false), Some(3));
        assert_eq!(b.find(&matcher("none"), None, true), None);
        assert_eq!(b.count(&m), 2);
    }

    #[test]
    fn find_searches_only_shown_lines() {
        let mut b = buffer(&["apple pie", "apple tart", "pear pie"]);
        b.set_filter(Some(Filter {
            matcher: matcher("pie"),
            invert: false,
        }));
        let m = matcher("apple");
        assert_eq!(b.find(&m, None, true), Some(1));
        assert_eq!(b.find(&m, Some(1), true), Some(1));
        assert_eq!(b.count(&m), 1);
    }
}
