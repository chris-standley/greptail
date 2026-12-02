//! Word wrap for the result and tail tables. Text is monospace, so the
//! number of screen lines a row needs follows from its length, which keeps
//! tables with a million rows fast.

use eframe::egui::{self, text::LayoutJob};

/// Wrap state for one table: the text column's width, measured while
/// drawing, sets how many characters fit on a screen line next frame.
#[derive(Default)]
pub struct Wrap {
    text_width: f32,
}

impl Wrap {
    /// Characters per screen line in the text column (at least 1).
    pub fn columns(&self, ui: &egui::Ui) -> usize {
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let char_width = ui.fonts_mut(|f| f.glyph_width(&font, 'M')).max(1.0);
        ((self.text_width / char_width).floor() as usize).max(1)
    }

    /// Call from inside the text cell.
    pub fn measure(&mut self, ui: &egui::Ui) {
        let w = ui.available_width();
        if (w - self.text_width).abs() > 0.5 {
            self.text_width = w;
            ui.ctx().request_repaint();
        }
    }
}

/// Screen lines needed for `text` at `columns` characters per line. Counts
/// bytes for speed, so non-ASCII text may get a spare line.
pub fn lines_for(text: &str, columns: usize) -> usize {
    text.len().div_ceil(columns).max(1)
}

/// Makes `job` wrap at any character to the cell's width.
pub fn wrap_job(job: &mut LayoutJob, ui: &egui::Ui) {
    job.wrap.max_width = ui.available_width();
    job.wrap.break_anywhere = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_counts() {
        assert_eq!(lines_for("", 80), 1);
        assert_eq!(lines_for(&"x".repeat(80), 80), 1);
        assert_eq!(lines_for(&"x".repeat(81), 80), 2);
        assert_eq!(lines_for(&"x".repeat(400), 100), 4);
    }
}
