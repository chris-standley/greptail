use eframe::egui;

#[derive(Default)]
pub struct GreptailApp {}

impl GreptailApp {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        Self::default()
    }
}

impl eframe::App for GreptailApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            ui.heading("Greptail");
            ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
        });
    }
}
