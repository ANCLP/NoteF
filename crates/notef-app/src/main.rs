#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Binary entrypoint for the NoteF native desktop application.

use std::path::PathBuf;

use egui::ViewportBuilder;
use notef_app::NoteFApp;

fn main() -> eframe::Result<()> {
    let initial_vault = std::env::args_os().nth(1).map(PathBuf::from);

    let native_options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("NoteF")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([840.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "NoteF",
        native_options,
        Box::new(move |cc| {
            let app = NoteFApp::new(cc, initial_vault)
                .map_err(|err| -> Box<dyn std::error::Error + Send + Sync> { err.into() })?;
            Ok(Box::new(app))
        }),
    )
}
