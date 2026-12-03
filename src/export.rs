//! Writing search results to a file.

use std::io::{self, Write};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Format {
    /// `path:line:text`, like grep's output; context lines use `-`.
    Text,
    /// Comma-separated values with a header row.
    Csv,
    /// Just the matching lines.
    LinesOnly,
}

pub fn write<'a>(
    out: &mut impl Write,
    format: Format,
    rows: impl Iterator<Item = (&'a Path, u64, &'a str, bool)>,
) -> io::Result<()> {
    if format == Format::Csv {
        writeln!(out, "File,Line,Type,Text")?;
    }
    for (path, line, text, context) in rows {
        match format {
            Format::Text => {
                let sep = if context { '-' } else { ':' };
                writeln!(out, "{}{sep}{line}{sep}{text}", path.display())?
            }
            Format::LinesOnly => writeln!(out, "{text}")?,
            Format::Csv => writeln!(
                out,
                "{},{line},{},{}",
                csv_field(&path.display().to_string()),
                if context { "context" } else { "match" },
                csv_field(text)
            )?,
        }
    }
    out.flush()
}

fn csv_field(s: &str) -> String {
    // Spreadsheets run a cell starting with one of these as a formula, so a
    // log line could make Excel fetch a URL or run a command. A leading `'`
    // makes it plain text.
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{s}")
    } else {
        s.to_owned()
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(format: Format) -> String {
        let p = Path::new("logs/a.log");
        let rows = vec![
            (p, 3, "plain", false),
            (p, 10, "has, \"quotes\"", false),
            (p, 11, "after", true),
        ];
        let mut out = Vec::new();
        write(&mut out, format, rows.into_iter()).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn text_format() {
        let p = Path::new("logs/a.log").display().to_string();
        assert_eq!(
            render(Format::Text),
            format!("{p}:3:plain\n{p}:10:has, \"quotes\"\n{p}-11-after\n")
        );
    }

    #[test]
    fn csv_format_quotes_when_needed() {
        let p = Path::new("logs/a.log").display().to_string();
        assert_eq!(
            render(Format::Csv),
            format!(
                "File,Line,Type,Text\n{p},3,match,plain\n{p},10,match,\"has, \"\"quotes\"\"\"\n{p},11,context,after\n"
            )
        );
    }

    #[test]
    fn csv_cells_never_start_a_formula() {
        assert_eq!(
            csv_field("=HYPERLINK(\"http://x\")"),
            "\"'=HYPERLINK(\"\"http://x\"\")\""
        );
        assert_eq!(csv_field("+1"), "'+1");
        assert_eq!(csv_field("@SUM(A1)"), "'@SUM(A1)");
        assert_eq!(csv_field("-2+3"), "'-2+3");
        assert_eq!(csv_field("ok=1"), "ok=1");
    }

    #[test]
    fn lines_only() {
        assert_eq!(render(Format::LinesOnly), "plain\nhas, \"quotes\"\nafter\n");
    }
}
