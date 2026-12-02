//! Writing search results to a file.

use std::io::{self, Write};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    /// `path:line:text`, like grep's output.
    Text,
    /// Comma-separated values with a header row.
    Csv,
    /// Just the matching lines.
    LinesOnly,
}

pub fn write<'a>(
    out: &mut impl Write,
    format: Format,
    rows: impl Iterator<Item = (&'a Path, u64, &'a str)>,
) -> io::Result<()> {
    if format == Format::Csv {
        writeln!(out, "File,Line,Text")?;
    }
    for (path, line, text) in rows {
        match format {
            Format::Text => writeln!(out, "{}:{line}:{text}", path.display())?,
            Format::LinesOnly => writeln!(out, "{text}")?,
            Format::Csv => writeln!(
                out,
                "{},{line},{}",
                csv_field(&path.display().to_string()),
                csv_field(text)
            )?,
        }
    }
    out.flush()
}

fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(format: Format) -> String {
        let p = Path::new("logs/a.log");
        let rows = vec![(p, 3, "plain"), (p, 10, "has, \"quotes\"")];
        let mut out = Vec::new();
        write(&mut out, format, rows.into_iter()).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn text_format() {
        let p = Path::new("logs/a.log").display().to_string();
        assert_eq!(
            render(Format::Text),
            format!("{p}:3:plain\n{p}:10:has, \"quotes\"\n")
        );
    }

    #[test]
    fn csv_format_quotes_when_needed() {
        let p = Path::new("logs/a.log").display().to_string();
        assert_eq!(
            render(Format::Csv),
            format!("File,Line,Text\n{p},3,plain\n{p},10,\"has, \"\"quotes\"\"\"\n")
        );
    }

    #[test]
    fn lines_only() {
        assert_eq!(render(Format::LinesOnly), "plain\nhas, \"quotes\"\n");
    }
}
