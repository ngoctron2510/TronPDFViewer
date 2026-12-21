//! Tron PDF Viewer & Editor v1.5 — Pure Rust native desktop application.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod canvas;
mod dialogs;
mod digital_signing;
mod document_tab;
mod icons;
mod pdf_engine;
mod printing;
mod qt_colors;
mod settings;
mod signatures;
mod single_instance;
mod translations;
mod translations_table;
mod utils;

use std::path::PathBuf;
use std::sync::Arc;

use egui::{FontData, FontDefinitions, FontFamily, IconData, Visuals};

use crate::app::{APP_NAME, PdfViewerApp};
use crate::utils::{egui_font_family_key, get_system_font_path};

/// Load Vietnamese-capable system TrueType fonts into egui:
/// - Default UI proportional font (`Segoe UI` / `Arial` / `DejaVu Sans`)
/// - Named font families for every selectable editor font & Bold/Italic style so the inline
///   Typewriter / Text Box editor renders with the EXACT same font as the committed PDF text!
fn install_vietnamese_fonts(ctx: &egui::Context) {
    use std::collections::HashMap;

    let mut fonts = FontDefinitions::default();
    let mut path_to_data_key: HashMap<String, String> = HashMap::new();

    let mut load_path = |path: &str| -> Option<String> {
        if let Some(existing) = path_to_data_key.get(path) {
            return Some(existing.clone());
        }
        let bytes = std::fs::read(path).ok()?;
        let data_key = format!("sysfont_{}", path_to_data_key.len());
        fonts
            .font_data
            .insert(data_key.clone(), Arc::new(FontData::from_owned(bytes)));
        path_to_data_key.insert(path.to_owned(), data_key.clone());
        Some(data_key)
    };

    // 1. Default UI proportional font with full Vietnamese coverage
    let mut ui_data_key: Option<String> = None;
    for family in ["Segoe UI", "Arial", "Tahoma", "Times New Roman", "DejaVu Sans"] {
        if let Some(path) = get_system_font_path(family, false, false)
            && let Some(key) = load_path(&path)
        {
            if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
                prop.insert(0, key.clone());
            }
            if let Some(mono) = fonts.families.get_mut(&FontFamily::Monospace) {
                mono.push(key.clone());
            }
            ui_data_key = Some(key);
            break;
        }
    }

    // 2. Register every editor font family x Bold/Italic variant as its own named FontFamily
    let families = [
        "Times New Roman",
        "Arial",
        "Calibri",
        "Segoe UI",
        "Tahoma",
        "Courier New",
    ];
    let default_prop_chain = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for fam in families {
        for bold in [false, true] {
            for italic in [false, true] {
                let fam_key = egui_font_family_key(fam, bold, italic);
                let mut chain = Vec::new();
                if let Some(path) = get_system_font_path(fam, bold, italic)
                    && let Some(data_key) = load_path(&path)
                {
                    chain.push(data_key);
                }
                if let Some(ref ui_k) = ui_data_key
                    && !chain.contains(ui_k)
                {
                    chain.push(ui_k.clone());
                }
                for fb in &default_prop_chain {
                    if !chain.contains(fb) {
                        chain.push(fb.clone());
                    }
                }
                fonts
                    .families
                    .insert(FontFamily::Name(Arc::from(fam_key)), chain);
            }
        }
    }

    ctx.set_fonts(fonts);
}

fn load_window_icon() -> Option<Arc<IconData>> {
    let icon_bytes = include_bytes!("../assets/app_icon.ico");
    let img = image::load_from_memory(icon_bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(Arc::new(IconData {
        rgba: img.into_raw(),
        width,
        height,
    }))
}

fn main() -> eframe::Result<()> {
    env_logger::init();
    single_instance::init_app_user_model_id();

    let initial_files: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .map(|p| single_instance::normalize_open_path(&p))
        .collect();

    // Single-instance check BEFORE creating any window: if an instance is already
    // running, forward the PDF file path(s) over IPC and exit immediately so the
    // running window opens them in new tabs (matching the Python V1.5 behavior).
    let ipc_guard = match single_instance::acquire_or_forward(&initial_files) {
        single_instance::SingleInstanceOutcome::Primary(guard) => guard,
        single_instance::SingleInstanceOutcome::ForwardedToExisting => return Ok(()),
    };

    let app_settings = settings::AppSettings::load();

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(APP_NAME)
        .with_inner_size([1280.0, 840.0])
        .with_min_inner_size([800.0, 560.0])
        .with_drag_and_drop(true);

    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(icon);
    }

    // Always create a clean centered Normal window first so egui-winit's initial `inner_size`
    // never shrinks a `WS_MAXIMIZE` window to 1280x840; `PdfViewerApp` then cleanly maximizes
    // via Win32 `ShowWindow(SW_SHOWMAXIMIZED)` while keeping the centered normal restore rect!
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };

    eframe::run_native(
        APP_NAME,
        options,
        Box::new(move |cc| {
            // Light theme matching V1.5 PDF-XChange Viewer look
            cc.egui_ctx.set_visuals(Visuals::light());
            install_vietnamese_fonts(&cc.egui_ctx);
            ipc_guard.attach_egui_context(cc.egui_ctx.clone());
            Ok(Box::new(PdfViewerApp::new(
                app_settings,
                initial_files,
                ipc_guard,
            )))
        }),
    )
}
