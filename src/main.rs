// Hide the console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod encoding;
mod export;
mod follow;
mod grep_ui;
mod highlight;
mod live;
mod look;
mod newest;
mod portable;
mod rules_ui;
mod search;
mod sound;
mod system;
mod tail;
mod tail_buffer;
mod tail_ui;
mod viewer;
mod wrap;

fn main() -> eframe::Result<()> {
    let paths = app::paths_from_args(std::env::args_os().skip(1));
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Greptail")
            .with_inner_size([1100.0, 700.0])
            .with_min_inner_size([500.0, 300.0]),
        persistence_path: portable::settings_path(),
        ..Default::default()
    };
    eframe::run_native(
        "Greptail",
        options,
        Box::new(|cc| Ok(Box::new(app::GreptailApp::new(cc, paths)))),
    )
}
