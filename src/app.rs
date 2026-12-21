//! Main `eframe::App` shell for Tron PDF Viewer v1.5 (Pure Rust) — PDF-XChange style layout.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use egui::{
    Area, CentralPanel, Color32, ComboBox, Context, CursorIcon, Frame, Id, Key, Order, Rect,
    RichText, Sense, Stroke, TextEdit, TopBottomPanel, Ui, Vec2, ViewportCommand, pos2, vec2,
};

use crate::canvas::{self, CanvasEvent, CanvasState, SelectedAnnotation, ToolKind, ToolStyle};
use crate::dialogs::{
    self, ActiveDialog, AnnotPropertiesState, CropPagesState, DeletePagesState, DialogAction,
    ExtractPagesState, InsertEmptyState, InsertPagesSource, InsertPagesState, OpenDocOption,
    PrintDialogState, ReorderPagesState, RotatePagesState, SignedSaveChoice, UnsavedChoice,
    UsbSignConfig, UsbTokenDialogState, build_doc_properties_state, build_ocr_state,
};
use crate::digital_signing::{self, TextMatchMode};
use crate::document_tab::DocumentTab;
use crate::icons::{IconKind, icon_button};
use crate::pdf_engine::{self, PdfRect};
use crate::printing;
use crate::settings::{AppSettings, ToolbarId, ViewMode};
use crate::single_instance::{self, SingleInstanceGuard};
use crate::translations::{Language, set_current_lang, tr};
use crate::utils::{clipboard_get_image, color32_to_hex, hex_to_color32};

pub const APP_NAME: &str = "Tron PDF Viewer";
pub const APP_VERSION: &str = "1.5";

enum BgEvent {
    SignCurrentFinished {
        tab_id: u64,
        signed_bytes: Vec<u8>,
        saved_path: PathBuf,
    },
    BatchSignFinished {
        signed_count: usize,
        failed_count: usize,
        output_dir: PathBuf,
    },
    PrintFinished(usize),
    Error(String),
}

#[derive(Debug, Clone, Copy)]
enum PendingCloseFlow {
    SingleTab { tab_id: u64 },
    AllTabs { is_app_exit: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SaveTabOutcome {
    Saved,
    DeferredSignedConfirm,
    CancelledOrError,
}

pub struct PdfViewerApp {
    settings: AppSettings,
    tabs: Vec<DocumentTab>,
    active_tab_idx: usize,
    next_tab_id: u64,

    tool: ToolKind,
    canvas_state: CanvasState,
    active_dialog: Option<ActiveDialog>,
    pending_usb_sign: Option<UsbSignConfig>,
    /// In-memory copy of a PDF annotation object (text box, shape, stamp...).
    annot_clipboard: Option<pdf_engine::AnnotationClipboard>,

    search_input: String,
    focus_search_box: bool,
    page_input_buf: String,
    page_input_synced_page: usize,

    is_fullscreen: bool,
    was_maximized_before_fullscreen: bool,
    fullscreen_settle_frames: u8,
    placement_initialized: bool,
    window_state_settle_frames: u8,
    last_window_title: String,
    status_message: String,
    error_banner: Option<String>,
    pdfium_warning: Option<String>,

    bg_tx: Sender<BgEvent>,
    bg_rx: Receiver<BgEvent>,
    bg_busy_label: Option<String>,
    ipc_guard: SingleInstanceGuard,

    dragging_toolbar: Option<ToolbarId>,
    open_overflow_toolbar: Option<ToolbarId>,
    pending_close: Option<PendingCloseFlow>,
    allow_immediate_close: bool,
    ime_preedit_active: bool,
    v_key_seen_press: bool,
    paste_handled_this_chord: bool,
    last_ctrl_time: Option<Instant>,
}

impl PdfViewerApp {
    pub fn new(
        settings: AppSettings,
        initial_files: Vec<PathBuf>,
        ipc_guard: SingleInstanceGuard,
    ) -> Self {
        set_current_lang(settings.language);
        let was_max = settings.window_maximized;
        let (bg_tx, bg_rx) = mpsc::channel();
        let pdfium_warning = pdf_engine::is_pdfium_available().err().map(|e| e.to_string());

        let mut app = Self {
            settings,
            tabs: Vec::new(),
            active_tab_idx: 0,
            next_tab_id: 1,
            tool: ToolKind::Hand,
            canvas_state: CanvasState::default(),
            active_dialog: None,
            pending_usb_sign: None,
            annot_clipboard: None,
            search_input: String::new(),
            focus_search_box: false,
            page_input_buf: "1".to_owned(),
            page_input_synced_page: 0,
            is_fullscreen: false,
            was_maximized_before_fullscreen: was_max,
            fullscreen_settle_frames: 0,
            placement_initialized: false,
            window_state_settle_frames: 8,
            last_window_title: String::new(),
            status_message: "Sẵn sàng.".to_owned(),
            error_banner: None,
            pdfium_warning,
            bg_tx,
            bg_rx,
            bg_busy_label: None,
            ipc_guard,
            dragging_toolbar: None,
            open_overflow_toolbar: None,
            pending_close: None,
            allow_immediate_close: false,
            ime_preedit_active: false,
            v_key_seen_press: false,
            paste_handled_this_chord: false,
            last_ctrl_time: None,
        };

        let mut opened_any = false;
        for f in initial_files {
            if f.is_file() {
                app.open_pdf_path(f);
                opened_any = true;
            }
        }
        if !opened_any {
            app.new_empty_document_inner(false);
        }
        app
    }

    fn preferred_zoom_value(&self) -> f32 {
        let trimmed = self.settings.preferred_zoom.trim().trim_end_matches('%');
        trimmed
            .parse::<f32>()
            .map(|v| (v / 100.0).clamp(0.25, 5.0))
            .unwrap_or(1.25)
    }

    fn current_tool_style(&self) -> ToolStyle {
        ToolStyle {
            font_family: self.settings.font_family.clone(),
            font_size: self.settings.font_size as f32,
            is_bold: self.settings.is_bold,
            is_italic: self.settings.is_italic,
            is_underline: self.settings.is_underline,
            is_strikeout: self.settings.is_strikeout,
            text_align: self.settings.text_align,
            text_color: self.settings.text_color.clone(),
            text_border_color: self.settings.text_border_color.clone(),
            stroke_color: self.settings.stroke_color.clone(),
            fill_color: self.settings.fill_color.clone(),
            highlight_color: self.settings.highlight_color.clone(),
            underline_color: self.settings.underline_color.clone(),
            strikeout_color: self.settings.strikeout_color.clone(),
            line_width: self.settings.line_width,
            stamp_name: self.settings.stamp_name.clone(),
            signature_image_path: self.settings.last_signature_image.clone(),
        }
    }

    fn active_tab(&self) -> Option<&DocumentTab> {
        self.tabs.get(self.active_tab_idx)
    }

    fn active_tab_mut(&mut self) -> Option<&mut DocumentTab> {
        self.tabs.get_mut(self.active_tab_idx)
    }

    fn new_empty_document(&mut self) {
        self.new_empty_document_inner(true);
    }

    fn new_empty_document_inner(&mut self, mark_unsaved_new: bool) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let mut tab =
            DocumentTab::new_empty(id, self.preferred_zoom_value(), self.settings.view_mode);
        tab.is_new_unsaved = mark_unsaved_new;
        self.tabs.push(tab);
        self.active_tab_idx = self.tabs.len() - 1;
        self.canvas_state.inline_editor = None;
        self.canvas_state.leader_draft = None;
        self.status_message = tr("New Empty Document");
    }

    fn open_file_dialog(&mut self) {
        let mut dlg = rfd::FileDialog::new().add_filter("PDF Documents", &["pdf"]);
        if !self.settings.last_dir.is_empty() {
            dlg = dlg.set_directory(&self.settings.last_dir);
        }
        if let Some(paths) = dlg.pick_files() {
            for p in paths {
                self.open_pdf_path(p);
            }
        }
    }

    fn open_pdf_path(&mut self, path: PathBuf) {
        let path = single_instance::normalize_open_path(&path);
        // Switch to existing tab if already open (normalized & case-insensitive on Windows)
        if let Some(idx) = self.tabs.iter().position(|t| {
            t.file_path
                .as_ref()
                .is_some_and(|p| single_instance::same_file_path(p, &path))
        }) {
            self.active_tab_idx = idx;
            self.canvas_state.inline_editor = None;
            self.canvas_state.selected_annot = None;
            self.settings.add_recent_file(&path.display().to_string());
            return;
        }
        if let Some(parent) = path.parent() {
            self.settings.last_dir = parent.display().to_string();
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        match DocumentTab::from_file(
            id,
            path.clone(),
            self.preferred_zoom_value(),
            self.settings.view_mode,
        ) {
            Ok(tab) => {
                self.settings.add_recent_file(&path.display().to_string());
                // Replace initial untouched empty tab if it's the only tab
                if self.tabs.len() == 1
                    && self.tabs[0].file_path.is_none()
                    && !self.tabs[0].is_modified
                    && !self.tabs[0].is_new_unsaved
                {
                    self.tabs[0] = tab;
                    self.active_tab_idx = 0;
                } else {
                    self.tabs.push(tab);
                    self.active_tab_idx = self.tabs.len() - 1;
                }
                self.canvas_state.inline_editor = None;
                self.canvas_state.selected_annot = None;
                self.status_message = format!("Đã mở: {}", path.display());
            }
            Err(e) => {
                self.error_banner = Some(e.to_string());
            }
        }
    }

    fn poll_ipc_messages(&mut self, ctx: &Context) {
        self.ipc_guard.capture_main_window();
        let mut received_any = false;
        while let Some(msg) = self.ipc_guard.try_recv() {
            received_any = true;
            for path in msg.files {
                if path.is_file() {
                    self.open_pdf_path(path);
                }
            }
        }
        if received_any {
            if ctx.input(|i| i.viewport().minimized).unwrap_or(false) {
                ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            }
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.ipc_guard.bring_to_foreground();
            ctx.request_repaint();
        }
    }

    fn save_active_file(&mut self, skip_sig_confirm: bool) {
        let _ = self.save_active_file_with_outcome(skip_sig_confirm);
    }

    fn save_active_file_with_outcome(&mut self, skip_sig_confirm: bool) -> SaveTabOutcome {
        let Some(tab) = self.active_tab_mut() else {
            return SaveTabOutcome::CancelledOrError;
        };
        if tab.file_path.is_none() {
            return self.save_as_active_file_with_outcome(skip_sig_confirm);
        }
        if !skip_sig_confirm && tab.has_signatures() {
            self.active_dialog = Some(ActiveDialog::ConfirmSaveSigned {
                allow_save_as: true,
                is_save_as: false,
            });
            return SaveTabOutcome::DeferredSignedConfirm;
        }
        let target = tab.file_path.clone().unwrap();
        match tab.save_to_path(&target) {
            Ok(()) => {
                let s = target.display().to_string();
                self.settings.add_recent_file(&s);
                self.status_message = format!("Đã lưu: {s}");
                SaveTabOutcome::Saved
            }
            Err(e) => {
                self.error_banner = Some(e.to_string());
                SaveTabOutcome::CancelledOrError
            }
        }
    }

    fn save_as_active_file(&mut self, skip_sig_confirm: bool) {
        let _ = self.save_as_active_file_with_outcome(skip_sig_confirm);
    }

    fn save_as_active_file_with_outcome(&mut self, skip_sig_confirm: bool) -> SaveTabOutcome {
        let Some(tab) = self.active_tab_mut() else {
            return SaveTabOutcome::CancelledOrError;
        };
        if !skip_sig_confirm && tab.has_signatures() {
            self.active_dialog = Some(ActiveDialog::ConfirmSaveSigned {
                allow_save_as: false,
                is_save_as: true,
            });
            return SaveTabOutcome::DeferredSignedConfirm;
        }
        let default_name = tab
            .file_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Document.pdf")
            .to_owned();
        if let Some(target) = rfd::FileDialog::new()
            .add_filter("PDF Documents", &["pdf"])
            .set_file_name(&default_name)
            .save_file()
        {
            match tab.save_to_path(&target) {
                Ok(()) => {
                    let s = target.display().to_string();
                    self.settings.add_recent_file(&s);
                    self.status_message = format!("Đã lưu bản sao: {s}");
                    SaveTabOutcome::Saved
                }
                Err(e) => {
                    self.error_banner = Some(e.to_string());
                    SaveTabOutcome::CancelledOrError
                }
            }
        } else {
            SaveTabOutcome::CancelledOrError
        }
    }

    fn force_close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            self.new_empty_document_inner(false);
        } else if self.active_tab_idx >= self.tabs.len() {
            self.active_tab_idx = self.tabs.len() - 1;
        }
        self.canvas_state.inline_editor = None;
        self.canvas_state.leader_draft = None;
        self.canvas_state.selected_annot = None;
    }

    fn request_close_tab(&mut self, ctx: &Context, idx: usize) {
        let Some(tab_id) = self.tabs.get(idx).map(|t| t.id) else {
            return;
        };
        self.pending_close = Some(PendingCloseFlow::SingleTab { tab_id });
        self.advance_pending_close_flow(ctx);
    }

    fn request_close_all_tabs(&mut self, ctx: &Context, is_app_exit: bool) {
        if self.tabs.len() > 1 && self.settings.warn_on_close_multiple_tabs {
            self.pending_close = Some(PendingCloseFlow::AllTabs { is_app_exit });
            self.active_dialog = Some(ActiveDialog::ConfirmCloseMultipleTabs {
                count: self.tabs.len(),
                is_app_exit,
                dont_ask_again: false,
            });
            return;
        }
        self.pending_close = Some(PendingCloseFlow::AllTabs { is_app_exit });
        self.advance_pending_close_flow(ctx);
    }

    fn advance_pending_close_flow(&mut self, ctx: &Context) {
        let Some(flow) = self.pending_close else {
            return;
        };
        match flow {
            PendingCloseFlow::SingleTab { tab_id } => {
                let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
                    self.pending_close = None;
                    return;
                };
                if self.tabs[idx].needs_save_prompt() {
                    self.active_tab_idx = idx;
                    let doc_title = self.tabs[idx].base_title();
                    let is_new_unsaved =
                        self.tabs[idx].file_path.is_none() && !self.tabs[idx].is_modified;
                    self.active_dialog = Some(ActiveDialog::ConfirmUnsavedClose {
                        tab_id,
                        doc_title,
                        is_new_unsaved,
                        is_app_exit: false,
                    });
                } else {
                    self.pending_close = None;
                    self.force_close_tab(idx);
                }
            }
            PendingCloseFlow::AllTabs { is_app_exit } => {
                if let Some(idx) = self.tabs.iter().position(|t| t.needs_save_prompt()) {
                    self.active_tab_idx = idx;
                    let tab_id = self.tabs[idx].id;
                    let doc_title = self.tabs[idx].base_title();
                    let is_new_unsaved =
                        self.tabs[idx].file_path.is_none() && !self.tabs[idx].is_modified;
                    self.active_dialog = Some(ActiveDialog::ConfirmUnsavedClose {
                        tab_id,
                        doc_title,
                        is_new_unsaved,
                        is_app_exit,
                    });
                } else {
                    self.pending_close = None;
                    if is_app_exit {
                        self.allow_immediate_close = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    } else {
                        self.tabs.clear();
                        self.new_empty_document_inner(false);
                    }
                }
            }
        }
    }

    fn paste_clipboard_image(&mut self) {
        if let Some((hover_pno, hover_pt)) = self.canvas_state.last_hover_pdf_pt {
            self.paste_clipboard_image_at(hover_pno, Some(hover_pt));
        } else {
            let pno = self.active_tab().map(|t| t.current_page).unwrap_or(0);
            self.paste_clipboard_image_at(pno, None);
        }
    }

    fn paste_clipboard_image_at(&mut self, target_page: usize, target_pdf_pt: Option<(f32, f32)>) {
        let Some((img_w_px, img_h_px, rgba_bytes)) = clipboard_get_image() else {
            self.status_message = "Clipboard không có dữ liệu hình ảnh.".to_owned();
            return;
        };
        let Some(rgba) = image::RgbaImage::from_raw(img_w_px as u32, img_h_px as u32, rgba_bytes) else {
            return;
        };
        let mut png_bytes = Vec::new();
        if image::DynamicImage::ImageRgba8(rgba)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .is_err()
        {
            return;
        }
        let mut pasted_sel: Option<SelectedAnnotation> = None;
        let mut pasted_ok = false;
        if let Some(tab) = self.active_tab_mut() {
            if tab.pages.is_empty() {
                return;
            }
            let pno = target_page.min(tab.pages.len() - 1);
            let page_w = tab.pages[pno].width_pt;
            let page_h = tab.pages[pno].height_pt;

            // Convert screen pixels (96 DPI) to PDF points (72 DPI), capped at 70% of page
            // while strictly preserving aspect ratio (matches Python V1.5).
            let pt_w = img_w_px as f32 * 72.0 / 96.0;
            let pt_h = img_h_px.max(1) as f32 * 72.0 / 96.0;
            let max_allowed_w = (page_w * 0.70).max(60.0).min((page_w - 20.0).max(40.0));
            let max_allowed_h = (page_h * 0.70).max(60.0).min((page_h - 20.0).max(40.0));
            let scale = 1.0_f32
                .min(if pt_w > 0.0 { max_allowed_w / pt_w } else { 1.0 })
                .min(if pt_h > 0.0 { max_allowed_h / pt_h } else { 1.0 });
            let w = (pt_w * scale).max(35.0).min((page_w - 20.0).max(35.0));
            let h = (pt_h * scale).max(35.0).min((page_h - 20.0).max(35.0));

            let (cx, cy) = target_pdf_pt.unwrap_or((page_w * 0.5, page_h * 0.5));
            let x0 = (cx - w * 0.5).clamp(10.0, (page_w - w - 10.0).max(10.0));
            let y0 = (cy - h * 0.5).clamp(10.0, (page_h - h - 10.0).max(10.0));
            let rect = PdfRect::new(x0, y0, x0 + w, y0 + h);
            match pdf_engine::add_image_annotation(&tab.pdf_bytes, pno, rect, &png_bytes) {
                Ok(nb) => {
                    let _ = tab.apply_edit(nb);
                    tab.current_page = pno;
                    pasted_sel = tab
                        .ensure_annots(pno)
                        .last()
                        .map(|info| SelectedAnnotation::from_info(pno, info));
                    pasted_ok = true;
                }
                Err(e) => self.error_banner = Some(e.to_string()),
            }
        }
        if pasted_ok {
            // Switch to Hand tool & select the pasted image immediately so user can move or resize it
            self.tool = ToolKind::Hand;
            self.canvas_state.selected_annot = pasted_sel;
            self.canvas_state.selected_word_rects.clear();
            self.canvas_state.selected_text.clear();
            self.canvas_state.selected_text_page = None;
            self.status_message = format!(
                "Đã dán ảnh từ clipboard ({img_w_px}x{img_h_px} px). Kéo để di chuyển hoặc chỉnh kích thước."
            );
        }
    }

    fn copy_selected_annotation(&mut self) {
        let Some(sel) = self.canvas_state.selected_annot.clone() else {
            return;
        };
        let Some(tab) = self.tabs.get(self.active_tab_idx) else {
            return;
        };
        match pdf_engine::copy_annotation_object(&tab.pdf_bytes, sel.page_index, sel.annot_index) {
            Ok(clip) => {
                let name = clip.display_name();
                self.annot_clipboard = Some(clip);
                self.status_message = format!(
                    "Đã sao chép {name}. Nhấn Ctrl+V để dán (đưa chuột tới vị trí cần dán)."
                );
            }
            Err(e) => self.error_banner = Some(e.to_string()),
        }
    }

    /// Paste the copied annotation object. Returns `false` when the object clipboard is empty.
    fn paste_copied_annotation_at(
        &mut self,
        target_page: Option<usize>,
        target_pt: Option<(f32, f32)>,
    ) -> bool {
        let Some(clip) = self.annot_clipboard.clone() else {
            return false;
        };
        let Some(tab) = self.tabs.get_mut(self.active_tab_idx) else {
            return false;
        };
        if tab.pages.is_empty() {
            return false;
        }
        let page_index = target_page
            .unwrap_or(tab.current_page)
            .min(tab.pages.len() - 1);
        match pdf_engine::paste_annotation_object(
            &tab.pdf_bytes,
            page_index,
            target_pt,
            &clip,
            (12.0, 12.0),
        ) {
            Ok((new_bytes, annot_index)) => {
                if let Err(e) = tab.apply_edit(new_bytes) {
                    self.error_banner = Some(e.to_string());
                    return false;
                }
                tab.current_page = page_index;
                let sel = tab
                    .ensure_annots(page_index)
                    .get(annot_index)
                    .map(|info| SelectedAnnotation::from_info(page_index, info));
                if sel.is_some() {
                    self.tool = ToolKind::Hand;
                    self.canvas_state.selected_annot = sel;
                    self.canvas_state.selected_word_rects.clear();
                    self.canvas_state.selected_text.clear();
                    self.canvas_state.selected_text_page = None;
                    self.status_message = format!(
                        "Đã dán {}. Kéo để di chuyển hoặc chỉnh kích thước.",
                        clip.display_name()
                    );
                }
                true
            }
            Err(e) => {
                self.error_banner = Some(e.to_string());
                false
            }
        }
    }

    fn switch_to_hand_tool(&mut self) {
        let changed = self.tool != ToolKind::Hand || self.canvas_state.leader_draft.is_some();
        self.tool = ToolKind::Hand;
        self.pending_usb_sign = None;
        self.canvas_state.drag = None;
        self.canvas_state.leader_draft = None;
        self.canvas_state.selected_annot = None;
        self.canvas_state.selected_word_rects.clear();
        self.canvas_state.selected_text.clear();
        self.canvas_state.selected_text_page = None;
        if changed {
            self.status_message = format!("Công cụ: {}", ToolKind::Hand.display_name());
        }
    }

    fn handle_shortcuts(&mut self, ctx: &Context) {
        // 1. ESC while any Properties / Modal Dialog is open (when no inner ComboBox/ColorPicker popup is open):
        //    close the dialog immediately (even if a TextEdit inside it has focus) and return to Hand Tool!
        if self.active_dialog.is_some()
            && !ctx.memory(|m| m.any_popup_open())
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            if let Some(ActiveDialog::OcrExtract(ref st)) = self.active_dialog
                && let Ok(mut running) = st.running.lock()
            {
                *running = false;
            }
            self.active_dialog = None;
            self.pending_close = None;
            self.switch_to_hand_tool();
            return;
        }

        // 2. ESC when no modal dialog, no inline editor, and no popup menu is open:
        //    exit fullscreen if active, clear selections/drags, and return to Hand Tool!
        if self.active_dialog.is_none()
            && self.canvas_state.inline_editor.is_none()
            && !ctx.memory(|m| m.any_popup_open())
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            if let Some(fid) = ctx.memory(|m| m.focused()) {
                ctx.memory_mut(|m| m.surrender_focus(fid));
            }
            self.open_overflow_toolbar = None;
            if self.is_fullscreen {
                self.set_fullscreen(ctx, false);
            }
            self.switch_to_hand_tool();
            return;
        }

        let block_canvas_clipboard = self.canvas_state.inline_editor.is_some()
            || self.active_dialog.is_some()
            || ctx.wants_keyboard_input();

        let mut do_new = false;
        let mut do_open = false;
        let mut do_save = false;
        let mut do_save_as = false;
        let mut do_print = false;
        let mut do_close = false;
        let mut do_exit_app = false;
        let mut do_undo = false;
        let mut do_redo = false;
        let mut do_copy = false;
        let mut do_paste = false;
        let mut do_select_all = false;
        let mut do_find = false;
        let mut do_fullscreen = false;
        let mut do_zoom_in = false;
        let mut do_zoom_out = false;
        let mut do_actual = false;
        let mut do_fit_page = false;
        let mut do_fit_width = false;
        let mut do_insert_pages = false;
        let mut do_reorder_pages = false;

        let now = Instant::now();
        ctx.input(|i| {
            let ctrl = i.modifiers.ctrl || i.modifiers.command;
            let shift = i.modifiers.shift;
            if ctrl {
                self.last_ctrl_time = Some(now);
            }
            let ctrl_recent = ctrl
                || self
                    .last_ctrl_time
                    .is_some_and(|t| now.duration_since(t).as_millis() <= 800);

            // egui-winit intercepts Ctrl+C -> Event::Copy and Ctrl+V -> Event::Paste(text).
            // When the clipboard holds an IMAGE (no text), egui-winit swallows Key::V press
            // without emitting Event::Paste or Event::Key{pressed:true}, and only emits
            // Event::Key{key: Key::V, pressed: false} on release. Catch both paths cleanly!
            for ev in &i.events {
                match ev {
                    egui::Event::Copy if !block_canvas_clipboard => {
                        do_copy = true;
                    }
                    egui::Event::Paste(_) if !block_canvas_clipboard => {
                        do_paste = true;
                        self.paste_handled_this_chord = true;
                    }
                    egui::Event::Key {
                        key: Key::V,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        if !block_canvas_clipboard && (modifiers.ctrl || modifiers.command) {
                            do_paste = true;
                            self.paste_handled_this_chord = true;
                        } else {
                            self.v_key_seen_press = true;
                        }
                    }
                    egui::Event::Key {
                        key: Key::V,
                        pressed: false,
                        modifiers,
                        ..
                    } => {
                        let is_swallowed_ctrl_v = !self.v_key_seen_press
                            && !self.paste_handled_this_chord
                            && (modifiers.ctrl || modifiers.command || ctrl_recent);
                        if !block_canvas_clipboard && is_swallowed_ctrl_v {
                            do_paste = true;
                        }
                        self.v_key_seen_press = false;
                        self.paste_handled_this_chord = false;
                    }
                    _ => {}
                }
            }

            if self.canvas_state.inline_editor.is_some() {
                return;
            }
            if i.key_pressed(Key::F11) {
                do_fullscreen = true;
            }
            if ctrl {
                if i.key_pressed(Key::N) {
                    do_new = true;
                }
                if i.key_pressed(Key::O) {
                    do_open = true;
                }
                if i.key_pressed(Key::S) {
                    if shift {
                        do_save_as = true;
                    } else {
                        do_save = true;
                    }
                }
                if i.key_pressed(Key::P) {
                    do_print = true;
                }
                if i.key_pressed(Key::W) {
                    do_close = true;
                }
                if i.key_pressed(Key::Q) {
                    do_exit_app = true;
                }
                if !block_canvas_clipboard && i.key_pressed(Key::Z) {
                    do_undo = true;
                }
                if !block_canvas_clipboard && i.key_pressed(Key::Y) {
                    do_redo = true;
                }
                if !block_canvas_clipboard && i.key_pressed(Key::C) && !shift {
                    do_copy = true;
                }
                if !block_canvas_clipboard
                    && self.tool == ToolKind::SelectText
                    && i.key_pressed(Key::A)
                {
                    do_select_all = true;
                }
                if i.key_pressed(Key::F) {
                    do_find = true;
                }
                if i.key_pressed(Key::Plus) || i.key_pressed(Key::Equals) {
                    do_zoom_in = true;
                }
                if i.key_pressed(Key::Minus) {
                    do_zoom_out = true;
                }
                if i.key_pressed(Key::Num1) {
                    do_actual = true;
                }
                if i.key_pressed(Key::Num0) {
                    do_fit_page = true;
                }
                if i.key_pressed(Key::Num2) {
                    do_fit_width = true;
                }
                if shift && i.key_pressed(Key::I) {
                    do_insert_pages = true;
                }
                if shift && i.key_pressed(Key::M) {
                    do_reorder_pages = true;
                }
            }
        });

        if do_fullscreen {
            let next = !self.is_fullscreen;
            self.set_fullscreen(ctx, next);
        }
        if do_new {
            self.new_empty_document();
        }
        if do_open {
            self.open_file_dialog();
        }
        if do_save {
            self.save_active_file(false);
        }
        if do_save_as {
            self.save_as_active_file(false);
        }
        if do_print {
            self.open_print_dialog();
        }
        if do_close {
            self.request_close_tab(ctx, self.active_tab_idx);
        }
        if do_exit_app {
            self.request_close_all_tabs(ctx, true);
        }
        if do_undo && let Some(tab) = self.active_tab_mut() {
            tab.undo();
        }
        if do_redo && let Some(tab) = self.active_tab_mut() {
            tab.redo();
        }
        if do_select_all && let Some(tab) = self.tabs.get_mut(self.active_tab_idx) {
            let pno = tab.current_page;
            let n_chars = canvas::select_all_text_on_page(tab, &mut self.canvas_state, pno);
            if n_chars > 0 {
                self.status_message = format!(
                    "Đã chọn toàn bộ {n_chars} ký tự trên trang {}. Nhấn Ctrl+C để sao chép.",
                    pno + 1
                );
            }
        }
        if do_copy {
            if !self.canvas_state.selected_text.is_empty() {
                let n_chars = self.canvas_state.selected_text.chars().count();
                ctx.copy_text(self.canvas_state.selected_text.clone());
                self.annot_clipboard = None;
                self.status_message = tr("Copied {0} characters to clipboard!")
                    .replace("{0}", &n_chars.to_string());
            } else if self.canvas_state.selected_annot.is_some() {
                self.copy_selected_annotation();
            }
        }
        if do_paste {
            let (hover_page, hover_pt) = match self.canvas_state.last_hover_pdf_pt {
                Some((page, pt)) => (Some(page), Some(pt)),
                None => (None, None),
            };
            if !self.paste_copied_annotation_at(hover_page, hover_pt) {
                self.paste_clipboard_image();
            }
        }
        if do_find {
            self.focus_search_box = true;
        }
        if do_zoom_in && let Some(tab) = self.active_tab_mut() {
            let z = tab.zoom * 1.2;
            tab.set_zoom(z);
        }
        if do_zoom_out && let Some(tab) = self.active_tab_mut() {
            let z = tab.zoom / 1.2;
            tab.set_zoom(z);
        }
        if do_actual && let Some(tab) = self.active_tab_mut() {
            tab.set_zoom(1.0);
        }
        if do_fit_page {
            let vp = self.canvas_state.last_viewport_size;
            if let Some(tab) = self.active_tab_mut() {
                tab.fit_page(vp);
            }
        }
        if do_fit_width {
            let vp_x = self.canvas_state.last_viewport_size.x;
            if let Some(tab) = self.active_tab_mut() {
                tab.fit_width(vp_x);
            }
        }
        if do_insert_pages {
            self.open_insert_pages_dialog();
        }
        if do_reorder_pages {
            self.open_reorder_pages_dialog();
        }
    }

    fn open_reorder_pages_dialog(&mut self) {
        if let Some(tab) = self.active_tab() {
            let sizes: Vec<(f32, f32)> = tab
                .pages
                .iter()
                .map(|p| (p.width_pt, p.height_pt))
                .collect();
            self.active_dialog = Some(ActiveDialog::ReorderPages(ReorderPagesState::new(
                tab.current_page,
                sizes,
            )));
        }
    }

    fn open_insert_pages_dialog(&mut self) {
        let Some((cur, tot, active_id)) = self
            .active_tab()
            .map(|t| (t.current_page, t.page_count(), t.id))
        else {
            return;
        };
        // Match Python V1.5: list other open documents first, then the current document last
        let mut other_docs = Vec::new();
        let mut current_docs = Vec::new();
        for t in &self.tabs {
            let entry = OpenDocOption {
                tab_id: t.id,
                title: t.title(),
                page_count: t.page_count(),
            };
            if t.id == active_id {
                current_docs.push(entry);
            } else {
                other_docs.push(entry);
            }
        }
        other_docs.extend(current_docs);
        self.active_dialog = Some(ActiveDialog::InsertPages(InsertPagesState::new(
            cur, tot, other_docs,
        )));
    }

    fn open_print_dialog(&mut self) {
        if let Some(tab) = self.active_tab() {
            self.active_dialog = Some(ActiveDialog::Print(PrintDialogState::new(
                tab.current_page,
                tab.page_count(),
            )));
        }
    }

    fn poll_bg_events(&mut self) {
        while let Ok(ev) = self.bg_rx.try_recv() {
            self.bg_busy_label = None;
            match ev {
                BgEvent::SignCurrentFinished {
                    tab_id,
                    signed_bytes,
                    saved_path,
                } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        let _ = tab.reload_bytes(signed_bytes, Some(saved_path.clone()));
                    }
                    self.status_message = format!("Ký số thành công: {}", saved_path.display());
                }
                BgEvent::BatchSignFinished {
                    signed_count,
                    failed_count,
                    output_dir,
                } => {
                    self.status_message = format!(
                        "Ký hàng loạt hoàn tất: {signed_count} thành công, {failed_count} lỗi -> {}",
                        output_dir.display()
                    );
                }
                BgEvent::PrintFinished(n) => {
                    self.status_message = format!("Đã gửi lệnh in thành công ({n} trang).");
                }
                BgEvent::Error(e) => {
                    self.error_banner = Some(e);
                }
            }
        }
    }

    fn spawn_usb_sign_current(
        &mut self,
        ctx: &Context,
        config: UsbSignConfig,
        locations: Vec<(usize, PdfRect)>,
    ) {
        let (default_name, pdf_bytes, tab_id) = {
            let Some(tab) = self.active_tab() else {
                return;
            };
            let name = tab
                .file_path
                .as_ref()
                .and_then(|p| p.file_stem())
                .and_then(|s| s.to_str())
                .map(|s| format!("{s}_signed.pdf"))
                .unwrap_or_else(|| "signed.pdf".to_owned());
            (name, tab.pdf_bytes.clone(), tab.id)
        };
        let Some(save_path) = rfd::FileDialog::new()
            .add_filter("PDF", &["pdf"])
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };

        self.settings.last_pkcs11_lib = config.lib_path.clone();
        self.settings.last_signature_image = config.signature_image_path.display().to_string();
        self.settings.save();

        let tx = self.bg_tx.clone();
        let ctx_c = ctx.clone();
        self.bg_busy_label = Some("Đang ký số bằng USB Token...".to_owned());

        std::thread::spawn(move || {
            match digital_signing::sign_pdf_bytes(
                &pdf_bytes,
                &config.signature_image_path,
                &locations,
                &config.lib_path,
                &config.user_pin,
                &config.cert_id,
                config.token_info.as_ref(),
                &config.reason,
                &config.location,
            ) {
                Ok(signed) => match std::fs::write(&save_path, &signed) {
                    Ok(()) => {
                        let _ = tx.send(BgEvent::SignCurrentFinished {
                            tab_id,
                            signed_bytes: signed,
                            saved_path: save_path,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(BgEvent::Error(format!("Lỗi lưu tệp đã ký: {e}")));
                    }
                },
                Err(e) => {
                    let _ = tx.send(BgEvent::Error(e.to_string()));
                }
            }
            ctx_c.request_repaint();
        });
    }

    fn spawn_usb_sign_batch(
        &mut self,
        ctx: &Context,
        config: UsbSignConfig,
        search_text: String,
        match_mode: TextMatchMode,
        folder: PathBuf,
    ) {
        let out_dir = folder.join("Signed_PDFs");
        let tx = self.bg_tx.clone();
        let ctx_c = ctx.clone();
        self.bg_busy_label = Some("Đang ký hàng loạt thư mục PDF...".to_owned());

        std::thread::spawn(move || {
            if let Err(e) = std::fs::create_dir_all(&out_dir) {
                let _ = tx.send(BgEvent::Error(e.to_string()));
                ctx_c.request_repaint();
                return;
            }
            let Ok(entries) = std::fs::read_dir(&folder) else {
                let _ = tx.send(BgEvent::Error(format!(
                    "Không thể đọc thư mục: {}",
                    folder.display()
                )));
                ctx_c.request_repaint();
                return;
            };
            let mut ok_n = 0usize;
            let mut err_n = 0usize;
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_file()
                    || !p
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
                {
                    continue;
                }
                let res = (|| -> anyhow::Result<()> {
                    let bytes = std::fs::read(&p)?;
                    let locs = digital_signing::find_text_signature_locations(
                        &bytes,
                        &search_text,
                        match_mode,
                    )?;
                    if locs.is_empty() {
                        anyhow::bail!("Không tìm thấy văn bản mốc trong {}", p.display());
                    }
                    let signed = digital_signing::sign_pdf_bytes(
                        &bytes,
                        &config.signature_image_path,
                        &locs,
                        &config.lib_path,
                        &config.user_pin,
                        &config.cert_id,
                        config.token_info.as_ref(),
                        &config.reason,
                        &config.location,
                    )?;
                    let dest = out_dir.join(p.file_name().unwrap());
                    std::fs::write(dest, signed)?;
                    Ok(())
                })();
                if res.is_ok() {
                    ok_n += 1;
                } else {
                    err_n += 1;
                }
            }
            let _ = tx.send(BgEvent::BatchSignFinished {
                signed_count: ok_n,
                failed_count: err_n,
                output_dir: out_dir,
            });
            ctx_c.request_repaint();
        });
    }

    fn process_dialog_actions(&mut self, ctx: &Context, actions: Vec<DialogAction>) {
        for act in actions {
            match act {
                DialogAction::InsertPages {
                    source,
                    src_pages,
                    insert_at,
                } => {
                    let loaded: Result<(Vec<u8>, String), String> = match source {
                        InsertPagesSource::File(src_path) => std::fs::read(&src_path)
                            .map(|b| {
                                let name = src_path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .map(|s| s.to_owned())
                                    .unwrap_or_else(|| src_path.display().to_string());
                                (b, name)
                            })
                            .map_err(|e| format!("Không thể đọc tệp nguồn: {e}")),
                        InsertPagesSource::OpenTab { tab_id, title } => self
                            .tabs
                            .iter()
                            .find(|t| t.id == tab_id)
                            .map(|t| (t.pdf_bytes.clone(), title))
                            .ok_or_else(|| "Tài liệu nguồn đang mở không còn tồn tại.".to_owned()),
                    };

                    match loaded {
                        Err(e) => self.error_banner = Some(e),
                        Ok((src_bytes, src_label)) => {
                            if let Some(tab) = self.active_tab_mut() {
                                match pdf_engine::insert_pages_from_pdf(
                                    &tab.pdf_bytes,
                                    &src_bytes,
                                    &src_pages,
                                    insert_at,
                                ) {
                                    Ok(nb) => {
                                        if let Err(e) = tab.apply_edit(nb) {
                                            self.error_banner = Some(e.to_string());
                                        } else {
                                            self.status_message = format!(
                                                "Đã chèn {} trang từ {}.",
                                                src_pages.len(),
                                                src_label
                                            );
                                        }
                                    }
                                    Err(e) => self.error_banner = Some(e.to_string()),
                                }
                            }
                        }
                    }
                }
                DialogAction::InsertEmptyPages {
                    width_pt,
                    height_pt,
                    count,
                    insert_at,
                } => {
                    if let Some(tab) = self.active_tab_mut() {
                        match pdf_engine::insert_empty_pages(
                            &tab.pdf_bytes,
                            width_pt,
                            height_pt,
                            count,
                            insert_at,
                        ) {
                            Ok(nb) => {
                                let _ = tab.apply_edit(nb);
                                self.status_message = format!("Đã chèn {count} trang trắng.");
                            }
                            Err(e) => self.error_banner = Some(e.to_string()),
                        }
                    }
                }
                DialogAction::ExtractPages {
                    pages,
                    delete_after,
                } => {
                    if let Some(save_path) = rfd::FileDialog::new()
                        .add_filter("PDF", &["pdf"])
                        .set_file_name("extracted.pdf")
                        .save_file()
                        && let Some(tab) = self.active_tab_mut()
                    {
                        match pdf_engine::extract_pages(&tab.pdf_bytes, &pages) {
                            Ok(ext_bytes) => {
                                if let Err(e) = std::fs::write(&save_path, ext_bytes) {
                                    self.error_banner = Some(e.to_string());
                                } else {
                                    if delete_after
                                        && let Ok(nb) = pdf_engine::delete_pages(&tab.pdf_bytes, &pages)
                                    {
                                        let _ = tab.apply_edit(nb);
                                    }
                                    self.status_message = format!(
                                        "Đã trích xuất {} trang ra {}.",
                                        pages.len(),
                                        save_path.display()
                                    );
                                }
                            }
                            Err(e) => self.error_banner = Some(e.to_string()),
                        }
                    }
                }
                DialogAction::DeletePages { pages } => {
                    if let Some(tab) = self.active_tab_mut() {
                        match pdf_engine::delete_pages(&tab.pdf_bytes, &pages) {
                            Ok(nb) => {
                                let _ = tab.apply_edit(nb);
                                self.status_message = format!("Đã xóa {} trang.", pages.len());
                            }
                            Err(e) => self.error_banner = Some(e.to_string()),
                        }
                    }
                }
                DialogAction::ReorderPages { new_order } => {
                    if let Some(tab) = self.active_tab_mut() {
                        let old_cur = tab.current_page;
                        let next_cur = new_order
                            .iter()
                            .position(|&p| p == old_cur)
                            .unwrap_or(0);
                        match pdf_engine::reorder_pages(&tab.pdf_bytes, &new_order) {
                            Ok(nb) => {
                                if let Err(e) = tab.apply_edit(nb) {
                                    self.error_banner = Some(e.to_string());
                                } else {
                                    tab.go_to_page(next_cur);
                                    self.canvas_state.selected_annot = None;
                                    self.canvas_state.selected_word_rects.clear();
                                    self.canvas_state.selected_text.clear();
                                    self.canvas_state.selected_text_page = None;
                                    self.status_message = tr("Reordered {0} pages.")
                                        .replace("{0}", &new_order.len().to_string());
                                }
                            }
                            Err(e) => self.error_banner = Some(e.to_string()),
                        }
                    }
                }
                DialogAction::RotatePages { pages, delta_deg } => {
                    if let Some(tab) = self.active_tab_mut() {
                        match pdf_engine::rotate_pages(&tab.pdf_bytes, &pages, delta_deg) {
                            Ok(nb) => {
                                let _ = tab.apply_edit(nb);
                                self.status_message = format!("Đã xoay {} trang.", pages.len());
                            }
                            Err(e) => self.error_banner = Some(e.to_string()),
                        }
                    }
                }
                DialogAction::CropPages {
                    pages,
                    top,
                    bottom,
                    left,
                    right,
                } => {
                    if let Some(tab) = self.active_tab_mut() {
                        match pdf_engine::crop_pages(&tab.pdf_bytes, &pages, top, bottom, left, right) {
                            Ok(nb) => {
                                let _ = tab.apply_edit(nb);
                                self.status_message = format!("Đã cắt lề {} trang.", pages.len());
                            }
                            Err(e) => self.error_banner = Some(e.to_string()),
                        }
                    }
                }
                DialogAction::PrintNow(opts) => {
                    if let Some(tab) = self.active_tab() {
                        let bytes = tab.pdf_bytes.clone();
                        let cur = tab.current_page;
                        let tot = tab.page_count();
                        let tx = self.bg_tx.clone();
                        let ctx_c = ctx.clone();
                        self.bg_busy_label = Some("Đang gửi lệnh in...".to_owned());
                        std::thread::spawn(move || {
                            match printing::print_pdf(&bytes, cur, tot, &opts) {
                                Ok(n) => {
                                    let _ = tx.send(BgEvent::PrintFinished(n));
                                }
                                Err(e) => {
                                    let _ = tx.send(BgEvent::Error(e.to_string()));
                                }
                            }
                            ctx_c.request_repaint();
                        });
                    }
                }
                DialogAction::ConfirmSignedSave { choice, is_save_as } => match choice {
                    SignedSaveChoice::SaveAnyway => {
                        let outcome = if is_save_as {
                            self.save_as_active_file_with_outcome(true)
                        } else {
                            self.save_active_file_with_outcome(true)
                        };
                        if self.pending_close.is_some() {
                            if outcome == SaveTabOutcome::Saved {
                                self.advance_pending_close_flow(ctx);
                            } else {
                                self.pending_close = None;
                            }
                        }
                    }
                    SignedSaveChoice::SaveAs => {
                        let outcome = self.save_as_active_file_with_outcome(true);
                        if self.pending_close.is_some() {
                            if outcome == SaveTabOutcome::Saved {
                                self.advance_pending_close_flow(ctx);
                            } else {
                                self.pending_close = None;
                            }
                        }
                    }
                    SignedSaveChoice::Cancel => {
                        self.pending_close = None;
                    }
                },
                DialogAction::ConfirmUnsavedClose { tab_id, choice } => match choice {
                    UnsavedChoice::Save => {
                        if let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) {
                            self.active_tab_idx = idx;
                            match self.save_active_file_with_outcome(false) {
                                SaveTabOutcome::Saved => {
                                    self.advance_pending_close_flow(ctx);
                                }
                                SaveTabOutcome::DeferredSignedConfirm => {}
                                SaveTabOutcome::CancelledOrError => {
                                    self.pending_close = None;
                                }
                            }
                        } else {
                            self.advance_pending_close_flow(ctx);
                        }
                    }
                    UnsavedChoice::Discard => {
                        if let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) {
                            self.tabs[idx].is_modified = false;
                            self.tabs[idx].is_new_unsaved = false;
                        }
                        self.advance_pending_close_flow(ctx);
                    }
                    UnsavedChoice::Cancel => {
                        self.pending_close = None;
                    }
                },
                DialogAction::ConfirmCloseMultipleTabs {
                    confirmed,
                    dont_ask_again,
                    is_app_exit,
                } => {
                    if confirmed {
                        if dont_ask_again && self.settings.warn_on_close_multiple_tabs {
                            self.settings.warn_on_close_multiple_tabs = false;
                            self.settings.save();
                        }
                        self.pending_close = Some(PendingCloseFlow::AllTabs { is_app_exit });
                        self.advance_pending_close_flow(ctx);
                    } else {
                        self.pending_close = None;
                    }
                }
                DialogAction::SelectStamp(name) => {
                    self.settings.stamp_name = name;
                    self.settings.save();
                    self.tool = ToolKind::Stamp;
                }
                DialogAction::StartUsbSignDrag { config } => {
                    self.pending_usb_sign = Some(config);
                    self.tool = ToolKind::UsbSignBox;
                    self.status_message =
                        "Hãy kéo chọn khung chữ ký trên trang PDF để ký số bằng USB Token."
                            .to_owned();
                }
                DialogAction::RunUsbSignTextSearch {
                    config,
                    search_text,
                    match_mode,
                    batch_folder,
                } => {
                    if let Some(dir) = batch_folder {
                        self.spawn_usb_sign_batch(ctx, config, search_text, match_mode, dir);
                    } else if let Some(tab) = self.active_tab() {
                        match digital_signing::find_text_signature_locations(
                            &tab.pdf_bytes,
                            &search_text,
                            match_mode,
                        ) {
                            Ok(locs) if !locs.is_empty() => {
                                self.spawn_usb_sign_current(ctx, config, locs);
                            }
                            Ok(_) => {
                                self.error_banner =
                                    Some(format!("Không tìm thấy văn bản mốc '{search_text}'."));
                            }
                            Err(e) => self.error_banner = Some(e.to_string()),
                        }
                    }
                }
                DialogAction::RevalidateSignatures => {
                    if let Some(tab) = self.active_tab_mut() {
                        let sigs = tab.refresh_signatures().to_vec();
                        self.active_dialog = Some(ActiveDialog::SignaturesList(sigs));
                    }
                }
                DialogAction::UpdateAnnotProperties {
                    page_index,
                    annot_index,
                    stroke_hex,
                    fill_hex,
                    line_width,
                    contents,
                } => {
                    if let Some(tab) = self.active_tab_mut() {
                        match pdf_engine::update_annotation_properties(
                            &tab.pdf_bytes,
                            page_index,
                            annot_index,
                            stroke_hex.as_deref(),
                            fill_hex.as_deref(),
                            Some(line_width),
                            Some(&contents),
                        ) {
                            Ok(nb) => {
                                let _ = tab.apply_edit(nb);
                                let refreshed = tab
                                    .ensure_annots(page_index)
                                    .iter()
                                    .find(|a| a.annot_index == annot_index)
                                    .cloned();
                                if let Some(ref mut sel) = self.canvas_state.selected_annot
                                    && sel.page_index == page_index
                                    && sel.annot_index == annot_index
                                {
                                    if let Some(info) = refreshed {
                                        sel.stroke_color = info.stroke_color;
                                        sel.fill_color = info.fill_color;
                                        sel.line_width = info.line_width;
                                        sel.contents = info.contents;
                                        sel.freetext_style = info.freetext_style;
                                    } else {
                                        sel.stroke_color = stroke_hex;
                                        sel.fill_color = fill_hex;
                                        sel.line_width = line_width;
                                        sel.contents = contents;
                                    }
                                }
                                self.status_message = "Đã cập nhật thuộc tính chú thích.".to_owned();
                            }
                            Err(e) => self.error_banner = Some(e.to_string()),
                        }
                    }
                }
                DialogAction::StatusMessage(m) => self.status_message = m,
                DialogAction::ErrorMessage(e) => self.error_banner = Some(e),
            }
        }
    }

    fn show_menu_bar(&mut self, ctx: &Context, ui: &mut Ui) {
        egui::menu::bar(ui, |ui| {
            // --- File Menu ---
            ui.menu_button(tr("&File"), |ui| {
                if ui.button(format!("{}  (Ctrl+N)", tr("New Empty Document"))).clicked() {
                    self.new_empty_document();
                    ui.close_menu();
                }
                if ui.button(format!("{}  (Ctrl+O)", tr("Open..."))).clicked() {
                    self.open_file_dialog();
                    ui.close_menu();
                }
                ui.menu_button(tr("Recent Files"), |ui| {
                    if self.settings.recent_files.is_empty() {
                        ui.label(tr("No Recent Files"));
                    } else {
                        let recents = self.settings.recent_files.clone();
                        for r in recents {
                            if ui.button(&r).clicked() {
                                self.open_pdf_path(PathBuf::from(&r));
                                ui.close_menu();
                            }
                        }
                        ui.separator();
                        if ui.button(tr("Clear Recent Files")).clicked() {
                            self.settings.clear_recent_files();
                            self.status_message = tr("Recent files list cleared.");
                            ui.close_menu();
                        }
                    }
                });
                ui.separator();
                if ui.button(format!("{}  (Ctrl+S)", tr("Save"))).clicked() {
                    self.save_active_file(false);
                    ui.close_menu();
                }
                if ui.button(format!("{}  (Ctrl+Shift+S)", tr("Save As..."))).clicked() {
                    self.save_as_active_file(false);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(format!("{}  (Ctrl+P)", tr("Print..."))).clicked() {
                    self.open_print_dialog();
                    ui.close_menu();
                }
                if ui.button(tr("Document Properties...")).clicked() {
                    if let Some(tab) = self.active_tab() {
                        let st = build_doc_properties_state(tab.file_path.as_ref(), &tab.pdf_bytes);
                        self.active_dialog = Some(ActiveDialog::DocProperties(st));
                    }
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(format!("{}  (Ctrl+W)", tr("Close Current Tab"))).clicked() {
                    self.request_close_tab(ctx, self.active_tab_idx);
                    ui.close_menu();
                }
                if ui.button(tr("Close All Tabs")).clicked() {
                    self.request_close_all_tabs(ctx, false);
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(format!("{}  (Ctrl+Q)", tr("Exit"))).clicked() {
                    self.request_close_all_tabs(ctx, true);
                    ui.close_menu();
                }
            });

            // --- Edit Menu ---
            ui.menu_button(tr("&Edit"), |ui| {
                let (can_u, can_r) = self
                    .active_tab()
                    .map(|t| (t.can_undo(), t.can_redo()))
                    .unwrap_or((false, false));
                if ui
                    .add_enabled(can_u, egui::Button::new(format!("{}  (Ctrl+Z)", tr("Undo"))))
                    .clicked()
                {
                    if let Some(t) = self.active_tab_mut() {
                        t.undo();
                    }
                    ui.close_menu();
                }
                if ui
                    .add_enabled(can_r, egui::Button::new(format!("{}  (Ctrl+Y)", tr("Redo"))))
                    .clicked()
                {
                    if let Some(t) = self.active_tab_mut() {
                        t.redo();
                    }
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(format!("{}  (Ctrl+C)", tr("Copy Text"))).clicked() {
                    if !self.canvas_state.selected_text.is_empty() {
                        ctx.copy_text(self.canvas_state.selected_text.clone());
                    }
                    ui.close_menu();
                }
                if ui.button(format!("{}  (Ctrl+V)", tr("Paste Image"))).clicked() {
                    self.paste_clipboard_image();
                    ui.close_menu();
                }
                if ui.button(format!("{}  (Ctrl+F)", tr("Find..."))).clicked() {
                    self.focus_search_box = true;
                    ui.close_menu();
                }
            });

            // --- View Menu ---
            ui.menu_button(tr("&View"), |ui| {
                if ui.button(format!("{}  (Ctrl++)", tr("Zoom In"))).clicked() {
                    if let Some(t) = self.active_tab_mut() {
                        let z = t.zoom * 1.2;
                        t.set_zoom(z);
                    }
                    ui.close_menu();
                }
                if ui.button(format!("{}  (Ctrl+-)", tr("Zoom Out"))).clicked() {
                    if let Some(t) = self.active_tab_mut() {
                        let z = t.zoom / 1.2;
                        t.set_zoom(z);
                    }
                    ui.close_menu();
                }
                if ui.button(format!("{}  (Ctrl+1)", tr("Actual Size"))).clicked() {
                    if let Some(t) = self.active_tab_mut() {
                        t.set_zoom(1.0);
                    }
                    ui.close_menu();
                }
                if ui.button(format!("{}  (Ctrl+0)", tr("Fit Page"))).clicked() {
                    let vp = self.canvas_state.last_viewport_size;
                    if let Some(t) = self.active_tab_mut() {
                        t.fit_page(vp);
                    }
                    ui.close_menu();
                }
                if ui.button(format!("{}  (Ctrl+2)", tr("Fit Width"))).clicked() {
                    let vx = self.canvas_state.last_viewport_size.x;
                    if let Some(t) = self.active_tab_mut() {
                        t.fit_width(vx);
                    }
                    ui.close_menu();
                }
                ui.separator();
                ui.menu_button(tr("Page Display"), |ui| {
                    if ui
                        .selectable_label(self.settings.view_mode == ViewMode::Single, tr("Single Page View"))
                        .clicked()
                    {
                        self.set_view_mode(ViewMode::Single);
                        ui.close_menu();
                    }
                    if ui
                        .selectable_label(
                            self.settings.view_mode == ViewMode::Continuous,
                            tr("Continuous View (Scroll Vertically)"),
                        )
                        .clicked()
                    {
                        self.set_view_mode(ViewMode::Continuous);
                        ui.close_menu();
                    }
                });
                ui.menu_button(tr("Toolbars"), |ui| {
                    self.show_toolbar_visibility_menu(ui);
                });
                ui.separator();
                if ui.button(tr("Digital Signatures...")).clicked() {
                    if let Some(tab) = self.active_tab_mut() {
                        let sigs = tab.ensure_signatures().to_vec();
                        self.active_dialog = Some(ActiveDialog::SignaturesList(sigs));
                    }
                    ui.close_menu();
                }
                if ui.button(format!("{}  (F11)", tr("Fullscreen"))).clicked() {
                    let next = !self.is_fullscreen;
                    self.set_fullscreen(ctx, next);
                    ui.close_menu();
                }
            });

            // --- Document Menu (Matching V1.5) ---
            ui.menu_button(tr("&Document"), |ui| {
                let (cur, tot) = self
                    .active_tab()
                    .map(|t| (t.current_page, t.page_count()))
                    .unwrap_or((0, 1));
                if ui.button(tr("Insert Pages...")).clicked() {
                    self.open_insert_pages_dialog();
                    ui.close_menu();
                }
                if ui.button(tr("Insert Empty Pages...")).clicked() {
                    self.active_dialog = Some(ActiveDialog::InsertEmpty(InsertEmptyState {
                        paper_idx: 0,
                        landscape: false,
                        count: 1,
                        position_mode: 0,
                        current_page: cur,
                        total_pages: tot,
                    }));
                    ui.close_menu();
                }
                if ui.button(tr("Extract Pages...")).clicked() {
                    self.active_dialog = Some(ActiveDialog::ExtractPages(ExtractPagesState {
                        mode: 0,
                        range_str: String::new(),
                        delete_after: false,
                        current_page: cur,
                        total_pages: tot,
                    }));
                    ui.close_menu();
                }
                if ui.button(tr("Delete Pages...")).clicked() {
                    self.active_dialog = Some(ActiveDialog::DeletePages(DeletePagesState {
                        mode: 0,
                        range_str: String::new(),
                        current_page: cur,
                        total_pages: tot,
                    }));
                    ui.close_menu();
                }
                if ui
                    .button(format!("{}  (Ctrl+Shift+M)", tr("Reorder Pages...")))
                    .clicked()
                {
                    self.open_reorder_pages_dialog();
                    ui.close_menu();
                }
                if ui.button(tr("Rotate Pages...")).clicked() {
                    self.active_dialog = Some(ActiveDialog::RotatePages(RotatePagesState {
                        angle_idx: 0,
                        scope: 0,
                        range_str: String::new(),
                        current_page: cur,
                        total_pages: tot,
                    }));
                    ui.close_menu();
                }
                if ui.button(tr("Crop Pages...")).clicked() {
                    self.active_dialog = Some(ActiveDialog::CropPages(CropPagesState {
                        top: 0.0,
                        bottom: 0.0,
                        left: 0.0,
                        right: 0.0,
                        all_pages: false,
                        current_page: cur,
                        total_pages: tot,
                    }));
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(tr("Signing -> Add Signature...")).clicked() {
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter("Image", &["png", "jpg", "jpeg"])
                        .pick_file()
                    {
                        self.settings.last_signature_image = p.display().to_string();
                        self.settings.save();
                        self.tool = ToolKind::ImageSignature;
                        self.status_message = "Bấm hoặc kéo trên trang PDF để đặt ảnh chữ ký.".to_owned();
                    }
                    ui.close_menu();
                }
                if ui.button(tr("Sign with USB Token...")).clicked() {
                    self.active_dialog = Some(ActiveDialog::UsbTokenSign(
                        UsbTokenDialogState::new(
                            &self.settings.last_pkcs11_lib,
                            &self.settings.last_signature_image,
                        ),
                    ));
                    ui.close_menu();
                }
                ui.separator();
                if ui.button(tr("Attach a File...")).clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_file()
                        && let Ok(data) = std::fs::read(&p)
                        && let Some(tab) = self.active_tab_mut()
                    {
                        let fname = p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("attachment.bin");
                        match pdf_engine::attach_file(&tab.pdf_bytes, fname, &data) {
                            Ok(nb) => {
                                let _ = tab.apply_edit(nb);
                                self.status_message = format!("Đã đính kèm tệp '{fname}' vào PDF.");
                            }
                            Err(e) => self.error_banner = Some(e.to_string()),
                        }
                    }
                    ui.close_menu();
                }
                if ui.button(tr("OCR Pages... / Extract Text")).clicked() {
                    self.active_dialog = Some(ActiveDialog::OcrExtract(build_ocr_state(cur, tot)));
                    ui.close_menu();
                }
            });

            // --- Comments & Tools Menu ---
            ui.menu_button(tr("&Comments"), |ui| {
                let items = [
                    (ToolKind::StickyNote, "Sticky Note"),
                    (ToolKind::Typewriter, "Typewriter"),
                    (ToolKind::TextBox, "Text Box"),
                    (ToolKind::Highlight, "Highlight Text"),
                    (ToolKind::Underline, "Underline Text"),
                    (ToolKind::Strikeout, "Strikeout Text"),
                    (ToolKind::Line, "Line Tool"),
                    (ToolKind::Arrow, "Arrow Tool"),
                    (ToolKind::Leader, "Leader Tool"),
                    (ToolKind::Rect, "Rectangle Tool"),
                    (ToolKind::Oval, "Oval Tool"),
                    (ToolKind::Pencil, "Pencil (Draw)"),
                    (ToolKind::Eraser, "Eraser (Remove Annotation)"),
                ];
                for (tk, label) in items {
                    if ui.selectable_label(self.tool == tk, tr(label)).clicked() {
                        self.tool = tk;
                        self.canvas_state.leader_draft = None;
                        ui.close_menu();
                    }
                }
                if ui.button(tr("Stamp Tool")).clicked() {
                    self.active_dialog = Some(ActiveDialog::StampPicker {
                        current: self.settings.stamp_name.clone(),
                        custom: self.settings.stamp_name.clone(),
                    });
                    ui.close_menu();
                }
            });

            // --- Language Menu ---
            ui.menu_button(tr("Language"), |ui| {
                if ui
                    .selectable_label(self.settings.language == Language::Vi, tr("Vietnamese"))
                    .clicked()
                {
                    self.settings.language = Language::Vi;
                    set_current_lang(Language::Vi);
                    self.settings.save();
                    ui.close_menu();
                }
                if ui
                    .selectable_label(self.settings.language == Language::En, tr("English"))
                    .clicked()
                {
                    self.settings.language = Language::En;
                    set_current_lang(Language::En);
                    self.settings.save();
                    ui.close_menu();
                }
            });

            // --- Help Menu ---
            ui.menu_button(tr("&Help"), |ui| {
                if ui.button("Giới thiệu Tron PDF Viewer v1.5 (Pure Rust)").clicked() {
                    self.active_dialog = Some(ActiveDialog::About);
                    ui.close_menu();
                }
            });
        });
    }

    fn set_fullscreen(&mut self, ctx: &Context, enable: bool) {
        if self.is_fullscreen == enable {
            return;
        }
        if enable {
            self.was_maximized_before_fullscreen = self.settings.window_maximized;
        }
        self.is_fullscreen = enable;
        self.fullscreen_settle_frames = 4;
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(enable));
        if !enable && self.was_maximized_before_fullscreen {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        }
        ctx.request_repaint();
    }

    fn set_view_mode(&mut self, mode: ViewMode) {
        self.settings.view_mode = mode;
        self.settings.save();
        for t in &mut self.tabs {
            t.view_mode = mode;
        }
    }

    /// Render a single atomic item of the Standard toolbar. Returns `true` if a one-shot
    /// action button was clicked (so an overflow popup can close automatically).
    fn render_standard_item(&mut self, ui: &mut Ui, item: StdTbItem) -> bool {
        let mut action_clicked = false;
        match item {
            StdTbItem::Sep => {
                ui.separator();
            }
            StdTbItem::NewDoc => {
                if icon_button(ui, IconKind::NewDoc, false, true, &tr("New Empty Document")).clicked() {
                    self.new_empty_document();
                    action_clicked = true;
                }
            }
            StdTbItem::Open => {
                if icon_button(ui, IconKind::Open, false, true, &tr("Open...")).clicked() {
                    self.open_file_dialog();
                    action_clicked = true;
                }
            }
            StdTbItem::Save => {
                if icon_button(ui, IconKind::Save, false, true, &tr("Save")).clicked() {
                    self.save_active_file(false);
                    action_clicked = true;
                }
            }
            StdTbItem::SaveAs => {
                if icon_button(ui, IconKind::SaveAs, false, true, &tr("Save As...")).clicked() {
                    self.save_as_active_file(false);
                    action_clicked = true;
                }
            }
            StdTbItem::Print => {
                if icon_button(ui, IconKind::Print, false, true, &tr("Print...")).clicked() {
                    self.open_print_dialog();
                    action_clicked = true;
                }
            }
            StdTbItem::Undo => {
                let can_u = self.active_tab().is_some_and(|t| t.can_undo());
                if icon_button(ui, IconKind::Undo, false, can_u, &tr("Undo")).clicked()
                    && let Some(t) = self.active_tab_mut()
                {
                    t.undo();
                    action_clicked = true;
                }
            }
            StdTbItem::Redo => {
                let can_r = self.active_tab().is_some_and(|t| t.can_redo());
                if icon_button(ui, IconKind::Redo, false, can_r, &tr("Redo")).clicked()
                    && let Some(t) = self.active_tab_mut()
                {
                    t.redo();
                    action_clicked = true;
                }
            }
            StdTbItem::Copy => {
                if icon_button(
                    ui,
                    IconKind::Copy,
                    false,
                    !self.canvas_state.selected_text.is_empty(),
                    &tr("Copy Text"),
                )
                .clicked()
                {
                    ui.ctx().copy_text(self.canvas_state.selected_text.clone());
                    self.status_message = "Đã sao chép văn bản đã chọn.".to_owned();
                    action_clicked = true;
                }
            }
            StdTbItem::Paste => {
                if icon_button(ui, IconKind::Paste, false, true, &tr("Paste Image")).clicked() {
                    self.paste_clipboard_image();
                    action_clicked = true;
                }
            }
            StdTbItem::Hand => {
                if icon_button(ui, IconKind::Hand, self.tool == ToolKind::Hand, true, &tr("Hand Tool")).clicked() {
                    self.tool = ToolKind::Hand;
                    action_clicked = true;
                }
            }
            StdTbItem::SelectText => {
                if icon_button(
                    ui,
                    IconKind::SelectText,
                    self.tool == ToolKind::SelectText,
                    true,
                    &tr("Select Text Tool"),
                )
                .clicked()
                {
                    self.tool = ToolKind::SelectText;
                    action_clicked = true;
                }
            }
            StdTbItem::Snapshot => {
                if icon_button(
                    ui,
                    IconKind::Snapshot,
                    self.tool == ToolKind::Snapshot,
                    true,
                    &tr("Snapshot Tool"),
                )
                .clicked()
                {
                    self.tool = ToolKind::Snapshot;
                    action_clicked = true;
                }
            }
            StdTbItem::ZoomOut => {
                if icon_button(ui, IconKind::ZoomOut, false, true, &tr("Zoom Out")).clicked()
                    && let Some(t) = self.active_tab_mut()
                {
                    let z = t.zoom / 1.2;
                    t.set_zoom(z);
                }
            }
            StdTbItem::ZoomCombo => {
                let cur_zoom_pct = self
                    .active_tab()
                    .map(|t| format!("{}%", (t.zoom * 100.0).round() as i32))
                    .unwrap_or_else(|| "100%".to_owned());
                ComboBox::from_id_salt("zoom_combo")
                    .width(74.0)
                    .selected_text(&cur_zoom_pct)
                    .show_ui(ui, |ui| {
                        for &pct in &[50, 75, 100, 125, 150, 200, 300] {
                            let lbl = format!("{pct}%");
                            if ui.selectable_label(cur_zoom_pct == lbl, &lbl).clicked() {
                                self.settings.preferred_zoom = lbl;
                                self.settings.save();
                                if let Some(t) = self.active_tab_mut() {
                                    t.set_zoom(pct as f32 / 100.0);
                                }
                            }
                        }
                        if ui.selectable_label(false, tr("Fit Page")).clicked() {
                            let vp = self.canvas_state.last_viewport_size;
                            if let Some(t) = self.active_tab_mut() {
                                t.fit_page(vp);
                            }
                        }
                        if ui.selectable_label(false, tr("Fit Width")).clicked() {
                            let vx = self.canvas_state.last_viewport_size.x;
                            if let Some(t) = self.active_tab_mut() {
                                t.fit_width(vx);
                            }
                        }
                    });
            }
            StdTbItem::ZoomIn => {
                if icon_button(ui, IconKind::ZoomIn, false, true, &tr("Zoom In")).clicked()
                    && let Some(t) = self.active_tab_mut()
                {
                    let z = t.zoom * 1.2;
                    t.set_zoom(z);
                }
            }
            StdTbItem::ActualSize => {
                if icon_button(ui, IconKind::ActualSize, false, true, &tr("Actual Size (1:1)")).clicked()
                    && let Some(t) = self.active_tab_mut()
                {
                    t.set_zoom(1.0);
                    action_clicked = true;
                }
            }
            StdTbItem::FitPage => {
                if icon_button(ui, IconKind::FitPage, false, true, &tr("Fit Page")).clicked() {
                    let vp = self.canvas_state.last_viewport_size;
                    if let Some(t) = self.active_tab_mut() {
                        t.fit_page(vp);
                    }
                    action_clicked = true;
                }
            }
            StdTbItem::FitWidth => {
                if icon_button(ui, IconKind::FitWidth, false, true, &tr("Fit Width")).clicked() {
                    let vx = self.canvas_state.last_viewport_size.x;
                    if let Some(t) = self.active_tab_mut() {
                        t.fit_width(vx);
                    }
                    action_clicked = true;
                }
            }
            StdTbItem::Fullscreen => {
                if icon_button(ui, IconKind::Fullscreen, self.is_fullscreen, true, &tr("Fullscreen")).clicked() {
                    let next = !self.is_fullscreen;
                    self.set_fullscreen(ui.ctx(), next);
                    action_clicked = true;
                }
            }
            StdTbItem::ReorderPages => {
                let can_reorder = self.active_tab().is_some_and(|t| t.page_count() > 0);
                if icon_button(
                    ui,
                    IconKind::ReorderPages,
                    false,
                    can_reorder,
                    &format!("{} (Ctrl+Shift+M)", tr("Reorder Pages...")),
                )
                .clicked()
                {
                    self.open_reorder_pages_dialog();
                    action_clicked = true;
                }
            }
            StdTbItem::SearchBox => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    let resp = ui.add(
                        TextEdit::singleline(&mut self.search_input)
                            .desired_width(146.0)
                            .hint_text(tr("Find...")),
                    );
                    if self.focus_search_box {
                        resp.request_focus();
                        self.focus_search_box = false;
                    }
                    let enter_hit = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let shift_held = ui.input(|i| i.modifiers.shift);
                    if enter_hit || icon_button(ui, IconKind::Search, false, true, &tr("Find...")).clicked() {
                        let q = self.search_input.clone();
                        if let Some(t) = self.active_tab_mut() {
                            if t.search_query == q.trim() && !t.search_matches.is_empty() {
                                if shift_held {
                                    t.prev_search_match();
                                } else {
                                    t.next_search_match();
                                }
                            } else {
                                let count = t.run_search(&q);
                                self.status_message = format!("Tìm thấy {count} kết quả cho '{q}'.");
                            }
                        }
                    }
                    if let Some(t) = self.active_tab()
                        && !t.search_matches.is_empty()
                    {
                        let cur_i = t.current_match_index.map(|i| i + 1).unwrap_or(0);
                        ui.label(format!("{cur_i}/{}", t.search_matches.len()));
                        if ui.small_button("◀").clicked()
                            && let Some(t) = self.active_tab_mut()
                        {
                            t.prev_search_match();
                        }
                        if ui.small_button("▶").clicked()
                            && let Some(t) = self.active_tab_mut()
                        {
                            t.next_search_match();
                        }
                    }
                });
            }
        }
        action_clicked
    }

    /// Render a single atomic item of the Annotations toolbar.
    fn render_annotation_item(&mut self, ui: &mut Ui, item: AnnotTbItem) -> bool {
        let mut action_clicked = false;
        match item {
            AnnotTbItem::Sep => {
                ui.separator();
            }
            AnnotTbItem::Tool(ic, tk, lbl) => {
                if icon_button(ui, ic, self.tool == tk, true, &tr(lbl)).clicked() {
                    let applied_markup = matches!(
                        tk,
                        ToolKind::Highlight | ToolKind::Underline | ToolKind::Strikeout
                    ) && self.canvas_state.selected_text_page.is_some()
                        && !self.canvas_state.selected_word_rects.is_empty();
                    if applied_markup
                        && let Some(pno) = self.canvas_state.selected_text_page
                    {
                        let rects = self.canvas_state.selected_word_rects.clone();
                        let (kind, col) = match tk {
                            ToolKind::Highlight => (
                                pdf_engine::MarkupKind::Highlight,
                                self.settings.highlight_color.clone(),
                            ),
                            ToolKind::Underline => (
                                pdf_engine::MarkupKind::Underline,
                                self.settings.underline_color.clone(),
                            ),
                            _ => (
                                pdf_engine::MarkupKind::Strikeout,
                                self.settings.strikeout_color.clone(),
                            ),
                        };
                        let line_w = self.settings.line_width;
                        if let Some(tab) = self.active_tab_mut() {
                            match pdf_engine::add_markup_annotation(
                                &tab.pdf_bytes,
                                pno,
                                kind,
                                &rects,
                                &col,
                                line_w,
                            ) {
                                Ok(nb) => {
                                    let _ = tab.apply_edit(nb);
                                    self.canvas_state.selected_word_rects.clear();
                                    self.canvas_state.selected_text.clear();
                                    self.canvas_state.selected_text_page = None;
                                    self.status_message = match kind {
                                        pdf_engine::MarkupKind::Highlight => {
                                            tr("Added Highlight annotation.")
                                        }
                                        pdf_engine::MarkupKind::Underline => {
                                            "Đã thêm gạch chân (Underline).".to_owned()
                                        }
                                        pdf_engine::MarkupKind::Strikeout => {
                                            "Đã thêm gạch ngang (Strikeout).".to_owned()
                                        }
                                    };
                                }
                                Err(e) => self.error_banner = Some(e.to_string()),
                            }
                        }
                    } else {
                        self.tool = tk;
                        self.canvas_state.selected_annot = None;
                        self.canvas_state.leader_draft = None;
                        if tk == ToolKind::Leader {
                            self.status_message =
                                "Công cụ Leader: Nhấp chọn điểm đặt đầu mũi tên (Bước 1/3), sau đó chọn điểm gãy khúc và điểm đặt chữ."
                                    .to_owned();
                        }
                    }
                    action_clicked = true;
                }
            }
            AnnotTbItem::Stamp => {
                if icon_button(ui, IconKind::Stamp, self.tool == ToolKind::Stamp, true, &tr("Stamp Tool")).clicked() {
                    self.active_dialog = Some(ActiveDialog::StampPicker {
                        current: self.settings.stamp_name.clone(),
                        custom: self.settings.stamp_name.clone(),
                    });
                    action_clicked = true;
                }
            }
            AnnotTbItem::ImageSignature => {
                if icon_button(
                    ui,
                    IconKind::Signature,
                    self.tool == ToolKind::ImageSignature,
                    true,
                    &tr("Signing -> Add Signature..."),
                )
                .clicked()
                {
                    if let Some(p) = rfd::FileDialog::new()
                        .add_filter("Image", &["png", "jpg", "jpeg"])
                        .pick_file()
                    {
                        self.settings.last_signature_image = p.display().to_string();
                        self.settings.save();
                        self.tool = ToolKind::ImageSignature;
                    }
                    action_clicked = true;
                }
            }
            AnnotTbItem::UsbToken => {
                if icon_button(
                    ui,
                    IconKind::UsbToken,
                    self.tool == ToolKind::UsbSignBox,
                    true,
                    &tr("Sign with USB Token..."),
                )
                .clicked()
                {
                    self.active_dialog = Some(ActiveDialog::UsbTokenSign(UsbTokenDialogState::new(
                        &self.settings.last_pkcs11_lib,
                        &self.settings.last_signature_image,
                    )));
                    action_clicked = true;
                }
            }
            AnnotTbItem::StrokeColor => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    ui.label("Nét:");
                    let display_hex = self.active_stroke_display_hex();
                    let mut stroke_c = hex_to_color32(&display_hex);
                    if ui.color_edit_button_srgba(&mut stroke_c).changed() {
                        let new_hex = color32_to_hex(stroke_c);
                        if self.canvas_state.selected_annot.is_some() {
                            self.apply_style_to_selected_annot(Some(new_hex), None);
                        } else {
                            match self.tool {
                                ToolKind::Highlight => self.settings.highlight_color = new_hex,
                                ToolKind::Underline => self.settings.underline_color = new_hex,
                                ToolKind::Strikeout => self.settings.strikeout_color = new_hex,
                                _ => self.settings.stroke_color = new_hex,
                            }
                            self.settings.save();
                        }
                    }
                });
            }
            AnnotTbItem::LineWidth => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    ui.label("Độ dày:");
                    let mut lw = self
                        .canvas_state
                        .selected_annot
                        .as_ref()
                        .and_then(|s| {
                            if let Some(ref ldr) =
                                s.freetext_style.as_ref().and_then(|m| m.leader.as_ref())
                            {
                                Some(ldr.line_width)
                            } else if !matches!(s.subtype.as_str(), "FreeText" | "Highlight" | "Text") {
                                Some(s.line_width)
                            } else {
                                None
                            }
                        })
                        .unwrap_or(self.settings.line_width);
                    if ui
                        .add(
                            egui::DragValue::new(&mut lw)
                                .range(0.5..=12.0)
                                .speed(0.5)
                                .suffix(" pt"),
                        )
                        .changed()
                    {
                        self.settings.line_width = lw;
                        self.settings.save();
                        self.apply_style_to_selected_annot(None, Some(lw));
                    }
                });
            }
        }
        action_clicked
    }

    fn active_stroke_display_hex(&self) -> String {
        if let Some(ref sel) = self.canvas_state.selected_annot {
            if sel.subtype == "FreeText" {
                if let Some(ref meta) = sel.freetext_style {
                    if let Some(ref bc) = meta.border_color_hex {
                        return bc.clone();
                    }
                    return meta.text_color_hex.clone();
                }
            }
            if let Some(ref sc) = sel.stroke_color {
                return sc.clone();
            }
        }
        match self.tool {
            ToolKind::Highlight => self.settings.highlight_color.clone(),
            ToolKind::Underline => self.settings.underline_color.clone(),
            ToolKind::Strikeout => self.settings.strikeout_color.clone(),
            _ => self.settings.stroke_color.clone(),
        }
    }

    fn apply_style_to_selected_annot(&mut self, stroke_hex: Option<String>, line_width: Option<f32>) {
        let Some(sel) = self.canvas_state.selected_annot.clone() else {
            return;
        };
        if let Some(tab) = self.active_tab_mut()
            && let Ok(nb) = pdf_engine::update_annotation_properties(
                &tab.pdf_bytes,
                sel.page_index,
                sel.annot_index,
                stroke_hex.as_deref(),
                None,
                line_width,
                None,
            )
        {
            let _ = tab.apply_edit(nb);
            let refreshed = tab
                .ensure_annots(sel.page_index)
                .iter()
                .find(|a| a.annot_index == sel.annot_index)
                .cloned();
            if let Some(ref mut s) = self.canvas_state.selected_annot {
                if let Some(info) = refreshed {
                    s.stroke_color = info.stroke_color;
                    s.fill_color = info.fill_color;
                    s.line_width = info.line_width;
                    s.freetext_style = info.freetext_style;
                } else {
                    if let Some(h) = stroke_hex {
                        s.stroke_color = Some(h);
                    }
                    if let Some(w) = line_width {
                        s.line_width = w;
                    }
                }
            }
        }
    }

    /// Context menu (right-click on menu bar or any toolbar strip) matching V1.5 Python Screenshot 2.
    fn show_toolbar_visibility_menu(&mut self, ui: &mut Ui) {
        let mut changed = false;
        if ui
            .checkbox(
                &mut self.settings.show_standard_toolbar,
                tr("Standard Toolbar"),
            )
            .changed()
        {
            changed = true;
        }
        if ui
            .checkbox(
                &mut self.settings.show_annotations_toolbar,
                tr("Annotations Toolbar"),
            )
            .changed()
        {
            changed = true;
        }
        if ui
            .checkbox(
                &mut self.settings.show_formatting_toolbar,
                tr("Text Formatting Toolbar"),
            )
            .changed()
        {
            changed = true;
        }
        if changed {
            self.settings.save();
        }
        ui.separator();
        if ui.button(tr("Reset Toolbar Layout")).clicked() {
            self.settings.reset_toolbar_layout();
            self.status_message = tr("Reset Toolbar Layout");
            ui.close_menu();
        }
    }

    /// Draw a draggable PyQt-style dotted grip handle (`⋮⋮`) on the left of a toolbar.
    fn draw_toolbar_grip(&mut self, ui: &mut Ui, id: ToolbarId) {
        let (rect, resp) = ui.allocate_exact_size(vec2(10.0, 24.0), Sense::click_and_drag());
        if ui.is_rect_visible(rect) {
            let dot_col = if resp.hovered() || self.dragging_toolbar == Some(id) {
                Color32::from_rgb(0x00, 0x78, 0xD7)
            } else {
                Color32::from_rgb(0x9A, 0x9A, 0x9A)
            };
            if resp.hovered() || self.dragging_toolbar == Some(id) {
                ui.painter()
                    .rect_filled(rect, 2.0, Color32::from_rgba_unmultiplied(0, 120, 215, 30));
            }
            let cx0 = rect.left() + 3.0;
            let cx1 = rect.left() + 7.0;
            for row in 0..4 {
                let cy = rect.top() + 5.0 + row as f32 * 4.5;
                ui.painter().circle_filled(pos2(cx0, cy), 1.1, dot_col);
                ui.painter().circle_filled(pos2(cx1, cy), 1.1, dot_col);
            }
        }
        if resp.hovered() {
            ui.ctx().set_cursor_icon(if self.dragging_toolbar.is_some() {
                CursorIcon::Grabbing
            } else {
                CursorIcon::Grab
            });
        }
        if resp.drag_started() {
            self.dragging_toolbar = Some(id);
        }
        resp.on_hover_text(format!(
            "{} — Kéo để di chuyển / ghép hàng, chuột phải để bật/tắt",
            tr(id.translation_key())
        ));
    }

    /// Render all visible toolbars in their customizable multi-row dock layout with drag-and-drop
    /// reordering and right-click visibility menu anywhere on the toolbar area.
    fn show_movable_toolbar_dock(&mut self, ctx: &Context) {
        #[derive(Clone, Copy)]
        enum DropTarget {
            Slot { row: usize, col: usize, x_line: f32, y_min: f32, y_max: f32 },
            NewRow { insert_row: usize, y_line: f32, x_min: f32, x_max: f32 },
        }

        let visible_rows: Vec<(usize, Vec<ToolbarId>)> = self
            .settings
            .toolbar_rows
            .iter()
            .enumerate()
            .filter_map(|(r_idx, row)| {
                let vis: Vec<ToolbarId> = row
                    .iter()
                    .copied()
                    .filter(|id| self.settings.is_toolbar_visible(*id))
                    .collect();
                if vis.is_empty() {
                    None
                } else {
                    Some((r_idx, vis))
                }
            })
            .collect();

        let mut row_rects: Vec<(usize, Rect)> = Vec::new();
        let mut item_rects: Vec<(usize, usize, ToolbarId, Rect)> = Vec::new();
        let mut active_overflow_popup: Option<(ToolbarId, Rect, usize)> = None;
        let has_search_matches = self
            .active_tab()
            .is_some_and(|t| !t.search_matches.is_empty());

        for (vis_r_idx, (real_r_idx, row_items)) in visible_rows.iter().enumerate() {
            let panel_resp = TopBottomPanel::top(format!("movable_tb_row_{vis_r_idx}"))
                .frame(
                    Frame::NONE
                        .fill(Color32::from_rgb(0xF4, 0xF4, 0xF4))
                        .stroke(Stroke::new(0.5_f32, Color32::from_rgb(0xD4, 0xD4, 0xD4)))
                        .inner_margin(egui::Margin::symmetric(4, 2)),
                )
                .show(ctx, |ui| {
                    // Attach right-click context menu to the entire row background (including empty space)
                    let bg_interact = ui.interact(
                        ui.max_rect(),
                        Id::new(("tb_row_ctx_bg", vis_r_idx)),
                        Sense::click(),
                    );
                    bg_interact.context_menu(|ui| self.show_toolbar_visibility_menu(ui));

                    let row_avail_w = (ui.available_width() - 4.0).max(80.0);
                    let sep_total = (row_items.len().saturating_sub(1) as f32) * 12.0;
                    let desired_widths: Vec<f32> = row_items
                        .iter()
                        .map(|&tb_id| toolbar_desired_width(tb_id, has_search_matches))
                        .collect();
                    let budgets = compute_toolbar_budgets(
                        (row_avail_w - sep_total).max(60.0),
                        &desired_widths,
                    );

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        for (col_idx, &tb_id) in row_items.iter().enumerate() {
                            if col_idx > 0 {
                                ui.separator();
                            }
                            let budget = budgets[col_idx];
                            let start_x = ui.cursor().left();
                            let tb_resp = ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                self.draw_toolbar_grip(ui, tb_id);
                                let inner_budget = (budget - TB_GRIP_W).max(0.0);
                                let item_widths = toolbar_item_widths(tb_id, has_search_matches);
                                let is_sep = toolbar_item_is_sep(tb_id);
                                let (vis_count, has_overflow) = split_toolbar_overflow(
                                    &item_widths,
                                    &is_sep,
                                    inner_budget,
                                    TB_OVERFLOW_BTN_W,
                                );

                                // Render only items that cleanly fit within this toolbar's budget
                                self.render_toolbar_slice(ui, tb_id, 0..vis_count);

                                if has_overflow {
                                    let is_open = self.open_overflow_toolbar == Some(tb_id);
                                    let hidden_count = (vis_count..item_widths.len())
                                        .filter(|&i| !is_sep[i])
                                        .count();
                                    let ov_resp = draw_overflow_chevron_button(ui, is_open, hidden_count);
                                    if ov_resp.clicked() {
                                        self.open_overflow_toolbar =
                                            if is_open { None } else { Some(tb_id) };
                                    }
                                    if self.open_overflow_toolbar == Some(tb_id) {
                                        active_overflow_popup =
                                            Some((tb_id, ov_resp.rect, vis_count));
                                    }
                                } else if self.open_overflow_toolbar == Some(tb_id) {
                                    // Window widened so every item now fits — close popup
                                    self.open_overflow_toolbar = None;
                                }
                            });
                            let r = Rect::from_min_max(
                                pos2(start_x, tb_resp.response.rect.top()),
                                tb_resp.response.rect.max,
                            );
                            item_rects.push((*real_r_idx, col_idx, tb_id, r));
                        }
                    });
                });
            row_rects.push((*real_r_idx, panel_resp.response.rect));
        }

        // Render floating Qt-style overflow popup strip underneath the active `»` button
        if let Some((tb_id, btn_rect, start_idx)) = active_overflow_popup {
            let screen = ctx.screen_rect();
            let item_widths = toolbar_item_widths(tb_id, has_search_matches);
            let is_sep = toolbar_item_is_sep(tb_id);
            let mut first_idx = start_idx;
            while first_idx < is_sep.len() && is_sep[first_idx] {
                first_idx += 1;
            }
            let est_popup_w: f32 = item_widths[first_idx..]
                .iter()
                .sum::<f32>()
                .clamp(80.0, (screen.width() - 24.0).max(160.0))
                + 18.0;
            let popup_x = (btn_rect.right() - est_popup_w)
                .clamp(screen.left() + 8.0, (screen.right() - est_popup_w - 8.0).max(screen.left() + 8.0));
            let popup_pos = pos2(popup_x, btn_rect.bottom() + 2.0);

            let mut close_popup = ctx.input(|i| i.key_pressed(Key::Escape));
            let area_resp = Area::new(Id::new(("tb_overflow_popup", tb_id)))
                .order(Order::Foreground)
                .fixed_pos(popup_pos)
                .show(ctx, |ui| {
                    Frame::NONE
                        .fill(Color32::from_rgb(0xF6, 0xF6, 0xF6))
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0xB5, 0xB5, 0xB5)))
                        .corner_radius(3.0)
                        .inner_margin(egui::Margin::symmetric(6, 4))
                        .shadow(egui::Shadow {
                            offset: [0, 3],
                            blur: 8,
                            spread: 0,
                            color: Color32::from_black_alpha(55),
                        })
                        .show(ui, |ui| {
                            ui.set_max_width((screen.width() - 24.0).max(160.0));
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
                                if self.render_toolbar_slice(ui, tb_id, first_idx..item_widths.len()) {
                                    close_popup = true;
                                }
                            });
                        });
                });

            // Close when clicking outside both the popup and its `»` trigger button
            // (keep open while an inner ComboBox or ColorPicker popup is open!)
            if !close_popup
                && !ctx.memory(|m| m.any_popup_open())
                && ctx.input(|i| i.pointer.any_pressed())
                && let Some(pos) = ctx.input(|i| i.pointer.interact_pos())
                && !area_resp.response.rect.expand(2.0).contains(pos)
                && !btn_rect.expand(2.0).contains(pos)
            {
                close_popup = true;
            }
            if close_popup {
                self.open_overflow_toolbar = None;
            }
        }

        // Handle active toolbar drag-and-drop visual overlay & drop commit
        if let Some(drag_id) = self.dragging_toolbar {
            ctx.set_cursor_icon(CursorIcon::Grabbing);
            let pointer_pos = ctx.input(|i| i.pointer.hover_pos().or(i.pointer.interact_pos()));
            let mut drop_target: Option<DropTarget> = None;

            if let Some(pos) = pointer_pos {
                // Floating ghost pill following cursor
                Area::new(Id::new("dragging_toolbar_ghost"))
                    .order(Order::Tooltip)
                    .fixed_pos(pos + vec2(12.0, 12.0))
                    .show(ctx, |ui| {
                        Frame::NONE
                            .fill(Color32::from_rgba_unmultiplied(204, 228, 247, 235))
                            .stroke(Stroke::new(1.5_f32, Color32::from_rgb(0, 120, 215)))
                            .corner_radius(4.0)
                            .inner_margin(egui::Margin::symmetric(10, 5))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(format!("⋮⋮ {}", tr(drag_id.translation_key())))
                                        .strong()
                                        .color(Color32::BLACK),
                                );
                            });
                    });

                // Compute drop target (new row above/below or side-by-side slot on an existing row)
                if let Some((first_r, first_rect)) = row_rects.first()
                    && pos.y < first_rect.top() + 4.0
                {
                    drop_target = Some(DropTarget::NewRow {
                        insert_row: *first_r,
                        y_line: first_rect.top(),
                        x_min: first_rect.left(),
                        x_max: first_rect.right(),
                    });
                } else if let Some((_, last_rect)) = row_rects.last()
                    && pos.y > last_rect.bottom() - 2.0
                {
                    drop_target = Some(DropTarget::NewRow {
                        insert_row: self.settings.toolbar_rows.len(),
                        y_line: last_rect.bottom(),
                        x_min: last_rect.left(),
                        x_max: last_rect.right(),
                    });
                } else {
                    for &(real_r, r_rect) in &row_rects {
                        if pos.y >= r_rect.top() && pos.y <= r_rect.bottom() {
                            if (pos.y - r_rect.top()) < 5.0 {
                                drop_target = Some(DropTarget::NewRow {
                                    insert_row: real_r,
                                    y_line: r_rect.top(),
                                    x_min: r_rect.left(),
                                    x_max: r_rect.right(),
                                });
                            } else if (r_rect.bottom() - pos.y) < 5.0 {
                                drop_target = Some(DropTarget::NewRow {
                                    insert_row: real_r + 1,
                                    y_line: r_rect.bottom(),
                                    x_min: r_rect.left(),
                                    x_max: r_rect.right(),
                                });
                            } else {
                                // Find horizontal slot within this row
                                let mut chosen: Option<DropTarget> = None;
                                let row_items: Vec<_> = item_rects
                                    .iter()
                                    .filter(|(r, _, _, _)| *r == real_r)
                                    .collect();
                                for &(_, col, _, irec) in &row_items {
                                    if pos.x <= irec.center().x {
                                        chosen = Some(DropTarget::Slot {
                                            row: real_r,
                                            col: *col,
                                            x_line: irec.left(),
                                            y_min: r_rect.top() + 2.0,
                                            y_max: r_rect.bottom() - 2.0,
                                        });
                                        break;
                                    }
                                }
                                if chosen.is_none() {
                                    let end_x = row_items
                                        .last()
                                        .map(|(_, _, _, r)| r.right() + 4.0)
                                        .unwrap_or(r_rect.left() + 8.0);
                                    chosen = Some(DropTarget::Slot {
                                        row: real_r,
                                        col: row_items.len(),
                                        x_line: end_x,
                                        y_min: r_rect.top() + 2.0,
                                        y_max: r_rect.bottom() - 2.0,
                                    });
                                }
                                drop_target = chosen;
                            }
                            break;
                        }
                    }
                }

                // Draw bright blue drop guide bar
                if let Some(dt) = drop_target {
                    let fg = ctx.layer_painter(egui::LayerId::new(
                        Order::Foreground,
                        Id::new("toolbar_drop_guide"),
                    ));
                    let blue = Color32::from_rgb(0x00, 0x78, 0xD7);
                    match dt {
                        DropTarget::Slot {
                            x_line,
                            y_min,
                            y_max,
                            ..
                        } => {
                            fg.line_segment([pos2(x_line, y_min), pos2(x_line, y_max)], Stroke::new(3.0_f32, blue));
                        }
                        DropTarget::NewRow {
                            y_line,
                            x_min,
                            x_max,
                            ..
                        } => {
                            fg.line_segment([pos2(x_min, y_line), pos2(x_max, y_line)], Stroke::new(3.0_f32, blue));
                        }
                    }
                }
            }

            // Commit drop when primary mouse button is released
            if !ctx.input(|i| i.pointer.primary_down()) {
                self.dragging_toolbar = None;
                if let Some(dt) = drop_target {
                    let coords = match dt {
                        DropTarget::Slot { row, col, .. } => (row, Some(col)),
                        DropTarget::NewRow { insert_row, .. } => (insert_row, None),
                    };
                    self.apply_toolbar_drop(drag_id, coords);
                }
            }
        }
    }

    fn apply_toolbar_drop(&mut self, drag_id: ToolbarId, target: (usize, Option<usize>)) {
        let (target_row, target_col_opt) = target;
        // Remove drag_id from its old position first, adjusting indices carefully
        let mut old_pos: Option<(usize, usize)> = None;
        for (r_i, row) in self.settings.toolbar_rows.iter().enumerate() {
            if let Some(c_i) = row.iter().position(|&x| x == drag_id) {
                old_pos = Some((r_i, c_i));
                break;
            }
        }
        let Some((old_r, old_c)) = old_pos else {
            return;
        };

        match target_col_opt {
            Some(mut col) => {
                self.settings.toolbar_rows[old_r].remove(old_c);
                if old_r == target_row && old_c < col {
                    col = col.saturating_sub(1);
                }
                if target_row < self.settings.toolbar_rows.len() {
                    let row = &mut self.settings.toolbar_rows[target_row];
                    let clamped = col.min(row.len());
                    row.insert(clamped, drag_id);
                } else {
                    self.settings.toolbar_rows.push(vec![drag_id]);
                }
            }
            None => {
                self.settings.toolbar_rows[old_r].remove(old_c);
                let ins = target_row.min(self.settings.toolbar_rows.len());
                self.settings.toolbar_rows.insert(ins, vec![drag_id]);
            }
        }

        self.settings.normalize_toolbar_rows();
        self.settings.save();
        self.status_message = format!("Đã di chuyển {}.", tr(drag_id.translation_key()));
    }

    /// Render a slice of items for the given toolbar (shared by main bar and `»` overflow popup).
    /// Returns `true` if a one-shot action button was clicked.
    fn render_toolbar_slice(
        &mut self,
        ui: &mut Ui,
        tb_id: ToolbarId,
        range: std::ops::Range<usize>,
    ) -> bool {
        let mut clicked = false;
        match tb_id {
            ToolbarId::Standard => {
                for &item in &STD_TB_ITEMS[range] {
                    if self.render_standard_item(ui, item) {
                        clicked = true;
                    }
                }
            }
            ToolbarId::Annotations => {
                for &item in &ANNOT_TB_ITEMS[range] {
                    if self.render_annotation_item(ui, item) {
                        clicked = true;
                    }
                }
            }
            ToolbarId::Formatting => {
                let mut fmt_changed = false;
                for &item in &FMT_TB_ITEMS[range] {
                    let (act, chg) = self.render_formatting_item(ui, item);
                    if act {
                        clicked = true;
                    }
                    if chg {
                        fmt_changed = true;
                    }
                }
                if fmt_changed {
                    self.settings.save();
                    self.apply_formatting_to_selected_freetext();
                }
            }
        }
        clicked
    }

    fn render_formatting_item(&mut self, ui: &mut Ui, item: FmtTbItem) -> (bool, bool) {
        const FONTS: &[&str] = &[
            "Times New Roman",
            "Arial",
            "Calibri",
            "Segoe UI",
            "Tahoma",
            "Courier New",
        ];
        const SIZES: &[u16] = &[8, 9, 10, 11, 12, 14, 16, 18, 20, 24, 28, 36, 48, 72];

        let mut action_clicked = false;
        let mut fmt_changed = false;
        match item {
            FmtTbItem::Sep => {
                ui.separator();
            }
            FmtTbItem::FontFamily => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    ui.label("Font:");
                    ComboBox::from_id_salt("fmt_font")
                        .width(126.0)
                        .selected_text(&self.settings.font_family)
                        .show_ui(ui, |ui| {
                            for &f in FONTS {
                                if ui
                                    .selectable_label(self.settings.font_family == f, f)
                                    .clicked()
                                {
                                    self.settings.font_family = f.to_owned();
                                    fmt_changed = true;
                                }
                            }
                        });
                });
            }
            FmtTbItem::FontSize => {
                ComboBox::from_id_salt("fmt_size")
                    .width(48.0)
                    .selected_text(self.settings.font_size.to_string())
                    .show_ui(ui, |ui| {
                        for &s in SIZES {
                            if ui
                                .selectable_label(self.settings.font_size == s, s.to_string())
                                .clicked()
                            {
                                self.settings.font_size = s;
                                fmt_changed = true;
                            }
                        }
                    });
            }
            FmtTbItem::Bold => {
                if ui.selectable_label(self.settings.is_bold, RichText::new(" B ").strong()).clicked() {
                    self.settings.is_bold = !self.settings.is_bold;
                    fmt_changed = true;
                    action_clicked = true;
                }
            }
            FmtTbItem::Italic => {
                if ui.selectable_label(self.settings.is_italic, RichText::new(" I ").italics()).clicked() {
                    self.settings.is_italic = !self.settings.is_italic;
                    fmt_changed = true;
                    action_clicked = true;
                }
            }
            FmtTbItem::Underline => {
                if ui
                    .selectable_label(self.settings.is_underline, RichText::new(" U ").underline())
                    .clicked()
                {
                    self.settings.is_underline = !self.settings.is_underline;
                    fmt_changed = true;
                    action_clicked = true;
                }
            }
            FmtTbItem::Strikeout => {
                if ui
                    .selectable_label(self.settings.is_strikeout, RichText::new(" S ").strikethrough())
                    .clicked()
                {
                    self.settings.is_strikeout = !self.settings.is_strikeout;
                    fmt_changed = true;
                    action_clicked = true;
                }
            }
            FmtTbItem::Align(idx, lbl) => {
                if ui.selectable_label(self.settings.text_align == idx, lbl).clicked() {
                    self.settings.text_align = idx;
                    fmt_changed = true;
                    action_clicked = true;
                }
            }
            FmtTbItem::TextColor => {
                let mut picked_color: Option<String> = None;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    ui.label("Màu chữ:");
                    let mut tc = hex_to_color32(&self.settings.text_color);
                    if ui.color_edit_button_srgba(&mut tc).changed() {
                        picked_color = Some(color32_to_hex(tc));
                    }
                    // Quick color swatches matching V1.5 README (Red, Blue, Yellow, Black)
                    for (hex, c32, name) in [
                        ("#D32F2F", Color32::from_rgb(211, 47, 47), "Đỏ"),
                        ("#1565C0", Color32::from_rgb(21, 101, 192), "Xanh dương"),
                        ("#F9A825", Color32::from_rgb(249, 168, 37), "Vàng"),
                        ("#000000", Color32::BLACK, "Đen"),
                    ] {
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::click());
                        ui.painter().rect_filled(r, 2.0, c32);
                        ui.painter().rect_stroke(
                            r,
                            2.0,
                            Stroke::new(1.0_f32, Color32::GRAY),
                            egui::StrokeKind::Inside,
                        );
                        if resp.on_hover_text(name).clicked() {
                            picked_color = Some(hex.to_owned());
                            action_clicked = true;
                        }
                    }
                });
                if let Some(new_hex) = picked_color {
                    self.apply_format_color_pick(new_hex);
                }
            }
            FmtTbItem::BorderColor => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;
                    ui.label("Màu viền:");
                    let mut bc = hex_to_color32(&self.settings.text_border_color);
                    if ui
                        .color_edit_button_srgba(&mut bc)
                        .on_hover_text("Màu viền khung chữ / Text Box / bảng (mặc định đen)")
                        .changed()
                    {
                        self.settings.text_border_color = color32_to_hex(bc);
                        fmt_changed = true;
                    }
                });
            }
        }
        (action_clicked, fmt_changed)
    }

    fn apply_format_color_pick(&mut self, new_hex: String) {
        self.settings.text_color = new_hex.clone();
        if let Some(ref sel) = self.canvas_state.selected_annot {
            if sel.subtype == "FreeText" {
                self.settings.save();
                self.apply_formatting_to_selected_freetext();
            } else {
                self.settings.save();
                self.apply_style_to_selected_annot(Some(new_hex), None);
            }
            return;
        }
        match self.tool {
            ToolKind::Highlight => self.settings.highlight_color = new_hex,
            ToolKind::Underline => self.settings.underline_color = new_hex,
            ToolKind::Strikeout => self.settings.strikeout_color = new_hex,
            ToolKind::Line
            | ToolKind::Arrow
            | ToolKind::Rect
            | ToolKind::Oval
            | ToolKind::Pencil
            | ToolKind::StickyNote => self.settings.stroke_color = new_hex,
            _ => {}
        }
        self.settings.save();
    }

    fn apply_formatting_to_selected_freetext(&mut self) {
        let Some(sel) = self.canvas_state.selected_annot.clone() else {
            return;
        };
        if sel.subtype != "FreeText" {
            return;
        }
        let table = sel
            .freetext_style
            .as_ref()
            .and_then(|m| m.table.clone());
        let has_grid_border = table
            .as_ref()
            .is_some_and(|t| t.table_mode && t.show_grid_border);
        let border_width = sel
            .freetext_style
            .as_ref()
            .map(|m| m.border_width)
            .unwrap_or(0.0);
        let border_color_hex = if border_width > 0.0 || has_grid_border {
            Some(self.settings.text_border_color.clone())
        } else {
            sel.freetext_style
                .as_ref()
                .and_then(|m| m.border_color_hex.clone())
        };
        let fill_color_hex = sel
            .freetext_style
            .as_ref()
            .and_then(|m| m.fill_color_hex.clone());

        let leader = sel
            .freetext_style
            .as_ref()
            .and_then(|m| m.leader.clone());
        let spec = pdf_engine::FreeTextSpec {
            rect: sel.cur_rect,
            text: sel.contents.clone(),
            font_family: self.settings.font_family.clone(),
            font_size: self.settings.font_size as f32,
            is_bold: self.settings.is_bold,
            is_italic: self.settings.is_italic,
            is_underline: self.settings.is_underline,
            is_strikeout: self.settings.is_strikeout,
            align: self.settings.text_align,
            text_color_hex: self.settings.text_color.clone(),
            border_color_hex: border_color_hex.clone(),
            fill_color_hex: fill_color_hex.clone(),
            border_width,
            table,
            leader,
        };
        let updated_info = if let Some(tab) = self.active_tab_mut()
            && let Ok(nb) = pdf_engine::update_freetext_annotation(
                &tab.pdf_bytes,
                sel.page_index,
                sel.annot_index,
                &spec,
                true,
            )
        {
            let _ = tab.apply_edit(nb);
            tab.ensure_annots(sel.page_index)
                .iter()
                .find(|a| a.annot_index == sel.annot_index)
                .map(|a| (a.ui_rect, a.freetext_style.clone()))
        } else {
            None
        };
        if let Some((new_rect, new_style)) = updated_info
            && let Some(ref mut s) = self.canvas_state.selected_annot
        {
            s.cur_rect = new_rect;
            s.orig_rect = new_rect;
            s.freetext_style = new_style;
        }
    }

    fn show_tab_bar(&mut self, ctx: &Context, ui: &mut Ui) {
        let mut switch_to: Option<usize> = None;
        let mut close_idx: Option<usize> = None;

        ui.horizontal_wrapped(|ui| {
            for (idx, tab) in self.tabs.iter().enumerate() {
                let is_active = idx == self.active_tab_idx;
                let bg = if is_active {
                    Color32::from_rgb(0xFF, 0xF9, 0xC4) // Signature yellow tab highlight matching V1.5
                } else {
                    Color32::from_rgb(0xE0, 0xE0, 0xE0)
                };
                Frame::NONE
                    .fill(bg)
                    .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0xBD, 0xBD, 0xBD)))
                    .corner_radius(3.0)
                    .inner_margin(egui::Margin::symmetric(8, 3))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let title = tab.title();
                            let lbl = if is_active {
                                RichText::new(title).strong().color(Color32::BLACK)
                            } else {
                                RichText::new(title).color(Color32::from_rgb(40, 40, 40))
                            };
                            if ui.add(egui::Label::new(lbl).sense(egui::Sense::click())).clicked() {
                                switch_to = Some(idx);
                            }
                            if ui.small_button("×").clicked() {
                                close_idx = Some(idx);
                            }
                        });
                    });
            }
        });

        if let Some(i) = switch_to {
            self.active_tab_idx = i;
            self.canvas_state.inline_editor = None;
            self.canvas_state.leader_draft = None;
            self.canvas_state.selected_annot = None;
        }
        if let Some(i) = close_idx {
            self.request_close_tab(ctx, i);
        }
    }

    fn show_status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            // Left: status message + active tool
            if let Some(ref busy) = self.bg_busy_label {
                ui.spinner();
                ui.label(RichText::new(busy).strong().color(Color32::from_rgb(0, 90, 180)));
            } else {
                ui.label(&self.status_message);
            }
            ui.separator();
            ui.label(format!("Công cụ: {}", self.tool.display_name()));

            // Right/Center: page dimensions in cm + navigation cluster + rotate + view toggles
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(
                    ui,
                    IconKind::ContinuousView,
                    self.settings.view_mode == ViewMode::Continuous,
                    true,
                    &tr("Continuous View (Scroll Vertically)"),
                )
                .clicked()
                {
                    self.set_view_mode(ViewMode::Continuous);
                }
                if icon_button(
                    ui,
                    IconKind::SinglePage,
                    self.settings.view_mode == ViewMode::Single,
                    true,
                    &tr("Single Page View"),
                )
                .clicked()
                {
                    self.set_view_mode(ViewMode::Single);
                }
                ui.separator();

                if icon_button(
                    ui,
                    IconKind::ReorderPages,
                    false,
                    true,
                    &format!("{} (Ctrl+Shift+M)", tr("Reorder Pages...")),
                )
                .clicked()
                {
                    self.open_reorder_pages_dialog();
                }
                if icon_button(ui, IconKind::RotateCw, false, true, "Xoay 90° cùng chiều").clicked()
                    && let Some(tab) = self.active_tab_mut()
                {
                    let p = tab.current_page;
                    if let Ok(nb) = pdf_engine::rotate_pages(&tab.pdf_bytes, &[p], 90) {
                        let _ = tab.apply_edit(nb);
                    }
                }
                if icon_button(ui, IconKind::RotateCcw, false, true, "Xoay 90° ngược chiều").clicked()
                    && let Some(tab) = self.active_tab_mut()
                {
                    let p = tab.current_page;
                    if let Ok(nb) = pdf_engine::rotate_pages(&tab.pdf_bytes, &[p], -90) {
                        let _ = tab.apply_edit(nb);
                    }
                }
                ui.separator();

                let (cur_p, tot_p, cm_w, cm_h) = self
                    .active_tab()
                    .map(|t| {
                        let (w, h) = t.current_page_dimensions_cm();
                        (t.current_page, t.page_count(), w, h)
                    })
                    .unwrap_or((0, 1, 21.0, 29.7));

                if self.page_input_synced_page != cur_p {
                    self.page_input_buf = (cur_p + 1).to_string();
                    self.page_input_synced_page = cur_p;
                }

                if icon_button(ui, IconKind::LastPage, false, cur_p + 1 < tot_p, &tr("Last Page")).clicked()
                    && let Some(t) = self.active_tab_mut()
                {
                    let last = t.page_count().saturating_sub(1);
                    t.go_to_page(last);
                }
                if icon_button(ui, IconKind::NextPage, false, cur_p + 1 < tot_p, &tr("Next Page")).clicked()
                    && let Some(t) = self.active_tab_mut()
                {
                    let next = (t.current_page + 1).min(t.page_count().saturating_sub(1));
                    t.go_to_page(next);
                }
                ui.label(format!("/ {tot_p}"));
                let pg_resp = ui.add(TextEdit::singleline(&mut self.page_input_buf).desired_width(36.0));
                if pg_resp.lost_focus()
                    && ui.input(|i| i.key_pressed(Key::Enter))
                    && let Ok(num) = self.page_input_buf.trim().parse::<usize>()
                    && num >= 1
                    && let Some(t) = self.active_tab_mut()
                {
                    t.go_to_page(num - 1);
                }
                if icon_button(ui, IconKind::PrevPage, false, cur_p > 0, &tr("Previous Page")).clicked()
                    && let Some(t) = self.active_tab_mut()
                {
                    t.go_to_page(t.current_page.saturating_sub(1));
                }
                if icon_button(ui, IconKind::FirstPage, false, cur_p > 0, &tr("First Page")).clicked()
                    && let Some(t) = self.active_tab_mut()
                {
                    t.go_to_page(0);
                }
                ui.separator();
                ui.label(format!("{cm_w:.2} x {cm_h:.2} cm"));
            });
        });
    }
}

/// Fix Linux X11/Wayland Vietnamese IME (`fcitx5-lotus` / `fcitx5-unikey` / `ibus-bamboo`)
/// inside `egui-winit 0.31`: `egui-winit` ignores `Ime::Enabled` on Linux, so when an IME sends
/// a direct `ImeEvent::Commit` without a preceding `Preedit`, `egui::TextEdit` drops the text
/// whenever the cursor is not at index 0. Converting bare commits to `Event::Text` ensures every
/// Vietnamese character inserts cleanly at the cursor in all text editors.
pub fn normalize_linux_ime_events(events: &mut Vec<egui::Event>, preedit_active: &mut bool) {
    let mut out = Vec::with_capacity(events.len());
    for ev in events.drain(..) {
        match ev {
            egui::Event::Ime(egui::ImeEvent::Enabled) => {
                out.push(ev);
            }
            egui::Event::Ime(egui::ImeEvent::Preedit(ref s)) => {
                *preedit_active = !s.is_empty();
                out.push(ev);
            }
            egui::Event::Ime(egui::ImeEvent::Commit(s)) => {
                if !*preedit_active {
                    if !s.is_empty() && s != "\n" && s != "\r" {
                        out.push(egui::Event::Text(s));
                    }
                } else {
                    *preedit_active = false;
                    out.push(egui::Event::Ime(egui::ImeEvent::Commit(s)));
                }
            }
            egui::Event::Ime(egui::ImeEvent::Disabled) => {
                *preedit_active = false;
                out.push(ev);
            }
            other => out.push(other),
        }
    }
    *events = out;
}

impl eframe::App for PdfViewerApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        #[cfg(target_os = "linux")]
        ctx.input_mut(|i| {
            normalize_linux_ime_events(&mut i.events, &mut self.ime_preedit_active);
        });
        self.poll_ipc_messages(ctx);
        if !self.placement_initialized && self.ipc_guard.main_hwnd_ready() {
            self.ipc_guard
                .ensure_centered_normal_placement(self.settings.window_maximized);
            if self.settings.window_maximized {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
                ctx.request_repaint();
            }
            self.placement_initialized = true;
        }

        // Intercept OS window close (× button / Alt+F4) to warn on multiple tabs & prompt unsaved files
        if ctx.input(|i| i.viewport().close_requested()) && !self.allow_immediate_close {
            let needs_multi_warn = self.tabs.len() > 1 && self.settings.warn_on_close_multiple_tabs;
            let needs_unsaved_warn = self.tabs.iter().any(|t| t.needs_save_prompt());
            if self.bg_busy_label.is_some() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.error_banner =
                    Some("Vui lòng đợi tác vụ ký số / in ấn hoàn tất trước khi đóng.".to_owned());
            } else if needs_multi_warn || needs_unsaved_warn {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                if self.pending_close.is_none() {
                    self.request_close_all_tabs(ctx, true);
                }
            }
        }

        self.poll_bg_events();
        self.handle_shortcuts(ctx);

        // Handle OS Drag & Drop of PDF files
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .filter(|p| {
                    p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
                })
                .collect()
        });
        for path in dropped {
            self.open_pdf_path(path);
        }

        // Sync fullscreen state with actual OS viewport state so panels hide on the exact
        // same frame the window transitions, eliminating double-resize flicker.
        if let Some(os_fs) = ctx.input(|i| i.viewport().fullscreen)
            && os_fs != self.is_fullscreen
            && self.fullscreen_settle_frames == 0
        {
            self.is_fullscreen = os_fs;
        }
        let defer_tex = self.fullscreen_settle_frames > 0;
        if self.fullscreen_settle_frames > 0 {
            self.fullscreen_settle_frames -= 1;
            ctx.request_repaint();
        }
        let ui_fullscreen = ctx
            .input(|i| i.viewport().fullscreen)
            .unwrap_or(self.is_fullscreen);

        if self.window_state_settle_frames > 0 {
            self.window_state_settle_frames -= 1;
        } else if !self.is_fullscreen && self.fullscreen_settle_frames == 0 {
            let cur_max = self.ipc_guard.query_window_maximized().or_else(|| {
                ctx.input(|i| {
                    if i.viewport().minimized.unwrap_or(false) {
                        None
                    } else {
                        i.viewport().maximized
                    }
                })
            });
            if let Some(is_max) = cur_max
                && is_max != self.settings.window_maximized
            {
                self.settings.window_maximized = is_max;
                self.settings.save();
            }
        }
        if let Some(tab) = self.active_tab() {
            let new_title = format!("{} - {} v{}", tab.title(), APP_NAME, APP_VERSION);
            if new_title != self.last_window_title {
                self.last_window_title = new_title.clone();
                ctx.send_viewport_cmd(ViewportCommand::Title(new_title));
            }
        }

        // Top menus & movable dockable toolbars (hidden in Fullscreen)
        if !ui_fullscreen {
            TopBottomPanel::top("menu_bar_panel").show(ctx, |ui| {
                let bg_interact = ui.interact(
                    ui.max_rect(),
                    Id::new("menu_bar_ctx_bg"),
                    Sense::click(),
                );
                bg_interact.context_menu(|ui| self.show_toolbar_visibility_menu(ui));
                self.show_menu_bar(ctx, ui);
            });
            self.show_movable_toolbar_dock(ctx);
            TopBottomPanel::top("tabs_bar_panel").show(ctx, |ui| {
                self.show_tab_bar(ctx, ui);
            });
        }

        // Optional warning/error banner
        if let Some(ref warn) = self.pdfium_warning.clone() {
            TopBottomPanel::top("pdfium_warn_banner").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("⚠ {warn}")).color(Color32::from_rgb(180, 90, 0)));
                    if ui.small_button("Ẩn").clicked() {
                        self.pdfium_warning = None;
                    }
                });
            });
        }
        if let Some(ref err) = self.error_banner.clone() {
            TopBottomPanel::top("err_banner").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("✖ {err}")).color(Color32::from_rgb(200, 30, 30)));
                    if ui.small_button("Đóng").clicked() {
                        self.error_banner = None;
                    }
                });
            });
        }

        // Bottom status bar
        if !ui_fullscreen {
            TopBottomPanel::bottom("status_bar_panel").show(ctx, |ui| {
                self.show_status_bar(ui);
            });
        }

        // Central Interactive PDF Canvas
        self.canvas_state.clipboard_has_object = self.annot_clipboard.is_some();
        let mut style = self.current_tool_style();
        let tool = self.tool;
        let mut canvas_events = Vec::new();
        CentralPanel::default()
            .frame(Frame::NONE)
            .show(ctx, |ui| {
                if let Some(tab) = self.tabs.get_mut(self.active_tab_idx) {
                    canvas_events = canvas::show_canvas(
                        ui,
                        tab,
                        tool,
                        &mut style,
                        &mut self.canvas_state,
                        defer_tex,
                    );
                }
            });

        // Floating Exit Fullscreen button when mouse moves near top edge in Fullscreen mode
        if ui_fullscreen {
            let screen_rect = ctx.screen_rect();
            let near_top = ctx
                .input(|i| i.pointer.hover_pos())
                .is_some_and(|p| p.y <= 64.0);
            if near_top {
                Area::new(Id::new("floating_exit_fullscreen"))
                    .order(Order::Foreground)
                    .fixed_pos(pos2(screen_rect.right() - 210.0, 14.0))
                    .show(ctx, |ui| {
                        let btn = egui::Button::new(
                            RichText::new("×  Thoát toàn màn hình (Esc)")
                                .color(Color32::WHITE)
                                .strong(),
                        )
                        .fill(Color32::from_rgba_unmultiplied(32, 36, 42, 220))
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(90, 96, 106)))
                        .corner_radius(4.0);
                        if ui.add(btn).clicked() {
                            self.set_fullscreen(ctx, false);
                        }
                    });
            }
        }

        // Process canvas events
        for ev in canvas_events {
            match ev {
                CanvasEvent::StatusMessage(m) => self.status_message = m,
                CanvasEvent::ErrorMessage(e) => self.error_banner = Some(e),
                CanvasEvent::InspectSignature(sig) => {
                    self.active_dialog = Some(ActiveDialog::SignatureProps(sig));
                }
                CanvasEvent::ViewCertificate(cert) => {
                    self.active_dialog = Some(ActiveDialog::CertViewer(cert));
                }
                CanvasEvent::RevalidateSignature(sig) => {
                    if let Some(tab) = self.active_tab_mut() {
                        let sigs = tab.refresh_signatures().to_vec();
                        let refreshed = sigs
                            .into_iter()
                            .find(|s| s.field_name == sig.field_name && s.page_num == sig.page_num)
                            .unwrap_or(sig);
                        self.active_dialog = Some(ActiveDialog::SignatureProps(refreshed));
                    }
                }
                CanvasEvent::OpenDocumentProperties => {
                    if let Some(tab) = self.active_tab() {
                        let st = build_doc_properties_state(tab.file_path.as_ref(), &tab.pdf_bytes);
                        self.active_dialog = Some(ActiveDialog::DocProperties(st));
                    }
                }
                CanvasEvent::PasteClipboardImage { page_index, pdf_pt } => {
                    self.paste_clipboard_image_at(page_index, pdf_pt);
                }
                CanvasEvent::CopyAnnotation(sel) => {
                    self.canvas_state.selected_annot = Some(sel);
                    self.copy_selected_annotation();
                }
                CanvasEvent::PasteAnnotation { page_index, pdf_pt } => {
                    let _ = self.paste_copied_annotation_at(Some(page_index), pdf_pt);
                }
                CanvasEvent::ClearAnnotationClipboard => {
                    self.annot_clipboard = None;
                }
                CanvasEvent::EditAnnotProperties(sel) => {
                    let is_leader = sel
                        .freetext_style
                        .as_ref()
                        .is_some_and(|m| m.leader.is_some());
                    let transparent_fill = sel
                        .fill_color
                        .as_deref()
                        .is_none_or(|c| c.is_empty() || c.eq_ignore_ascii_case("transparent"));
                    let has_border = sel.subtype != "FreeText"
                        || sel
                            .freetext_style
                            .as_ref()
                            .is_some_and(|m| m.border_width > 0.0 || m.border_color_hex.is_some());
                    let default_stroke = if is_leader {
                        sel.freetext_style
                            .as_ref()
                            .map(|m| m.text_color_hex.clone())
                            .unwrap_or_else(|| self.settings.text_color.clone())
                    } else if sel.subtype == "FreeText" {
                        sel.freetext_style
                            .as_ref()
                            .and_then(|m| m.border_color_hex.clone())
                            .unwrap_or_else(|| self.settings.text_border_color.clone())
                    } else {
                        sel.stroke_color.unwrap_or_else(|| "#D32F2F".to_owned())
                    };
                    let init_lw = if let Some(ref ldr) =
                        sel.freetext_style.as_ref().and_then(|m| m.leader.as_ref())
                    {
                        ldr.line_width
                    } else {
                        sel.line_width
                    };
                    self.active_dialog = Some(ActiveDialog::AnnotProperties(AnnotPropertiesState {
                        page_index: sel.page_index,
                        annot_index: sel.annot_index,
                        subtype: sel.subtype,
                        is_leader,
                        has_border,
                        stroke_hex: default_stroke,
                        fill_hex: sel.fill_color.unwrap_or_else(|| "#FFFFFF".to_owned()),
                        transparent_fill,
                        line_width: init_lw,
                        contents: sel.contents,
                    }));
                }
                CanvasEvent::SyncFormattingFromAnnot(meta) => {
                    self.settings.font_family = meta.font_family;
                    self.settings.font_size = meta.font_size.round().clamp(6.0, 72.0) as u16;
                    self.settings.is_bold = meta.is_bold;
                    self.settings.is_italic = meta.is_italic;
                    self.settings.is_underline = meta.is_underline;
                    self.settings.is_strikeout = meta.is_strikeout;
                    self.settings.text_align = meta.align;
                    self.settings.text_color = meta.text_color_hex;
                    if let Some(bc) = meta.border_color_hex {
                        self.settings.text_border_color = bc;
                    }
                }
                CanvasEvent::StyleModifiedInEditor => {
                    self.settings.font_family = style.font_family.clone();
                    self.settings.font_size = style.font_size.round().clamp(6.0, 72.0) as u16;
                    self.settings.is_bold = style.is_bold;
                    self.settings.is_italic = style.is_italic;
                    self.settings.is_underline = style.is_underline;
                    self.settings.is_strikeout = style.is_strikeout;
                    self.settings.text_align = style.text_align;
                    self.settings.text_color = style.text_color.clone();
                    self.settings.text_border_color = style.text_border_color.clone();
                    self.settings.save();
                }
                CanvasEvent::UsbSignBoxDrawn { page_index, ui_rect } => {
                    if let Some(cfg) = self.pending_usb_sign.take() {
                        self.tool = ToolKind::Hand;
                        self.spawn_usb_sign_current(ctx, cfg, vec![(page_index, ui_rect)]);
                    }
                }
                CanvasEvent::OpenExternalFile(path) => {
                    let p = PathBuf::from(&path);
                    if p.exists() {
                        if p.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
                        {
                            self.open_pdf_path(p);
                        } else {
                            let _ = open::that(&p);
                        }
                    } else {
                        self.error_banner = Some(format!("{} {}", tr("Target file not found:"), path));
                    }
                }
                CanvasEvent::ZoomDelta(factor) => {
                    if let Some(tab) = self.active_tab_mut() {
                        let z = tab.zoom * factor;
                        tab.set_zoom(z);
                    }
                }
                CanvasEvent::ReturnToHandTool => {
                    self.switch_to_hand_tool();
                }
            }
        }

        // Render any active modal dialog
        let active_bytes = self
            .active_tab()
            .map(|t| t.pdf_bytes.clone())
            .unwrap_or_default();
        let dlg_actions = dialogs::show_active_dialog(ctx, &mut self.active_dialog, &active_bytes);
        if !dlg_actions.is_empty() {
            self.process_dialog_actions(ctx, dlg_actions);
        }

        // Replace winit's 4-way arrow (`IDC_SIZEALL`) on Windows with genuine Open-Hand / Closed-Hand cursors
        #[cfg(windows)]
        {
            let cur_icon = ctx.output(|o| o.cursor_icon);
            let hand_mode = match cur_icon {
                CursorIcon::Grab => 1u8,
                CursorIcon::Grabbing => 2u8,
                _ => 0u8,
            };
            if hand_mode != 0 {
                ctx.output_mut(|o| o.cursor_icon = CursorIcon::Default);
            }
            self.ipc_guard.apply_hand_cursor_override(hand_mode);
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let final_maximized = if self.is_fullscreen {
            self.was_maximized_before_fullscreen
        } else {
            self.ipc_guard
                .query_window_maximized()
                .unwrap_or(self.settings.window_maximized)
        };
        if final_maximized != self.settings.window_maximized {
            self.settings.window_maximized = final_maximized;
        }
        self.settings.save();
    }
}

// ============================================================================
// Qt-Style Toolbar Overflow Layout & Extension Button (`»`)
// ============================================================================

const TB_GRIP_W: f32 = 14.0;
const TB_OVERFLOW_BTN_W: f32 = 22.0;

#[derive(Clone, Copy)]
enum StdTbItem {
    NewDoc,
    Open,
    Save,
    SaveAs,
    Print,
    Sep,
    Undo,
    Redo,
    Copy,
    Paste,
    Hand,
    SelectText,
    Snapshot,
    ZoomOut,
    ZoomCombo,
    ZoomIn,
    ActualSize,
    FitPage,
    FitWidth,
    ReorderPages,
    Fullscreen,
    SearchBox,
}

const STD_TB_ITEMS: &[StdTbItem] = &[
    StdTbItem::NewDoc,
    StdTbItem::Open,
    StdTbItem::Save,
    StdTbItem::SaveAs,
    StdTbItem::Print,
    StdTbItem::Sep,
    StdTbItem::Undo,
    StdTbItem::Redo,
    StdTbItem::Copy,
    StdTbItem::Paste,
    StdTbItem::Sep,
    StdTbItem::Hand,
    StdTbItem::SelectText,
    StdTbItem::Snapshot,
    StdTbItem::Sep,
    StdTbItem::ZoomOut,
    StdTbItem::ZoomCombo,
    StdTbItem::ZoomIn,
    StdTbItem::ActualSize,
    StdTbItem::FitPage,
    StdTbItem::FitWidth,
    StdTbItem::ReorderPages,
    StdTbItem::Fullscreen,
    StdTbItem::Sep,
    StdTbItem::SearchBox,
];

#[derive(Clone, Copy)]
enum AnnotTbItem {
    Tool(IconKind, ToolKind, &'static str),
    Sep,
    Stamp,
    ImageSignature,
    UsbToken,
    StrokeColor,
    LineWidth,
}

const ANNOT_TB_ITEMS: &[AnnotTbItem] = &[
    AnnotTbItem::Tool(IconKind::StickyNote, ToolKind::StickyNote, "Sticky Note"),
    AnnotTbItem::Tool(IconKind::Typewriter, ToolKind::Typewriter, "Typewriter"),
    AnnotTbItem::Tool(IconKind::TextBox, ToolKind::TextBox, "Text Box"),
    AnnotTbItem::Sep,
    AnnotTbItem::Tool(IconKind::Highlight, ToolKind::Highlight, "Highlight Tool"),
    AnnotTbItem::Tool(IconKind::Underline, ToolKind::Underline, "Underline Tool"),
    AnnotTbItem::Tool(IconKind::Strikeout, ToolKind::Strikeout, "Strikeout Tool"),
    AnnotTbItem::Sep,
    AnnotTbItem::Tool(IconKind::Line, ToolKind::Line, "Line Tool"),
    AnnotTbItem::Tool(IconKind::Arrow, ToolKind::Arrow, "Arrow Tool"),
    AnnotTbItem::Tool(IconKind::Leader, ToolKind::Leader, "Leader Tool"),
    AnnotTbItem::Tool(IconKind::Rect, ToolKind::Rect, "Rectangle Tool"),
    AnnotTbItem::Tool(IconKind::Oval, ToolKind::Oval, "Oval Tool"),
    AnnotTbItem::Tool(IconKind::Pencil, ToolKind::Pencil, "Pencil (Draw)"),
    AnnotTbItem::Tool(IconKind::Eraser, ToolKind::Eraser, "Eraser (Remove Annotation)"),
    AnnotTbItem::Sep,
    AnnotTbItem::Stamp,
    AnnotTbItem::ImageSignature,
    AnnotTbItem::UsbToken,
    AnnotTbItem::Sep,
    AnnotTbItem::StrokeColor,
    AnnotTbItem::LineWidth,
];

#[derive(Clone, Copy)]
enum FmtTbItem {
    FontFamily,
    FontSize,
    Sep,
    Bold,
    Italic,
    Underline,
    Strikeout,
    Align(u8, &'static str),
    TextColor,
    BorderColor,
}

const FMT_TB_ITEMS: &[FmtTbItem] = &[
    FmtTbItem::FontFamily,
    FmtTbItem::FontSize,
    FmtTbItem::Sep,
    FmtTbItem::Bold,
    FmtTbItem::Italic,
    FmtTbItem::Underline,
    FmtTbItem::Strikeout,
    FmtTbItem::Sep,
    FmtTbItem::Align(0, "Trái"),
    FmtTbItem::Align(1, "Giữa"),
    FmtTbItem::Align(2, "Phải"),
    FmtTbItem::Sep,
    FmtTbItem::TextColor,
    FmtTbItem::Sep,
    FmtTbItem::BorderColor,
];

fn toolbar_item_widths(tb_id: ToolbarId, has_search_matches: bool) -> Vec<f32> {
    match tb_id {
        ToolbarId::Standard => STD_TB_ITEMS
            .iter()
            .map(|item| match item {
                StdTbItem::Sep => 10.0,
                StdTbItem::ZoomCombo => 82.0,
                StdTbItem::SearchBox => {
                    if has_search_matches {
                        266.0
                    } else {
                        184.0
                    }
                }
                _ => 30.0,
            })
            .collect(),
        ToolbarId::Annotations => ANNOT_TB_ITEMS
            .iter()
            .map(|item| match item {
                AnnotTbItem::Sep => 10.0,
                AnnotTbItem::StrokeColor => 76.0,
                AnnotTbItem::LineWidth => 106.0,
                _ => 30.0,
            })
            .collect(),
        ToolbarId::Formatting => FMT_TB_ITEMS
            .iter()
            .map(|item| match item {
                FmtTbItem::Sep => 10.0,
                FmtTbItem::FontFamily => 170.0,
                FmtTbItem::FontSize => 56.0,
                FmtTbItem::Bold | FmtTbItem::Italic | FmtTbItem::Underline | FmtTbItem::Strikeout => 26.0,
                FmtTbItem::Align(_, _) => 38.0,
                FmtTbItem::TextColor => 186.0,
                FmtTbItem::BorderColor => 108.0,
            })
            .collect(),
    }
}

fn toolbar_item_is_sep(tb_id: ToolbarId) -> Vec<bool> {
    match tb_id {
        ToolbarId::Standard => STD_TB_ITEMS
            .iter()
            .map(|i| matches!(i, StdTbItem::Sep))
            .collect(),
        ToolbarId::Annotations => ANNOT_TB_ITEMS
            .iter()
            .map(|i| matches!(i, AnnotTbItem::Sep))
            .collect(),
        ToolbarId::Formatting => FMT_TB_ITEMS
            .iter()
            .map(|i| matches!(i, FmtTbItem::Sep))
            .collect(),
    }
}

fn toolbar_desired_width(tb_id: ToolbarId, has_search_matches: bool) -> f32 {
    TB_GRIP_W + toolbar_item_widths(tb_id, has_search_matches).iter().sum::<f32>() + 4.0
}

/// Allocate horizontal budgets across 1..N toolbars sharing a single row (matching Qt's QToolBar).
/// Each toolbar gets a guaranteed minimum floor so none disappears completely, and remaining space
/// flows left-to-right up to each toolbar's desired width.
pub fn compute_toolbar_budgets(row_width: f32, desired_widths: &[f32]) -> Vec<f32> {
    let n = desired_widths.len();
    if n == 0 {
        return Vec::new();
    }
    let total_desired: f32 = desired_widths.iter().sum();
    if total_desired <= row_width {
        return desired_widths.to_vec();
    }
    let per_floor = (row_width / (n as f32)).min(130.0);
    let mut budgets: Vec<f32> = desired_widths
        .iter()
        .map(|&d| d.min(per_floor))
        .collect();
    let used: f32 = budgets.iter().sum();
    let mut extra = (row_width - used).max(0.0);
    for (b, &d) in budgets.iter_mut().zip(desired_widths.iter()) {
        if extra <= 0.0 {
            break;
        }
        let need = (d - *b).max(0.0);
        let give = need.min(extra);
        *b += give;
        extra -= give;
    }
    budgets
}

/// Split a toolbar's items into visible prefix `[0..vis_count]` and hidden overflow `[vis_count..]`.
/// Never leaves a dangling separator directly before the `»` overflow button.
pub fn split_toolbar_overflow(
    item_widths: &[f32],
    is_sep: &[bool],
    budget: f32,
    overflow_btn_w: f32,
) -> (usize, bool) {
    let total: f32 = item_widths.iter().sum();
    if total <= budget {
        return (item_widths.len(), false);
    }
    let avail = (budget - overflow_btn_w).max(0.0);
    let mut used = 0.0_f32;
    let mut vis = 0usize;
    for &w in item_widths {
        if used + w <= avail {
            used += w;
            vis += 1;
        } else {
            break;
        }
    }
    while vis > 0 && is_sep.get(vis - 1).copied().unwrap_or(false) {
        vis -= 1;
    }
    (vis, vis < item_widths.len())
}

/// Draw a crisp Qt-style toolbar overflow chevron button (`»`) using vector strokes.
fn draw_overflow_chevron_button(ui: &mut Ui, is_open: bool, hidden_count: usize) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(16.0, 24.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let bg = if is_open {
            Color32::from_rgb(0xCC, 0xE4, 0xF7)
        } else if resp.hovered() {
            Color32::from_rgb(0xE2, 0xE8, 0xF0)
        } else {
            Color32::from_rgb(0xEC, 0xEE, 0xF2)
        };
        let border = if is_open {
            Color32::from_rgb(0x00, 0x78, 0xD7)
        } else if resp.hovered() {
            Color32::from_rgb(0x8A, 0xA8, 0xC8)
        } else {
            Color32::from_rgb(0xC6, 0xC6, 0xC6)
        };
        let p = ui.painter();
        p.rect_filled(rect, 2.0, bg);
        p.rect_stroke(rect, 2.0, Stroke::new(1.0_f32, border), egui::StrokeKind::Inside);

        let st = Stroke::new(1.4_f32, Color32::from_rgb(0x33, 0x33, 0x33));
        let cy = rect.center().y;
        for dx in [-2.6_f32, 1.4_f32] {
            let cx = rect.center().x + dx;
            p.line_segment([pos2(cx - 2.0, cy - 3.2), pos2(cx + 1.2, cy)], st);
            p.line_segment([pos2(cx + 1.2, cy), pos2(cx - 2.0, cy + 3.2)], st);
        }
    }
    resp.on_hover_text(format!("Hiển thị thêm {hidden_count} công cụ bị ẩn"))
}

#[cfg(test)]
mod tests {
    use super::{compute_toolbar_budgets, split_toolbar_overflow};

    #[test]
    fn toolbar_overflow_budgets_and_splits() {
        // When everything fits, no toolbar overflows
        let b_fit = compute_toolbar_budgets(1600.0, &[760.0, 650.0]);
        assert_eq!(b_fit, vec![760.0, 650.0]);

        // When Row 0 has Standard (760) + Annotations (650) on a 1200px window,
        // Standard stays full and Annotations gets the remaining 440px (and overflows cleanly).
        let b_tight = compute_toolbar_budgets(1200.0, &[760.0, 650.0]);
        assert!((b_tight[0] - 760.0).abs() < 0.01);
        assert!((b_tight[1] - 440.0).abs() < 0.01);

        // When 3 toolbars share a narrow 1000px row, the 3rd toolbar still keeps a visible floor
        let b_three = compute_toolbar_budgets(1000.0, &[760.0, 650.0, 620.0]);
        assert!(b_three[2] >= 129.9);
        assert!((b_three.iter().sum::<f32>() - 1000.0).abs() < 0.1);

        // Overflow split drops dangling trailing separator right before `»`
        let widths = [30.0, 30.0, 10.0, 30.0, 30.0];
        let seps = [false, false, true, false, false];
        let (vis, has_ov) = split_toolbar_overflow(&widths, &seps, 100.0, 22.0);
        // avail = 78 -> fits 30 + 30 + 10 = 70, trailing sep stripped -> vis = 2, overflow = true
        assert_eq!(vis, 2);
        assert!(has_ov);

        // Full fit produces no overflow button
        let (vis_all, has_ov_all) = split_toolbar_overflow(&widths, &seps, 140.0, 22.0);
        assert_eq!(vis_all, 5);
        assert!(!has_ov_all);
    }

    #[test]
    fn linux_ime_bare_commit_inserts_vietnamese_at_nonzero_cursor() {
        use super::normalize_linux_ime_events;
        let ctx = egui::Context::default();
        let mut text = "Tr".to_owned();
        let mut preedit_active = false;
        let id = egui::Id::new("ime_test_edit");

        // Frame 1: focus the TextEdit and put cursor at end ("Tr|")
        let mut raw1 = egui::RawInput::default();
        raw1.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 200.0)));
        let _ = ctx.run(raw1, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let r = ui.add(egui::TextEdit::multiline(&mut text).id(id));
                r.request_focus();
            });
        });

        // Frame 2: simulate fcitx5-lotus direct XIM commit ("ần") with no prior Preedit
        let mut raw2 = egui::RawInput::default();
        raw2.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 200.0)));
        raw2.events.push(egui::Event::Ime(egui::ImeEvent::Commit("ần".to_owned())));
        normalize_linux_ime_events(&mut raw2.events, &mut preedit_active);
        let _ = ctx.run(raw2, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add(egui::TextEdit::multiline(&mut text).id(id));
            });
        });
        assert_eq!(text, "Trần");
        assert!(!preedit_active);

        // Frame 3: simulate Preedit -> Commit sequence (ibus/fcitx5 preedit mode)
        let mut raw3 = egui::RawInput::default();
        raw3.screen_rect = Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(400.0, 200.0)));
        raw3.events.push(egui::Event::Ime(egui::ImeEvent::Enabled));
        raw3.events.push(egui::Event::Ime(egui::ImeEvent::Preedit(" Hồng".to_owned())));
        raw3.events.push(egui::Event::Ime(egui::ImeEvent::Commit(" Hồng".to_owned())));
        normalize_linux_ime_events(&mut raw3.events, &mut preedit_active);
        let _ = ctx.run(raw3, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.add(egui::TextEdit::multiline(&mut text).id(id));
            });
        });
        assert_eq!(text, "Trần Hồng");
        assert!(!preedit_active);
    }

    #[test]
    fn escape_returns_tools_and_properties_dialogs_to_hand_tool() {
        use super::PdfViewerApp;
        use crate::canvas::ToolKind;
        use crate::dialogs::{ActiveDialog, AnnotPropertiesState, build_doc_properties_state};
        use crate::settings::AppSettings;
        use crate::single_instance::{SingleInstanceOutcome, acquire_or_forward_with_name};

        let pipe_name = format!(
            "TronPDFViewer_AppEscTest_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        );
        let guard = match acquire_or_forward_with_name(&pipe_name, &[]) {
            SingleInstanceOutcome::Primary(g) => g,
            SingleInstanceOutcome::ForwardedToExisting => panic!("expected primary"),
        };

        let mut app = PdfViewerApp::new(AppSettings::default(), Vec::new(), guard);
        let ctx = egui::Context::default();

        let make_esc_input = || {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 840.0),
            ));
            raw.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            raw
        };

        // 1. Every annotation / non-Hand tool returns to Hand tool on ESC
        for tk in [
            ToolKind::SelectText,
            ToolKind::Snapshot,
            ToolKind::StickyNote,
            ToolKind::Typewriter,
            ToolKind::TextBox,
            ToolKind::Highlight,
            ToolKind::Underline,
            ToolKind::Strikeout,
            ToolKind::Line,
            ToolKind::Arrow,
            ToolKind::Leader,
            ToolKind::Rect,
            ToolKind::Oval,
            ToolKind::Pencil,
            ToolKind::Eraser,
            ToolKind::Stamp,
            ToolKind::ImageSignature,
            ToolKind::UsbSignBox,
        ] {
            app.tool = tk;
            let _ = ctx.run(make_esc_input(), |ctx| {
                app.handle_shortcuts(ctx);
            });
            assert_eq!(
                app.tool,
                ToolKind::Hand,
                "ESC should switch {tk:?} back to HandTool"
            );
        }

        // 2. Document Properties open + non-Hand tool -> ESC closes dialog & switches to HandTool
        app.tool = ToolKind::Highlight;
        let pdf_bytes = app.tabs[0].pdf_bytes.clone();
        app.active_dialog = Some(ActiveDialog::DocProperties(build_doc_properties_state(
            None, &pdf_bytes,
        )));
        let _ = ctx.run(make_esc_input(), |ctx| {
            app.handle_shortcuts(ctx);
        });
        assert!(app.active_dialog.is_none(), "ESC should close DocProperties");
        assert_eq!(app.tool, ToolKind::Hand);

        // 3. Annotation / Tool Properties open + non-Hand tool -> ESC closes dialog & switches to HandTool
        app.tool = ToolKind::Rect;
        app.active_dialog = Some(ActiveDialog::AnnotProperties(AnnotPropertiesState {
            page_index: 0,
            annot_index: 0,
            subtype: "Square".to_owned(),
            is_leader: false,
            has_border: true,
            stroke_hex: "#D32F2F".to_owned(),
            fill_hex: "#FFFFFF".to_owned(),
            transparent_fill: true,
            line_width: 2.0,
            contents: "Ghi chú".to_owned(),
        }));
        let _ = ctx.run(make_esc_input(), |ctx| {
            app.handle_shortcuts(ctx);
        });
        assert!(
            app.active_dialog.is_none(),
            "ESC should close AnnotProperties"
        );
        assert_eq!(app.tool, ToolKind::Hand);

        // 4. Settings window_maximized persistence via serde_json
        let mut s = AppSettings::default();
        assert!(!s.window_maximized);
        assert!(s.warn_on_close_multiple_tabs);
        s.window_maximized = true;
        let json = serde_json::to_string(&s).unwrap();
        let loaded: AppSettings = serde_json::from_str(&json).unwrap();
        assert!(loaded.window_maximized);

        // 5. Creating a New Empty Document marks it unsaved & prompts before closing
        app.new_empty_document();
        assert_eq!(app.tabs.len(), 2);
        assert!(app.tabs[1].needs_save_prompt());
        app.request_close_tab(&ctx, 1);
        assert!(
            matches!(app.active_dialog, Some(ActiveDialog::ConfirmUnsavedClose { .. })),
            "closing a newly created unsaved tab must prompt to save"
        );
        // Choosing Cancel keeps the tab open
        app.active_dialog = None;
        app.process_dialog_actions(
            &ctx,
            vec![crate::dialogs::DialogAction::ConfirmUnsavedClose {
                tab_id: app.tabs[1].id,
                choice: crate::dialogs::UnsavedChoice::Cancel,
            }],
        );
        assert_eq!(app.tabs.len(), 2);

        // 6. Closing multiple tabs triggers warning first, and "Don't ask again" persists & chains into unsaved prompt
        app.request_close_all_tabs(&ctx, false);
        assert!(
            matches!(app.active_dialog, Some(ActiveDialog::ConfirmCloseMultipleTabs { count: 2, .. })),
            "closing multiple tabs must show confirmation dialog"
        );
        app.active_dialog = None;
        app.process_dialog_actions(
            &ctx,
            vec![crate::dialogs::DialogAction::ConfirmCloseMultipleTabs {
                confirmed: true,
                dont_ask_again: true,
                is_app_exit: false,
            }],
        );
        assert!(
            !app.settings.warn_on_close_multiple_tabs,
            "checking 'Không hỏi lại lần sau' must disable future multi-tab warnings"
        );
        assert!(
            matches!(app.active_dialog, Some(ActiveDialog::ConfirmUnsavedClose { .. })),
            "after confirming multi-tab close, unsaved tab must still ask to save"
        );
        // Choosing Discard finishes closing all tabs cleanly
        let unsaved_id = app.tabs[1].id;
        app.active_dialog = None;
        app.process_dialog_actions(
            &ctx,
            vec![crate::dialogs::DialogAction::ConfirmUnsavedClose {
                tab_id: unsaved_id,
                choice: crate::dialogs::UnsavedChoice::Discard,
            }],
        );
        assert_eq!(app.tabs.len(), 1);
        assert!(!app.tabs[0].needs_save_prompt());
    }
}
