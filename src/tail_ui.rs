//! The Tail view: follow several files at once, one tab each.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use eframe::egui::{self, Color32, RichText};
use egui_extras::{Column, TableBuilder};

use crate::grep_ui::{file_menu, fmt_count};
use crate::rules_ui::Highlighting;
use crate::sound;
use crate::tail::{self, Update};

/// Lines kept per file; older ones are dropped as new ones arrive.
pub const MAX_LINES: usize = 1_000_000;

struct Tab {
    path: PathBuf,
    /// (line number, text)
    lines: VecDeque<(u64, String)>,
    rx: Receiver<Update>,
    stop: Arc<AtomicBool>,
    follow: bool,
    muted: bool,
    /// New lines arrived while another tab was shown.
    unseen: bool,
    /// An alert rule matched while another tab was shown.
    alerted: bool,
    error: Option<String>,
    resets: u32,
    selected: Option<u64>,
}

impl Tab {
    fn open(path: PathBuf, ctx: &egui::Context) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let ctx = ctx.clone();
        tail::spawn(&path, stop.clone(), tx, move || ctx.request_repaint());
        Self {
            path,
            lines: VecDeque::new(),
            rx,
            stop,
            follow: true,
            muted: false,
            unseen: false,
            alerted: false,
            error: None,
            resets: 0,
            selected: None,
        }
    }

    fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct TailView {
    tabs: Vec<Tab>,
    active: usize,
}

impl TailView {
    pub fn open_paths(&self) -> Vec<PathBuf> {
        self.tabs.iter().map(|t| t.path.clone()).collect()
    }

    /// Opens `path` in a new tab, or switches to it if it is already open.
    pub fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        if let Some(i) = self.tabs.iter().position(|t| t.path == path) {
            self.active = i;
            return;
        }
        self.tabs.push(Tab::open(path, ctx));
        self.active = self.tabs.len() - 1;
    }

    /// Reads new lines for every tab. Call every frame, even when the Tail
    /// view is hidden, so alerts still sound.
    pub fn poll(&mut self, highlighting: &Highlighting, visible: bool) {
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let shown = visible && i == self.active;
            while let Ok(update) = tab.rx.try_recv() {
                match update {
                    Update::Reset => {
                        tab.lines.clear();
                        tab.resets += 1;
                        tab.selected = None;
                    }
                    Update::Error(e) => tab.error = Some(e),
                    Update::Lines {
                        first_line,
                        lines,
                        initial,
                    } => {
                        tab.error = None;
                        let mut alert = false;
                        for (n, text) in lines.into_iter().enumerate() {
                            if !initial && highlighting.compiled.alerts_on(&text) {
                                alert = true;
                            }
                            tab.lines.push_back((first_line + n as u64, text));
                        }
                        let excess = tab.lines.len().saturating_sub(MAX_LINES);
                        tab.lines.drain(..excess);
                        if !initial && !shown {
                            tab.unseen = true;
                        }
                        if alert {
                            if !tab.muted {
                                sound::alert();
                            }
                            if !shown {
                                tab.alerted = true;
                            }
                        }
                    }
                }
            }
            if shown {
                tab.unseen = false;
                tab.alerted = false;
            }
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, highlighting: &mut Highlighting) {
        egui::Panel::top("tail_toolbar").show(ui, |ui| self.toolbar_ui(ui, highlighting));
        egui::Panel::bottom("tail_status").show(ui, |ui| self.status_ui(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            if self.tabs.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.weak("Open a file to follow it, or drop files onto this window.");
                });
                return;
            }
            self.table_ui(ui, highlighting);
        });
    }

    fn toolbar_ui(&mut self, ui: &mut egui::Ui, highlighting: &mut Highlighting) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("Open file…").clicked()
                && let Some(paths) = rfd::FileDialog::new().pick_files()
            {
                for p in paths {
                    self.open(p, ui.ctx());
                }
            }
            if ui.button("Highlighting…").clicked() {
                highlighting.editor_open = true;
            }
            if let Some(tab) = self.tabs.get_mut(self.active) {
                ui.separator();
                ui.checkbox(&mut tab.follow, "Follow")
                    .on_hover_text("Keep the newest lines in view");
                ui.checkbox(&mut tab.muted, "Mute alerts")
                    .on_hover_text("Don't beep for this file");
                if ui
                    .button("Clear")
                    .on_hover_text("Hide the lines shown so far; new lines still appear")
                    .clicked()
                {
                    tab.lines.clear();
                    tab.selected = None;
                }
            }
        });
        if !self.tabs.is_empty() {
            ui.add_space(2.0);
            self.tabs_ui(ui);
        }
        ui.add_space(2.0);
    }

    fn tabs_ui(&mut self, ui: &mut egui::Ui) {
        let mut close = None;
        egui::ScrollArea::horizontal()
            .id_salt("tail_tabs")
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, tab) in self.tabs.iter().enumerate() {
                        let mut text = RichText::new(tab.name());
                        if tab.alerted {
                            text = text
                                .color(Color32::WHITE)
                                .background_color(Color32::from_rgb(170, 30, 30));
                        } else if tab.unseen {
                            text = text.strong();
                        }
                        if tab.error.is_some() {
                            text = text.italics();
                        }
                        let r = ui
                            .selectable_label(self.active == i, text)
                            .on_hover_text(tab.path.display().to_string());
                        if r.clicked() {
                            self.active = i;
                        }
                        if r.middle_clicked() {
                            close = Some(i);
                        }
                        r.context_menu(|ui| {
                            if ui.button("Close").clicked() {
                                close = Some(i);
                            }
                            file_menu(ui, &tab.path);
                        });
                        if ui
                            .add(egui::Button::new("×").small().frame(false))
                            .on_hover_text("Close")
                            .clicked()
                        {
                            close = Some(i);
                        }
                        ui.add_space(6.0);
                    }
                });
            });
        if let Some(i) = close {
            self.tabs.remove(i);
            if self.active >= i && self.active > 0 {
                self.active -= 1;
            }
        }
    }

    fn status_ui(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let Some(tab) = self.tabs.get(self.active) else {
                ui.label(format!("{} files open", self.tabs.len()));
                return;
            };
            ui.label(tab.path.display().to_string());
            ui.separator();
            ui.label(format!("{} lines", fmt_count(tab.lines.len() as u64)));
            if tab.lines.len() >= MAX_LINES {
                ui.weak(format!(
                    "(only the newest {} are kept)",
                    fmt_count(MAX_LINES as u64)
                ));
            }
            if tab.resets > 0 {
                ui.separator();
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "File was truncated or replaced; reloaded from the start",
                );
            }
            if let Some(e) = &tab.error {
                ui.separator();
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
        });
    }

    fn table_ui(&mut self, ui: &mut egui::Ui, highlighting: &Highlighting) {
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return;
        };
        let mono = egui::TextStyle::Monospace.resolve(ui.style());
        let row_height = ui.text_style_height(&egui::TextStyle::Monospace) + 4.0;
        let text_color = ui.visuals().text_color();

        if !ui.ctx().egui_wants_keyboard_input()
            && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy)))
            && let Some(sel) = tab.selected
            && let Some((_, text)) = tab.lines.iter().find(|(n, _)| *n == sel)
        {
            ui.ctx().copy_text(text.clone());
        }

        let mut clicked = None;
        TableBuilder::new(ui)
            .id_salt(&tab.path)
            .striped(true)
            .resizable(true)
            .stick_to_bottom(tab.follow)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(70.0).at_least(40.0))
            .column(Column::remainder().clip(true))
            .header(20.0, |mut header| {
                header.col(|ui| {
                    ui.strong("Line");
                });
                header.col(|ui| {
                    ui.strong("Text");
                });
            })
            .body(|body| {
                body.rows(row_height, tab.lines.len(), |mut row| {
                    let (number, text) = &tab.lines[row.index()];
                    let selected = tab.selected == Some(*number);
                    row.set_selected(selected);
                    let style = if selected {
                        None
                    } else {
                        highlighting.compiled.style_for(text)
                    };
                    let color = style.map_or(text_color, |s| s.text);
                    let paint = |ui: &egui::Ui| {
                        if let Some(s) = style {
                            ui.painter().rect_filled(
                                ui.max_rect().expand2(egui::vec2(4.0, 2.0)),
                                0.0,
                                s.background,
                            );
                        }
                    };
                    row.col(|ui| {
                        paint(ui);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(RichText::new(number.to_string()).color(color));
                        });
                    });
                    row.col(|ui| {
                        paint(ui);
                        ui.add(
                            egui::Label::new(RichText::new(text).font(mono.clone()).color(color))
                                .truncate()
                                .selectable(false),
                        );
                    });
                    let resp = row.response();
                    if resp.clicked() || resp.secondary_clicked() {
                        clicked = Some(*number);
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Copy line").clicked() {
                            ui.ctx().copy_text(text.clone());
                        }
                    });
                });
            });
        if let Some(c) = clicked {
            tab.selected = Some(c);
        }
    }
}
