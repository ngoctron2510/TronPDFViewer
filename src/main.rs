//! Tron PDF Viewer & Editor v1.6 — Pure Rust native desktop application powered by Zed GPUI.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod canvas;
mod dialog_views;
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

use gpui_kit::*;

use crate::app::{
    APP_NAME, APP_VERSION, CloseTab, CopySelection, DismissModal, FocusSearch, NewDocument,
    NextPage, OpenFile, OpenPrintDialog, PdfViewerApp, PrevPage, RedoAction, SaveFile, SaveFileAs,
    ToggleSidebar, ToggleTheme, UndoAction, ZoomIn, ZoomOut, ZoomReset,
};
use crate::settings::AppSettings;
use crate::single_instance::SingleInstanceOutcome;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    // Collect initial PDF file paths passed on command line (Windows Explorer double-click / CLI)
    let initial_files: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect();

    // Single-instance check: forward files to existing window if already running
    let ipc_guard = match single_instance::acquire_or_forward(&initial_files) {
        SingleInstanceOutcome::ForwardedToExisting => return,
        SingleInstanceOutcome::Primary(guard) => guard,
    };

    let settings = AppSettings::load();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);

            // Global keyboard shortcuts
            cx.bind_keys([
                KeyBinding::new("ctrl-o", OpenFile, Some("PdfViewer")),
                KeyBinding::new("ctrl-n", NewDocument, Some("PdfViewer")),
                KeyBinding::new("ctrl-s", SaveFile, Some("PdfViewer")),
                KeyBinding::new("ctrl-shift-s", SaveFileAs, Some("PdfViewer")),
                KeyBinding::new("ctrl-p", OpenPrintDialog, Some("PdfViewer")),
                KeyBinding::new("ctrl-c", CopySelection, Some("PdfViewer")),
                KeyBinding::new("escape", DismissModal, Some("PdfViewer")),
                KeyBinding::new("ctrl-w", CloseTab, Some("PdfViewer")),
                KeyBinding::new("ctrl-f", FocusSearch, Some("PdfViewer")),
                KeyBinding::new("ctrl-=", ZoomIn, Some("PdfViewer")),
                KeyBinding::new("ctrl-+", ZoomIn, Some("PdfViewer")),
                KeyBinding::new("ctrl--", ZoomOut, Some("PdfViewer")),
                KeyBinding::new("ctrl-0", ZoomReset, Some("PdfViewer")),
                KeyBinding::new("ctrl-z", UndoAction, Some("PdfViewer")),
                KeyBinding::new("ctrl-y", RedoAction, Some("PdfViewer")),
                KeyBinding::new("pageup", PrevPage, Some("PdfViewer")),
                KeyBinding::new("pagedown", NextPage, Some("PdfViewer")),
                KeyBinding::new("ctrl-b", ToggleSidebar, Some("PdfViewer")),
                KeyBinding::new("ctrl-shift-t", ToggleTheme, Some("PdfViewer")),
            ]);

            let window_bounds = if settings.window_maximized {
                WindowBounds::Maximized(Bounds::centered(
                    None,
                    size(px(1280.0), px(820.0)),
                    cx,
                ))
            } else {
                WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.0), px(820.0)),
                    cx,
                ))
            };

            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                titlebar: Some(TitlebarOptions {
                    title: Some(format!("{APP_NAME} v{APP_VERSION}").into()),
                    ..Default::default()
                }),
                focus: true,
                show: true,
                ..Default::default()
            };

            let initial_files_clone = initial_files.clone();
            let settings_clone = settings.clone();

            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| {
                    PdfViewerApp::new(
                        settings_clone,
                        initial_files_clone,
                        ipc_guard,
                        window,
                        cx,
                    )
                })
            })
            .expect("Không thể mở cửa sổ GPUI");

            cx.activate(true);
        });
}
