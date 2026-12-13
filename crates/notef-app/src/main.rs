#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

//! Binary entrypoint for the NoteF native desktop application.

use std::path::PathBuf;
use std::sync::Arc;

use egui::{IconData, ViewportBuilder};
use notef_app::launch::{load_last_vault, resolve_launch_target};
use notef_app::NoteFApp;

const APP_ICON_RGBA: &[u8] = include_bytes!("../assets/notef.rgba");
const APP_ICON_SIDE: u32 = 64;

fn main() -> eframe::Result<()> {
    let cli_arg = std::env::args_os().nth(1).map(PathBuf::from);
    let launch = resolve_launch_target(cli_arg.as_deref(), load_last_vault());

    let mut viewport = ViewportBuilder::default()
        .with_app_id("in.utiloom.notef")
        .with_title("NoteF")
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([840.0, 560.0]);

    if APP_ICON_RGBA.len() == (APP_ICON_SIDE * APP_ICON_SIDE * 4) as usize {
        viewport = viewport.with_icon(Arc::new(IconData {
            rgba: APP_ICON_RGBA.to_vec(),
            width: APP_ICON_SIDE,
            height: APP_ICON_SIDE,
        }));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "NoteF",
        native_options,
        Box::new(move |cc| {
            let app = NoteFApp::with_launch(cc, launch)
                .map_err(|err| -> Box<dyn std::error::Error + Send + Sync> { err.into() })?;
            Ok(Box::new(app))
        }),
    )
}
