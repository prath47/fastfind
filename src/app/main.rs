//! FastFind: the Windows app. A search window that shows results as you type.

// No console window behind the app in release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![allow(non_snake_case)]

#[cfg(windows)]
mod platform;
#[cfg(windows)]
mod ui;

#[cfg(windows)]
fn main() -> eframe::Result {
    let icon = eframe::egui::IconData {
        rgba: include_bytes!("../../assets/icon_64.rgba").to_vec(),
        width: 64,
        height: 64,
    };
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("FastFind")
            .with_inner_size([1040.0, 660.0])
            .with_min_inner_size([620.0, 380.0])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "FastFind",
        options,
        Box::new(|cc| {
            ui::setup_fonts(&cc.egui_ctx);
            Ok(Box::new(ui::App::new(cc.egui_ctx.clone())))
        }),
    )
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The FastFind app is Windows-only. Use fastfind-cli on this system.");
    std::process::exit(1);
}
