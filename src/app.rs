//! Main GPUI shell for Tron PDF Viewer v1.6 — Zed GPUI + GPUI Component desktop UI.
//! Supports multi-tab PDF viewing, annotations & formatting, page operations,
//! native Windows printing, and PKCS#11 USB Token digital signing (single & batch).

use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    theme::{Theme, ThemeMode},
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::canvas::{
    CanvasAction, CanvasInteraction, DragState, ToolKind, ToolStyle, render_pdf_canvas,
};
use crate::dialog_views::default_signed_output_path;
use crate::dialogs::{
    ActiveDialog, InsertPosition, PageOpDialogState, PageOpKind, PrintDialogState,
    SignPlacementMode, TextAnnotDialogState, TextAnnotKind, UnsavedCloseState, UsbSignDialogState,
    build_doc_properties_summary,
};
use crate::digital_signing;
use crate::document_tab::{DocumentTab, Vec2f};
use crate::icons::IconName;
use crate::pdf_engine::{self, FreeTextSpec, MarkupKind, PdfRect, ShapeAnnotSpec, ShapeKind};
use crate::printing;
use crate::settings::{AppSettings, ViewMode};
use crate::single_instance::SingleInstanceGuard;
use crate::translations::{Language, set_current_lang, tr};
use crate::utils::parse_page_range;

pub const APP_NAME: &str = "Tron PDF Viewer";
pub const APP_VERSION: &str = "1.6";

actions!(
    pdf_viewer,
    [
        OpenFile,
        NewDocument,
        SaveFile,
        SaveFileAs,
        OpenPrintDialog,
        CopySelection,
        DismissModal,
        CloseTab,
        FocusSearch,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        UndoAction,
        RedoAction,
        PrevPage,
        NextPage,
        ToggleSidebar,
        ToggleTheme,
    ]
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarTab {
    Thumbnails,
    Signatures,
    Info,
}

const STAMP_PRESETS: &[&str] = &["APPROVED", "CONFIDENTIAL", "DRAFT", "ĐÃ KIỂM TRA"];
const COLOR_PRESETS: &[(&str, u32)] = &[
    ("#D32F2F", 0xd32f2f),
    ("#1565C0", 0x1565c0),
    ("#2E7D32", 0x2e7d32),
    ("#111111", 0x111111),
    ("#EF6C00", 0xef6c00),
    ("#FFFF00", 0xffff00),
];

pub struct PdfViewerApp {
    pub(crate) settings: AppSettings,
    pub(crate) tabs: Vec<DocumentTab>,
    pub(crate) active_tab_idx: usize,
    next_tab_id: u64,

    pub(crate) tool: ToolKind,
    pub(crate) tool_style: ToolStyle,
    pub(crate) interaction: CanvasInteraction,
    pub(crate) active_dialog: Option<ActiveDialog>,
    /// Stashed USB signing dialog while user draws signature rectangle on the PDF canvas.
    stashed_usb_sign: Option<UsbSignDialogState>,

    sidebar_visible: bool,
    sidebar_tab: SidebarTab,
    show_annot_bar: bool,
    is_dark: bool,

    search_input: Entity<InputState>,
    page_input: Entity<InputState>,
    synced_page_display: usize,

    canvas_scroll: ScrollHandle,
    thumb_scroll: ScrollHandle,
    focus_handle: FocusHandle,

    pub(crate) status_message: String,
    pub(crate) error_banner: Option<String>,
    pdfium_warning: Option<String>,
    ipc_guard: SingleInstanceGuard,
    _subscriptions: Vec<Subscription>,
}

impl PdfViewerApp {
    pub fn new(
        settings: AppSettings,
        initial_files: Vec<PathBuf>,
        ipc_guard: SingleInstanceGuard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        set_current_lang(settings.language);
        let pdfium_warning = pdf_engine::is_pdfium_available().err().map(|e| e.to_string());
        let focus_handle = cx.focus_handle();

        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("Tìm kiếm..."));
        let page_input = cx.new(|cx| InputState::new(window, cx).placeholder("1"));

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &search_input,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Change) {
                    let query = state.read(cx).value().to_string();
                    this.run_search(&query, matches!(event, InputEvent::PressEnter { .. }), cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &page_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let val = state.read(cx).value().to_string();
                    if let Ok(p) = val.trim().parse::<usize>()
                        && p >= 1
                    {
                        if let Some(tab) = this.active_tab_mut() {
                            let target = (p - 1).min(tab.page_count().saturating_sub(1));
                            tab.go_to_page(target);
                        }
                        this.sync_page_input(window, cx);
                        cx.notify();
                    }
                }
            },
        ));

        let is_dark = cx.theme().mode.is_dark();
        let tool_style = ToolStyle {
            font_family: settings.font_family.clone(),
            font_size: f32::from(settings.font_size).max(8.0),
            is_bold: settings.is_bold,
            is_italic: settings.is_italic,
            color_hex: settings.text_color.clone(),
            highlight_hex: settings.highlight_color.clone(),
            line_width: settings.line_width.max(1.0),
            stamp_label: if settings.stamp_name.is_empty() {
                "APPROVED".to_owned()
            } else {
                settings.stamp_name.clone()
            },
        };
        let show_annot_bar = settings.show_annotations_toolbar;

        let mut app = Self {
            settings,
            tabs: Vec::new(),
            active_tab_idx: 0,
            next_tab_id: 1,
            tool: ToolKind::Select,
            tool_style,
            interaction: CanvasInteraction::default(),
            active_dialog: None,
            stashed_usb_sign: None,
            sidebar_visible: true,
            sidebar_tab: SidebarTab::Thumbnails,
            show_annot_bar,
            is_dark,
            search_input,
            page_input,
            synced_page_display: 0,
            canvas_scroll: ScrollHandle::new(),
            thumb_scroll: ScrollHandle::new(),
            focus_handle,
            status_message: "Sẵn sàng (GPUI v1.6)".to_owned(),
            error_banner: None,
            pdfium_warning,
            ipc_guard,
            _subscriptions: subscriptions,
        };

        if initial_files.is_empty() {
            app.add_empty_tab(false);
        } else {
            for p in initial_files {
                app.open_path(p);
            }
            if app.tabs.is_empty() {
                app.add_empty_tab(false);
            }
        }

        app.sync_page_input(window, cx);
        app.update_window_title(window);
        app.ipc_guard.capture_main_window();

        // Poll SingleInstance IPC every 250ms so Explorer double-clicks open new tabs
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let keep_going = this
                    .update(cx, |app, cx| {
                        let mut changed = false;
                        while let Some(msg) = app.ipc_guard.try_recv() {
                            for file in msg.files {
                                app.open_path(file);
                                changed = true;
                            }
                            app.ipc_guard.bring_to_foreground();
                        }
                        if changed {
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        app
    }

    fn default_zoom(&self) -> f32 {
        let s = self.settings.preferred_zoom.trim().trim_end_matches('%');
        if let Ok(v) = s.parse::<f32>() {
            (v / 100.0).clamp(0.25, 4.0)
        } else {
            1.25
        }
    }

    pub(crate) fn active_tab(&self) -> Option<&DocumentTab> {
        self.tabs.get(self.active_tab_idx)
    }

    pub(crate) fn active_tab_mut(&mut self) -> Option<&mut DocumentTab> {
        self.tabs.get_mut(self.active_tab_idx)
    }

    fn add_empty_tab(&mut self, mark_unsaved: bool) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let mut tab = DocumentTab::new_empty(id, self.default_zoom(), self.settings.view_mode);
        tab.is_new_unsaved = mark_unsaved;
        self.tabs.push(tab);
        self.active_tab_idx = self.tabs.len() - 1;
        self.interaction.clear_selection();
    }

    fn open_path(&mut self, path: PathBuf) {
        if let Some(idx) = self
            .tabs
            .iter()
            .position(|t| t.file_path.as_ref() == Some(&path))
        {
            self.active_tab_idx = idx;
            self.status_message = format!("Đã chuyển tới: {}", path.display());
            return;
        }

        let id = self.next_tab_id;
        self.next_tab_id += 1;
        match DocumentTab::from_file(id, path.clone(), self.default_zoom(), self.settings.view_mode)
        {
            Ok(tab) => {
                if self.tabs.len() == 1
                    && self.tabs[0].file_path.is_none()
                    && !self.tabs[0].needs_save_prompt()
                {
                    self.tabs[0] = tab;
                    self.active_tab_idx = 0;
                } else {
                    self.tabs.push(tab);
                    self.active_tab_idx = self.tabs.len() - 1;
                }
                if let Some(parent) = path.parent() {
                    self.settings.last_dir = parent.to_string_lossy().into_owned();
                }
                self.settings.add_recent_file(&path.to_string_lossy());
                self.settings.save();
                self.interaction.clear_selection();
                self.error_banner = None;
                self.status_message = format!("Đã mở: {}", path.display());
            }
            Err(err) => {
                self.error_banner = Some(format!("Không thể mở PDF: {err}"));
            }
        }
    }

    fn open_file_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let last_dir = self.settings.last_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dlg = rfd::FileDialog::new().add_filter("PDF Documents", &["pdf"]);
                    if !last_dir.is_empty() {
                        dlg = dlg.set_directory(&last_dir);
                    }
                    dlg.pick_files()
                })
                .await;

            if let Some(paths) = picked {
                let _ = this.update_in(cx, |app, window, cx| {
                    for p in paths {
                        app.open_path(p);
                    }
                    app.sync_page_input(window, cx);
                    app.update_window_title(window);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn save_active_tab(
        &mut self,
        force_save_as: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target_path = if !force_save_as {
            self.active_tab().and_then(|t| t.file_path.clone())
        } else {
            None
        };

        if let Some(path) = target_path {
            self.save_active_tab_to_path(path, window, cx);
            return;
        }

        let default_name = self
            .active_tab()
            .map(|t| t.base_title())
            .unwrap_or_else(|| "Untitled.pdf".to_owned());
        let last_dir = self.settings.last_dir.clone();

        cx.spawn_in(window, async move |this, cx| {
            let chosen = cx
                .background_executor()
                .spawn(async move {
                    let mut dlg = rfd::FileDialog::new()
                        .add_filter("PDF Documents", &["pdf"])
                        .set_file_name(&default_name);
                    if !last_dir.is_empty() {
                        dlg = dlg.set_directory(&last_dir);
                    }
                    dlg.save_file()
                })
                .await;

            if let Some(path) = chosen {
                let _ = this.update_in(cx, |app, window, cx| {
                    app.save_active_tab_to_path(path, window, cx);
                });
            }
        })
        .detach();
    }

    fn save_active_tab_to_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab_mut() {
            match tab.save_to_path(&path) {
                Ok(()) => {
                    self.error_banner = None;
                    self.status_message = format!("Đã lưu: {}", path.display());
                    if let Some(parent) = path.parent() {
                        self.settings.last_dir = parent.to_string_lossy().into_owned();
                    }
                    self.settings.add_recent_file(&path.to_string_lossy());
                    self.settings.save();
                }
                Err(err) => {
                    self.error_banner = Some(format!("Lỗi lưu tệp: {err}"));
                }
            }
        }
        self.update_window_title(window);
        cx.notify();
    }

    fn request_close_tab(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get(idx)
            && tab.needs_save_prompt()
        {
            self.active_dialog = Some(ActiveDialog::UnsavedClose(UnsavedCloseState {
                tab_idx: idx,
                title: tab.base_title(),
            }));
            cx.notify();
            return;
        }
        self.force_close_tab(idx, window, cx);
    }

    pub(crate) fn force_close_tab(
        &mut self,
        idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if idx >= self.tabs.len() {
            return;
        }
        self.tabs.remove(idx);
        if self.tabs.is_empty() {
            self.add_empty_tab(false);
        } else if self.active_tab_idx >= self.tabs.len() {
            self.active_tab_idx = self.tabs.len() - 1;
        }
        self.interaction.clear_selection();
        self.sync_page_input(window, cx);
        self.update_window_title(window);
        cx.notify();
    }

    // =========================================================================
    // Canvas interaction handlers (Selection, Annotations, Stamp, Image, Eraser)
    // =========================================================================

    fn handle_canvas_drag_start(&mut self, page_index: usize, pt: (f32, f32), cx: &mut Context<Self>) {
        self.interaction.active_drag = Some(DragState {
            page_index,
            start_pt: pt,
            current_pt: pt,
        });
        cx.notify();
    }

    fn handle_canvas_drag_move(&mut self, page_index: usize, pt: (f32, f32), cx: &mut Context<Self>) {
        if let Some(ref mut drag) = self.interaction.active_drag
            && drag.page_index == page_index
        {
            drag.current_pt = pt;
            cx.notify();
        }
    }

    fn handle_canvas_action(
        &mut self,
        action: CanvasAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            CanvasAction::ZoomDelta(factor) => {
                if let Some(t) = self.active_tab_mut() {
                    t.zoom_by(factor);
                }
                cx.notify();
            }
            CanvasAction::PageClicked {
                tool,
                page_index,
                pt,
            } => {
                self.handle_page_click(tool, page_index, pt, window, cx);
            }
            CanvasAction::DragFinished {
                tool,
                page_index,
                end_pt,
                ..
            } => {
                let drag = self.interaction.active_drag.take();
                let start_pt = drag
                    .filter(|d| d.page_index == page_index)
                    .map(|d| d.start_pt)
                    .unwrap_or(end_pt);
                let rect = PdfRect::new(
                    start_pt.0.min(end_pt.0),
                    start_pt.1.min(end_pt.1),
                    start_pt.0.max(end_pt.0),
                    start_pt.1.max(end_pt.1),
                );
                self.handle_drag_commit(tool, page_index, start_pt, end_pt, rect, window, cx);
            }
        }
    }

    fn handle_page_click(
        &mut self,
        tool: ToolKind,
        page_index: usize,
        pt: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match tool {
            ToolKind::Typewriter => {
                self.active_dialog = Some(ActiveDialog::TextAnnot(TextAnnotDialogState::new(
                    TextAnnotKind::Typewriter,
                    page_index,
                    pt,
                    window,
                    cx,
                )));
                cx.notify();
            }
            ToolKind::TextBox => {
                self.active_dialog = Some(ActiveDialog::TextAnnot(TextAnnotDialogState::new(
                    TextAnnotKind::TextBox,
                    page_index,
                    pt,
                    window,
                    cx,
                )));
                cx.notify();
            }
            ToolKind::StickyNote => {
                self.active_dialog = Some(ActiveDialog::TextAnnot(TextAnnotDialogState::new(
                    TextAnnotKind::StickyNote,
                    page_index,
                    pt,
                    window,
                    cx,
                )));
                cx.notify();
            }
            ToolKind::Stamp => {
                let label = self.tool_style.stamp_label.clone();
                let color = self.tool_style.color_hex.clone();
                let rect = PdfRect::new(pt.0, pt.1, pt.0 + 150.0, pt.1 + 42.0);
                if let Some(tab) = self.active_tab_mut() {
                    match pdf_engine::add_stamp_annotation(
                        &tab.pdf_bytes,
                        page_index,
                        rect,
                        &label,
                        &color,
                    ) {
                        Ok(new_bytes) => {
                            if let Err(e) = tab.apply_edit(new_bytes) {
                                self.error_banner = Some(format!("Lỗi đóng dấu: {e}"));
                            } else {
                                self.status_message = format!("Đã đóng dấu \"{label}\"");
                            }
                        }
                        Err(e) => self.error_banner = Some(format!("Lỗi đóng dấu: {e}")),
                    }
                    self.update_window_title(window);
                    cx.notify();
                }
            }
            ToolKind::Eraser => {
                if let Some(tab) = self.active_tab_mut() {
                    match pdf_engine::erase_annotation_at(&tab.pdf_bytes, page_index, pt.0, pt.1) {
                        Ok(Some(new_bytes)) => {
                            if let Err(e) = tab.apply_edit(new_bytes) {
                                self.error_banner = Some(format!("Lỗi xóa chú thích: {e}"));
                            } else {
                                self.status_message = "Đã xóa chú thích".to_owned();
                            }
                        }
                        Ok(None) => {
                            self.status_message = "Không có chú thích tại vị trí click".to_owned();
                        }
                        Err(e) => self.error_banner = Some(format!("Lỗi tẩy chú thích: {e}")),
                    }
                    self.update_window_title(window);
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_drag_commit(
        &mut self,
        tool: ToolKind,
        page_index: usize,
        start_pt: (f32, f32),
        end_pt: (f32, f32),
        rect: PdfRect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let too_small = rect.width() < 4.0 && rect.height() < 4.0;

        match tool {
            ToolKind::Select => {
                if too_small {
                    self.interaction.clear_selection();
                    cx.notify();
                    return;
                }
                if let Some(tab) = self.active_tab_mut() {
                    let words = tab.ensure_words(page_index);
                    let mut picked_words = Vec::new();
                    let mut picked_rects = Vec::new();
                    for w in words {
                        let intersects = w.rect.x1 >= rect.x0
                            && w.rect.x0 <= rect.x1
                            && w.rect.y1 >= rect.y0
                            && w.rect.y0 <= rect.y1;
                        if intersects {
                            picked_words.push(w.text.as_str());
                            picked_rects.push(w.rect);
                        }
                    }
                    let joined = picked_words.join(" ");
                    let count = picked_rects.len();
                    self.interaction.selected_text = joined;
                    self.interaction.selected_page = if count > 0 { Some(page_index) } else { None };
                    self.interaction.selected_word_rects = picked_rects;
                    self.status_message = if count > 0 {
                        format!("Đã chọn {count} từ (Ctrl+C để sao chép)")
                    } else {
                        "Không có chữ trong vùng chọn".to_owned()
                    };
                }
                cx.notify();
            }
            ToolKind::Highlight | ToolKind::Underline | ToolKind::Strikeout => {
                if too_small {
                    return;
                }
                let (kind, color) = match tool {
                    ToolKind::Highlight => (MarkupKind::Highlight, self.tool_style.highlight_hex.clone()),
                    ToolKind::Underline => (MarkupKind::Underline, "#2E7D32".to_owned()),
                    ToolKind::Strikeout => (MarkupKind::Strikeout, "#D32F2F".to_owned()),
                    _ => unreachable!(),
                };
                let line_w = self.tool_style.line_width;
                if let Some(tab) = self.active_tab_mut() {
                    // Prefer word boxes intersecting drag rect; fallback to raw drag rect
                    let word_rects: Vec<PdfRect> = tab
                        .ensure_words(page_index)
                        .iter()
                        .filter(|w| {
                            w.rect.x1 >= rect.x0
                                && w.rect.x0 <= rect.x1
                                && w.rect.y1 >= rect.y0
                                && w.rect.y0 <= rect.y1
                        })
                        .map(|w| w.rect)
                        .collect();
                    let target_rects = if word_rects.is_empty() {
                        vec![rect]
                    } else {
                        word_rects
                    };
                    match pdf_engine::add_markup_annotation(
                        &tab.pdf_bytes,
                        page_index,
                        kind,
                        &target_rects,
                        &color,
                        line_w,
                    ) {
                        Ok(new_bytes) => {
                            if let Err(e) = tab.apply_edit(new_bytes) {
                                self.error_banner = Some(format!("Lỗi thêm đánh dấu: {e}"));
                            } else {
                                self.status_message = format!("Đã thêm {}", tool.label());
                            }
                        }
                        Err(e) => self.error_banner = Some(format!("Lỗi thêm đánh dấu: {e}")),
                    }
                    self.update_window_title(window);
                    cx.notify();
                }
            }
            ToolKind::Rectangle | ToolKind::Ellipse | ToolKind::Line | ToolKind::Arrow => {
                if too_small {
                    return;
                }
                let shape_kind = match tool {
                    ToolKind::Rectangle => ShapeKind::Rect { rect },
                    ToolKind::Ellipse => ShapeKind::Oval { rect },
                    ToolKind::Line => ShapeKind::Line {
                        start: start_pt,
                        end: end_pt,
                        arrow: false,
                    },
                    ToolKind::Arrow => ShapeKind::Line {
                        start: start_pt,
                        end: end_pt,
                        arrow: true,
                    },
                    _ => unreachable!(),
                };
                let spec = ShapeAnnotSpec {
                    kind: shape_kind,
                    stroke_color_hex: self.tool_style.color_hex.clone(),
                    fill_color_hex: None,
                    line_width: self.tool_style.line_width,
                };
                if let Some(tab) = self.active_tab_mut() {
                    match pdf_engine::add_shape_annotation(&tab.pdf_bytes, page_index, &spec) {
                        Ok(new_bytes) => {
                            if let Err(e) = tab.apply_edit(new_bytes) {
                                self.error_banner = Some(format!("Lỗi vẽ hình: {e}"));
                            } else {
                                self.status_message = format!("Đã vẽ {}", tool.label());
                            }
                        }
                        Err(e) => self.error_banner = Some(format!("Lỗi vẽ hình: {e}")),
                    }
                    self.update_window_title(window);
                    cx.notify();
                }
            }
            ToolKind::Image => {
                let target_rect = if too_small {
                    PdfRect::new(start_pt.0, start_pt.1, start_pt.0 + 180.0, start_pt.1 + 120.0)
                } else {
                    rect
                };
                if let Some(img_bytes) = self.interaction.pending_image_bytes.clone() {
                    if let Some(tab) = self.active_tab_mut() {
                        match pdf_engine::add_image_annotation(
                            &tab.pdf_bytes,
                            page_index,
                            target_rect,
                            &img_bytes,
                        ) {
                            Ok(new_bytes) => {
                                if let Err(e) = tab.apply_edit(new_bytes) {
                                    self.error_banner = Some(format!("Lỗi chèn ảnh: {e}"));
                                } else {
                                    self.status_message = "Đã chèn ảnh vào PDF".to_owned();
                                    self.tool = ToolKind::Select;
                                }
                            }
                            Err(e) => self.error_banner = Some(format!("Lỗi chèn ảnh: {e}")),
                        }
                        self.update_window_title(window);
                        cx.notify();
                    }
                } else {
                    self.pick_image_for_canvas(window, cx);
                }
            }
            ToolKind::PlaceSignature => {
                let sig_rect = if too_small {
                    PdfRect::new(start_pt.0, start_pt.1, start_pt.0 + 160.0, start_pt.1 + 65.0)
                } else {
                    rect
                };
                self.tool = ToolKind::Select;
                if let Some(mut usb_state) = self.stashed_usb_sign.take() {
                    usb_state.manual_location = Some((page_index, sig_rect));
                    usb_state.placement_mode = SignPlacementMode::ManualClick;
                    usb_state.status = format!(
                        "Đã chọn vùng ký tại trang {} ({:.0}×{:.0} pt).",
                        page_index + 1,
                        sig_rect.width(),
                        sig_rect.height()
                    );
                    self.active_dialog = Some(ActiveDialog::UsbSign(usb_state));
                }
                cx.notify();
            }
            _ => {}
        }
    }

    fn copy_selected_text(&mut self, cx: &mut Context<Self>) {
        if self.interaction.selected_text.is_empty() {
            return;
        }
        let text = self.interaction.selected_text.clone();
        if let Ok(mut cb) = arboard::Clipboard::new() {
            let _ = cb.set_text(text);
            self.status_message = "Đã sao chép văn bản vào Clipboard".to_owned();
            cx.notify();
        }
    }

    fn pick_image_for_canvas(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let last_dir = self.settings.last_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dlg =
                        rfd::FileDialog::new().add_filter("Images", &["png", "jpg", "jpeg", "bmp"]);
                    if !last_dir.is_empty() {
                        dlg = dlg.set_directory(&last_dir);
                    }
                    dlg.pick_file()
                })
                .await;

            if let Some(path) = picked
                && let Ok(bytes) = std::fs::read(&path)
            {
                let _ = this.update(cx, |app, cx| {
                    app.interaction.pending_image_bytes = Some(bytes);
                    app.tool = ToolKind::Image;
                    app.status_message = format!(
                        "Đã nạp ảnh {}. Kéo vẽ khung trên trang PDF để chèn.",
                        path.file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("image")
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn commit_text_annot_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ActiveDialog::TextAnnot(st)) = self.active_dialog.take() else {
            return;
        };
        let text = st.text_input.read(cx).value().to_string();
        if text.trim().is_empty() {
            cx.notify();
            return;
        }
        let page_index = st.page_index;
        let pt = st.pt;
        let style = self.tool_style.clone();

        if let Some(tab) = self.active_tab_mut() {
            let res = match st.kind {
                TextAnnotKind::StickyNote => pdf_engine::add_sticky_note(
                    &tab.pdf_bytes,
                    page_index,
                    pt,
                    &text,
                    "#FFE066",
                ),
                TextAnnotKind::Typewriter | TextAnnotKind::TextBox => {
                    let est_w =
                        (text.chars().count() as f32 * style.font_size * 0.62).clamp(120.0, 420.0);
                    let est_h = (style.font_size * 2.2).max(26.0);
                    let spec = FreeTextSpec {
                        rect: PdfRect::new(pt.0, pt.1, pt.0 + est_w, pt.1 + est_h),
                        text,
                        font_family: style.font_family.clone(),
                        font_size: style.font_size,
                        is_bold: style.is_bold,
                        is_italic: style.is_italic,
                        is_underline: false,
                        is_strikeout: false,
                        align: 0,
                        text_color_hex: style.color_hex.clone(),
                        border_color_hex: if st.kind == TextAnnotKind::TextBox {
                            Some(style.color_hex.clone())
                        } else {
                            None
                        },
                        fill_color_hex: if st.kind == TextAnnotKind::TextBox {
                            Some("#FFFFFF".to_owned())
                        } else {
                            None
                        },
                        border_width: if st.kind == TextAnnotKind::TextBox {
                            1.0
                        } else {
                            0.0
                        },
                        table: None,
                        leader: None,
                    };
                    pdf_engine::add_freetext_annotation(&tab.pdf_bytes, page_index, &spec)
                }
            };

            match res {
                Ok(new_bytes) => {
                    if let Err(e) = tab.apply_edit(new_bytes) {
                        self.error_banner = Some(format!("Lỗi chèn chú thích: {e}"));
                    } else {
                        self.status_message = "Đã chèn văn bản / ghi chú vào PDF".to_owned();
                    }
                }
                Err(e) => self.error_banner = Some(format!("Lỗi chèn chú thích: {e}")),
            }
            self.update_window_title(window);
        }
        cx.notify();
    }

    // =========================================================================
    // Page Operations Dialog actions
    // =========================================================================

    fn open_page_op_dialog(
        &mut self,
        kind: PageOpKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (cur, total) = self
            .active_tab()
            .map(|t| (t.current_page + 1, t.page_count()))
            .unwrap_or((1, 1));
        let st = PageOpDialogState::new(kind, cur, total, window, cx);
        self.active_dialog = Some(ActiveDialog::PageOp(st));
        cx.notify();
    }

    pub(crate) fn pick_insert_source_pdf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let last_dir = self.settings.last_dir.clone();
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let mut dlg = rfd::FileDialog::new().add_filter("PDF Documents", &["pdf"]);
                    if !last_dir.is_empty() {
                        dlg = dlg.set_directory(&last_dir);
                    }
                    dlg.pick_file()
                })
                .await;

            if let Some(path) = picked {
                let _ = this.update(cx, |app, cx| {
                    if let Some(ActiveDialog::PageOp(st)) = app.active_dialog.as_mut() {
                        st.source_pdf_path = Some(path);
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn execute_page_op_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ActiveDialog::PageOp(st)) = self.active_dialog.as_ref() else {
            return;
        };
        let kind = st.kind;
        let range_str = st.range_input.read(cx).value().to_string();
        let rotate_deg = st.rotate_deg;
        let insert_count = st.insert_count;
        let insert_pos = st.insert_pos;
        let paper_preset = st.paper_preset;
        let src_pdf_path = st.source_pdf_path.clone();
        let crop_mm = (
            st.crop_top_mm.read(cx).value().trim().parse::<f32>().unwrap_or(0.0),
            st.crop_bottom_mm.read(cx).value().trim().parse::<f32>().unwrap_or(0.0),
            st.crop_left_mm.read(cx).value().trim().parse::<f32>().unwrap_or(0.0),
            st.crop_right_mm.read(cx).value().trim().parse::<f32>().unwrap_or(0.0),
        );

        let Some(tab) = self.active_tab() else {
            return;
        };
        let total = tab.page_count();
        let cur_page = tab.current_page;

        let resolve_indices = |raw: &str, max_p: usize| -> Vec<usize> {
            if raw.trim().is_empty() {
                (0..max_p).collect()
            } else {
                parse_page_range(raw, max_p)
            }
        };

        let insert_at = match insert_pos {
            InsertPosition::BeforeCurrent => cur_page,
            InsertPosition::AfterCurrent => (cur_page + 1).min(total),
            InsertPosition::AtEnd => total,
        };

        if kind == PageOpKind::Extract {
            let indices = resolve_indices(&range_str, total);
            if indices.is_empty() {
                self.error_banner = Some("Phạm vi trang trích xuất không hợp lệ.".to_owned());
                cx.notify();
                return;
            }
            let pdf_bytes = tab.pdf_bytes.clone();
            let last_dir = self.settings.last_dir.clone();
            self.active_dialog = None;
            cx.spawn_in(window, async move |this, cx| {
                let save_path = cx
                    .background_executor()
                    .spawn(async move {
                        let mut dlg = rfd::FileDialog::new()
                            .add_filter("PDF Documents", &["pdf"])
                            .set_file_name("extracted.pdf");
                        if !last_dir.is_empty() {
                            dlg = dlg.set_directory(&last_dir);
                        }
                        dlg.save_file()
                    })
                    .await;
                if let Some(out_path) = save_path {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            let extracted = pdf_engine::extract_pages(&pdf_bytes, &indices)?;
                            std::fs::write(&out_path, extracted)?;
                            Ok::<PathBuf, anyhow::Error>(out_path)
                        })
                        .await;
                    let _ = this.update(cx, |app, cx| {
                        match result {
                            Ok(p) => {
                                app.status_message = format!("Đã trích xuất PDF: {}", p.display());
                                app.open_path(p);
                            }
                            Err(e) => app.error_banner = Some(format!("Lỗi trích xuất: {e}")),
                        }
                        cx.notify();
                    });
                }
            })
            .detach();
            cx.notify();
            return;
        }

        let edit_result = match kind {
            PageOpKind::Rotate => {
                let indices = resolve_indices(&range_str, total);
                pdf_engine::rotate_pages(&tab.pdf_bytes, &indices, rotate_deg)
            }
            PageOpKind::Delete => {
                let indices = resolve_indices(&range_str, total);
                if indices.len() >= total {
                    Err(anyhow::anyhow!("Không thể xóa toàn bộ các trang của tài liệu."))
                } else {
                    pdf_engine::delete_pages(&tab.pdf_bytes, &indices)
                }
            }
            PageOpKind::InsertEmpty => {
                let (w, h) = paper_preset.size_pt();
                pdf_engine::insert_empty_pages(&tab.pdf_bytes, w, h, insert_count, insert_at)
            }
            PageOpKind::InsertFromPdf => {
                if let Some(src_path) = src_pdf_path {
                    std::fs::read(&src_path)
                        .map_err(anyhow::Error::from)
                        .and_then(|src_bytes| {
                            let src_pages = pdf_engine::get_page_infos(&src_bytes)?;
                            let src_indices = resolve_indices(&range_str, src_pages.len());
                            pdf_engine::insert_pages_from_pdf(
                                &tab.pdf_bytes,
                                &src_bytes,
                                &src_indices,
                                insert_at,
                            )
                        })
                } else {
                    Err(anyhow::anyhow!("Vui lòng chọn tệp PDF nguồn."))
                }
            }
            PageOpKind::Crop => {
                let indices = resolve_indices(&range_str, total);
                let mm_to_pt = 72.0 / 25.4;
                pdf_engine::crop_pages(
                    &tab.pdf_bytes,
                    &indices,
                    crop_mm.0 * mm_to_pt,
                    crop_mm.1 * mm_to_pt,
                    crop_mm.2 * mm_to_pt,
                    crop_mm.3 * mm_to_pt,
                )
            }
            PageOpKind::Extract => unreachable!(),
        };

        self.active_dialog = None;
        match edit_result {
            Ok(new_bytes) => {
                if let Some(tab) = self.active_tab_mut() {
                    if let Err(e) = tab.apply_edit(new_bytes) {
                        self.error_banner = Some(format!("Lỗi cập nhật trang: {e}"));
                    } else {
                        self.error_banner = None;
                        self.status_message = "Đã thực hiện thao tác trang thành công".to_owned();
                    }
                }
                self.sync_page_input(window, cx);
                self.update_window_title(window);
            }
            Err(e) => {
                self.error_banner = Some(format!("Lỗi thao tác trang: {e}"));
            }
        }
        cx.notify();
    }

    // =========================================================================
    // Print Dialog actions (background GDI printing)
    // =========================================================================

    fn open_print_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.active_tab().map(|t| t.current_page + 1).unwrap_or(1);
        let st = PrintDialogState::new(cur, window, cx);
        self.active_dialog = Some(ActiveDialog::Print(st));
        cx.notify();
    }

    pub(crate) fn execute_print_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ActiveDialog::Print(st)) = self.active_dialog.as_mut() else {
            return;
        };
        st.sync_options(cx);
        let opts = st.opts.clone();
        st.is_printing = true;
        st.status = format!("Đang gửi lệnh in tới \"{}\"...", opts.printer_name);

        let Some(tab) = self.active_tab() else {
            return;
        };
        let pdf_bytes = tab.pdf_bytes.clone();
        let current_page = tab.current_page;
        let total_pages = tab.page_count();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { printing::print_pdf(&pdf_bytes, current_page, total_pages, &opts) })
                .await;

            let _ = this.update(cx, |app, cx| {
                match res {
                    Ok(printed) => {
                        app.active_dialog = None;
                        app.status_message = format!("Đã gửi in thành công {printed} trang.");
                    }
                    Err(e) => {
                        if let Some(ActiveDialog::Print(s)) = app.active_dialog.as_mut() {
                            s.is_printing = false;
                            s.status = format!("Lỗi in: {e}");
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // =========================================================================
    // USB Token PKCS#11 Digital Signing actions
    // =========================================================================

    fn open_usb_sign_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let st = UsbSignDialogState::new(
            &self.settings.last_pkcs11_lib,
            &self.settings.last_signature_image,
            window,
            cx,
        );
        self.active_dialog = Some(ActiveDialog::UsbSign(st));
        cx.notify();
    }

    pub(crate) fn pick_pkcs11_dll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .add_filter("PKCS#11 Library", &["dll", "so", "dylib"])
                        .pick_file()
                })
                .await;
            if let Some(path) = picked {
                let p_str = path.to_string_lossy().into_owned();
                let _ = this.update(cx, |app, cx| {
                    app.settings.last_pkcs11_lib = p_str.clone();
                    app.settings.save();
                    if let Some(ActiveDialog::UsbSign(s)) = app.active_dialog.as_mut() {
                        s.lib_path = p_str;
                        s.status = "Đã chọn thư viện PKCS#11.".to_owned();
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn pick_signature_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .add_filter("Signature Image", &["png", "jpg", "jpeg"])
                        .pick_file()
                })
                .await;
            if let Some(path) = picked {
                let p_str = path.to_string_lossy().into_owned();
                let _ = this.update(cx, |app, cx| {
                    app.settings.last_signature_image = p_str.clone();
                    app.settings.save();
                    if let Some(ActiveDialog::UsbSign(s)) = app.active_dialog.as_mut() {
                        s.sig_image_path = p_str;
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn scan_usb_tokens(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ActiveDialog::UsbSign(st)) = self.active_dialog.as_mut() else {
            return;
        };
        if st.lib_path.trim().is_empty() {
            st.status = "Vui lòng chọn file DLL PKCS#11 trước.".to_owned();
            cx.notify();
            return;
        }
        let lib = st.lib_path.clone();
        st.is_busy = true;
        st.status = "Đang quét USB Token...".to_owned();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { digital_signing::list_token_devices(&lib) })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(ActiveDialog::UsbSign(s)) = app.active_dialog.as_mut() {
                    s.is_busy = false;
                    match res {
                        Ok(tokens) => {
                            s.status = format!("Tìm thấy {} USB Token.", tokens.len());
                            s.tokens = tokens;
                            s.selected_token_idx = 0;
                        }
                        Err(e) => s.status = format!("Lỗi quét Token: {e}"),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn load_usb_certificates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ActiveDialog::UsbSign(st)) = self.active_dialog.as_mut() else {
            return;
        };
        let lib = st.lib_path.clone();
        let pin = st.pin_input.read(cx).value().to_string();
        let token_info = st.tokens.get(st.selected_token_idx).cloned();
        if lib.trim().is_empty() || pin.is_empty() {
            st.status = "Vui lòng chọn PKCS#11 DLL và nhập mã PIN.".to_owned();
            cx.notify();
            return;
        }
        st.is_busy = true;
        st.status = "Đang đăng nhập USB Token & nạp chứng thư số...".to_owned();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    digital_signing::list_token_certificates(&lib, &pin, token_info.as_ref())
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(ActiveDialog::UsbSign(s)) = app.active_dialog.as_mut() {
                    s.is_busy = false;
                    match res {
                        Ok(certs) => {
                            s.status = format!("Đã nạp {} chứng thư số sẵn sàng ký.", certs.len());
                            s.certs = certs;
                            s.selected_cert_idx = 0;
                        }
                        Err(e) => s.status = format!("Lỗi nạp chứng thư: {e}"),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn begin_place_signature_on_canvas(&mut self, cx: &mut Context<Self>) {
        if let Some(ActiveDialog::UsbSign(st)) = self.active_dialog.take() {
            self.stashed_usb_sign = Some(st);
            self.tool = ToolKind::PlaceSignature;
            self.status_message =
                "Kéo vẽ khung chữ ký trực tiếp trên trang PDF...".to_owned();
            cx.notify();
        }
    }

    pub(crate) fn execute_single_usb_sign(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab() else {
            return;
        };
        let pdf_bytes = tab.pdf_bytes.clone();
        let last_page_idx = tab.page_count().saturating_sub(1);
        let last_page_size = tab
            .pages
            .get(last_page_idx)
            .map(|p| (p.width_pt, p.height_pt))
            .unwrap_or((595.28, 841.89));
        let default_out = default_signed_output_path(tab.file_path.as_ref());

        let Some(ActiveDialog::UsbSign(st)) = self.active_dialog.as_mut() else {
            return;
        };
        let Some(cert) = st.certs.get(st.selected_cert_idx).cloned() else {
            st.status = "Chưa có chứng thư số.".to_owned();
            cx.notify();
            return;
        };
        let lib = st.lib_path.clone();
        let pin = st.pin_input.read(cx).value().to_string();
        let token_info = st.tokens.get(st.selected_token_idx).cloned();
        let sig_img = PathBuf::from(&st.sig_image_path);
        let placement_mode = st.placement_mode;
        let manual_loc = st.manual_location;
        let keyword = st.keyword_input.read(cx).value().to_string();
        let match_mode = st.match_mode;
        let reason = st.reason_input.read(cx).value().to_string();
        let location_text = st.location_input.read(cx).value().to_string();

        st.is_busy = true;
        st.status = "Đang thực hiện ký số PKCS#11...".to_owned();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let out_path = cx
                .background_executor()
                .spawn(async move {
                    let fname = default_out
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("signed.pdf");
                    let mut dlg = rfd::FileDialog::new()
                        .add_filter("PDF Documents", &["pdf"])
                        .set_file_name(fname);
                    if let Some(parent) = default_out.parent() {
                        dlg = dlg.set_directory(parent);
                    }
                    dlg.save_file()
                })
                .await;

            let Some(out_path) = out_path else {
                let _ = this.update(cx, |app, cx| {
                    if let Some(ActiveDialog::UsbSign(s)) = app.active_dialog.as_mut() {
                        s.is_busy = false;
                        s.status = "Đã hủy chọn tệp lưu.".to_owned();
                    }
                    cx.notify();
                });
                return;
            };

            let sign_res = cx
                .background_executor()
                .spawn(async move {
                    let img_sz = digital_signing::natural_signature_size_pt(&sig_img)
                        .unwrap_or((150.0, 60.0));
                    let locations: Vec<(usize, PdfRect)> = match placement_mode {
                        SignPlacementMode::ManualClick => {
                            if let Some(loc) = manual_loc {
                                vec![loc]
                            } else {
                                anyhow::bail!(
                                    "Chưa chọn vị trí chữ ký trên PDF. Bấm 'Chọn vị trí trên PDF'."
                                );
                            }
                        }
                        SignPlacementMode::Keyword => {
                            if keyword.trim().is_empty() {
                                anyhow::bail!("Vui lòng nhập từ khóa định vị chữ ký.");
                            }
                            digital_signing::find_text_signature_locations(
                                &pdf_bytes, &keyword, match_mode, img_sz,
                            )?
                        }
                        SignPlacementMode::BottomRightLastPage => {
                            let w = img_sz.0.min(180.0);
                            let h = img_sz.1.min(80.0);
                            let x1 = (last_page_size.0 - 36.0).max(w + 20.0);
                            let y1 = (last_page_size.1 - 36.0).max(h + 20.0);
                            vec![(last_page_idx, PdfRect::new(x1 - w, y1 - h, x1, y1))]
                        }
                    };

                    let signed = digital_signing::sign_pdf_bytes(
                        &pdf_bytes,
                        &sig_img,
                        &locations,
                        &lib,
                        &pin,
                        &cert.cert_id,
                        token_info.as_ref(),
                        &reason,
                        &location_text,
                    )?;
                    std::fs::write(&out_path, &signed)?;
                    Ok::<(Vec<u8>, PathBuf), anyhow::Error>((signed, out_path))
                })
                .await;

            let _ = this.update_in(cx, |app, window, cx| {
                match sign_res {
                    Ok((signed_bytes, saved_path)) => {
                        app.active_dialog = None;
                        if let Some(tab) = app.active_tab_mut() {
                            let _ = tab.reload_bytes(signed_bytes, Some(saved_path.clone()));
                            tab.refresh_signatures();
                        }
                        app.sidebar_tab = SidebarTab::Signatures;
                        app.sidebar_visible = true;
                        app.status_message =
                            format!("Ký số thành công: {}", saved_path.display());
                        app.update_window_title(window);
                    }
                    Err(e) => {
                        if let Some(ActiveDialog::UsbSign(s)) = app.active_dialog.as_mut() {
                            s.is_busy = false;
                            s.status = format!("Lỗi ký số: {e}");
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn execute_batch_usb_sign(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ActiveDialog::UsbSign(st)) = self.active_dialog.as_mut() else {
            return;
        };
        let Some(cert) = st.certs.get(st.selected_cert_idx).cloned() else {
            return;
        };
        let lib = st.lib_path.clone();
        let pin = st.pin_input.read(cx).value().to_string();
        let token_info = st.tokens.get(st.selected_token_idx).cloned();
        let sig_img = PathBuf::from(&st.sig_image_path);
        let keyword = st.keyword_input.read(cx).value().to_string();
        let match_mode = st.match_mode;
        let reason = st.reason_input.read(cx).value().to_string();
        let location_text = st.location_input.read(cx).value().to_string();

        st.is_busy = true;
        st.status = "Chọn danh sách tệp PDF và thư mục lưu kết quả ký hàng loạt...".to_owned();
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let picked = cx
                .background_executor()
                .spawn(async move {
                    let files = rfd::FileDialog::new()
                        .add_filter("PDF Documents", &["pdf"])
                        .pick_files()?;
                    if files.is_empty() {
                        return None;
                    }
                    let out_dir = rfd::FileDialog::new().pick_folder()?;
                    Some((files, out_dir))
                })
                .await;

            let Some((files, out_dir)) = picked else {
                let _ = this.update(cx, |app, cx| {
                    if let Some(ActiveDialog::UsbSign(s)) = app.active_dialog.as_mut() {
                        s.is_busy = false;
                        s.status = "Đã hủy ký hàng loạt.".to_owned();
                    }
                    cx.notify();
                });
                return;
            };

            let summary = cx
                .background_executor()
                .spawn(async move {
                    let img_sz = digital_signing::natural_signature_size_pt(&sig_img)
                        .unwrap_or((150.0, 60.0));
                    let mut ok_count = 0usize;
                    let mut fail_count = 0usize;

                    for fpath in files {
                        let res = (|| -> anyhow::Result<()> {
                            let bytes = std::fs::read(&fpath)?;
                            let pages = pdf_engine::get_page_infos(&bytes)?;
                            let last_idx = pages.len().saturating_sub(1);
                            let last_sz = pages
                                .get(last_idx)
                                .map(|p| (p.width_pt, p.height_pt))
                                .unwrap_or((595.28, 841.89));

                            let locations = if !keyword.trim().is_empty() {
                                digital_signing::find_text_signature_locations(
                                    &bytes, &keyword, match_mode, img_sz,
                                )?
                            } else {
                                let w = img_sz.0.min(180.0);
                                let h = img_sz.1.min(80.0);
                                let x1 = (last_sz.0 - 36.0).max(w + 20.0);
                                let y1 = (last_sz.1 - 36.0).max(h + 20.0);
                                vec![(last_idx, PdfRect::new(x1 - w, y1 - h, x1, y1))]
                            };

                            let signed = digital_signing::sign_pdf_bytes(
                                &bytes,
                                &sig_img,
                                &locations,
                                &lib,
                                &pin,
                                &cert.cert_id,
                                token_info.as_ref(),
                                &reason,
                                &location_text,
                            )?;
                            let stem = fpath
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or("doc");
                            let target = out_dir.join(format!("{stem}_signed.pdf"));
                            std::fs::write(target, signed)?;
                            Ok(())
                        })();
                        if res.is_ok() {
                            ok_count += 1;
                        } else {
                            fail_count += 1;
                        }
                    }
                    (ok_count, fail_count, out_dir)
                })
                .await;

            let _ = this.update(cx, |app, cx| {
                let (ok_c, fail_c, dir) = summary;
                if let Some(ActiveDialog::UsbSign(s)) = app.active_dialog.as_mut() {
                    s.is_busy = false;
                    s.status = format!(
                        "Ký hàng loạt xong: {ok_c} thành công, {fail_c} lỗi (Lưu tại {}).",
                        dir.display()
                    );
                }
                app.status_message = format!("Ký hàng loạt: {ok_c} thành công, {fail_c} lỗi.");
                cx.notify();
            });
        })
        .detach();
    }

    // =========================================================================
    // Helpers
    // =========================================================================

    fn run_search(&mut self, query: &str, advance_if_same: bool, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut() {
            if advance_if_same && !query.trim().is_empty() && tab.search_query == query.trim() {
                tab.next_search_match();
            } else {
                let count = tab.run_search(query);
                self.status_message = if query.trim().is_empty() {
                    "Đã xóa tìm kiếm".to_owned()
                } else if count == 0 {
                    format!("Không tìm thấy \"{query}\"")
                } else {
                    format!("Tìm thấy {count} kết quả cho \"{query}\"")
                };
            }
            cx.notify();
        }
    }

    fn sync_page_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.active_tab().map(|t| t.current_page + 1).unwrap_or(1);
        if cur != self.synced_page_display {
            self.synced_page_display = cur;
            self.page_input.update(cx, |state, cx| {
                state.set_value(cur.to_string(), window, cx);
            });
        }
    }

    fn update_window_title(&self, window: &mut Window) {
        let title = if let Some(tab) = self.active_tab() {
            format!("{} — {APP_NAME} v{APP_VERSION}", tab.title())
        } else {
            format!("{APP_NAME} v{APP_VERSION}")
        };
        window.set_window_title(&title);
    }

    fn toggle_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_dark = !self.is_dark;
        let mode = if self.is_dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        };
        Theme::change(mode, Some(window), cx);
        cx.notify();
    }

    fn toggle_language(&mut self, cx: &mut Context<Self>) {
        self.settings.language = match self.settings.language {
            Language::Vi => Language::En,
            Language::En => Language::Vi,
        };
        set_current_lang(self.settings.language);
        self.settings.save();
        cx.notify();
    }

    // =========================================================================
    // UI rendering: Tab bar, Primary Toolbar, Annotations Toolbar, Sidebar, Status
    // =========================================================================

    fn render_tab_bar(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let bg = theme.title_bar;
        let border = theme.border;
        let active_bg = theme.background;
        let active_fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let accent = theme.primary;

        let active_idx = self.active_tab_idx;
        let tab_items: Vec<AnyElement> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(idx, tab)| {
                let is_active = idx == active_idx;
                let title = tab.title();

                div()
                    .id(("doc-tab", tab.id))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(10.0))
                    .h(px(30.0))
                    .max_w(px(220.0))
                    .rounded_t(px(6.0))
                    .cursor_pointer()
                    .bg(if is_active { active_bg } else { bg })
                    .border_t_2()
                    .border_color(if is_active { accent } else { transparent_black() })
                    .text_xs()
                    .text_color(if is_active { active_fg } else { muted_fg })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.active_tab_idx = idx;
                        this.synced_page_display = 0;
                        this.interaction.clear_selection();
                        this.sync_page_input(window, cx);
                        this.update_window_title(window);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(title),
                    )
                    .child(
                        Button::new(("close-tab", idx))
                            .icon(IconName::X)
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.request_close_tab(idx, window, cx);
                            })),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .w_full()
            .h(px(34.0))
            .px(px(8.0))
            .pt(px(4.0))
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .flex()
            .items_center()
            .gap(px(4.0))
            .children(tab_items)
            .child(
                Button::new("new-tab-btn")
                    .icon(IconName::Plus)
                    .tooltip("Mở tệp PDF mới (Ctrl+O)")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_file_dialog(window, cx);
                    })),
            )
    }

    fn render_toolbar(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let bg = theme.background;
        let border = theme.border;
        let muted = theme.muted_foreground;

        let (page_count, zoom_pct, can_undo, can_redo, view_mode, search_status) =
            if let Some(tab) = self.active_tab() {
                let s_stat = if tab.search_matches.is_empty() {
                    String::new()
                } else {
                    format!(
                        "{}/{}",
                        tab.current_match_index.map(|i| i + 1).unwrap_or(0),
                        tab.search_matches.len()
                    )
                };
                (
                    tab.page_count(),
                    (tab.zoom * 100.0).round() as u32,
                    tab.can_undo(),
                    tab.can_redo(),
                    tab.view_mode,
                    s_stat,
                )
            } else {
                (0, 100, false, false, ViewMode::Continuous, String::new())
            };

        let sep = || div().w(px(1.0)).h(px(18.0)).mx(px(3.0)).bg(border);
        let lang_label = match self.settings.language {
            Language::Vi => "VI",
            Language::En => "EN",
        };

        div()
            .w_full()
            .h(px(40.0))
            .px(px(8.0))
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(
                Button::new("btn-sidebar")
                    .icon(IconName::PanelLeft)
                    .tooltip("Ẩn/Hiện thanh bên (Ctrl+B)")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_visible = !this.sidebar_visible;
                        cx.notify();
                    })),
            )
            .child(sep())
            // File & Print & Sign
            .child(
                Button::new("btn-open")
                    .icon(IconName::FolderOpen)
                    .tooltip(tr("Open"))
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_file_dialog(window, cx);
                    })),
            )
            .child(
                Button::new("btn-new")
                    .icon(IconName::FilePlus)
                    .tooltip(tr("New Document"))
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.add_empty_tab(true);
                        this.sync_page_input(window, cx);
                        this.update_window_title(window);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("btn-save")
                    .icon(IconName::Save)
                    .tooltip(tr("Save"))
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.save_active_tab(false, window, cx);
                    })),
            )
            .child(
                Button::new("btn-print")
                    .icon(IconName::Printer)
                    .tooltip("In tài liệu (Ctrl+P)")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_print_dialog(window, cx);
                    })),
            )
            .child(
                Button::new("btn-usb-sign")
                    .icon(IconName::ShieldCheck)
                    .label("Ký số")
                    .tooltip("Ký số USB Token (PKCS#11)")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_usb_sign_dialog(window, cx);
                    })),
            )
            .child(sep())
            // Undo / Redo
            .child(
                Button::new("btn-undo")
                    .icon(IconName::Undo2)
                    .tooltip(tr("Undo"))
                    .ghost()
                    .small()
                    .disabled(!can_undo)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.undo();
                        }
                        this.update_window_title(window);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("btn-redo")
                    .icon(IconName::Redo2)
                    .tooltip(tr("Redo"))
                    .ghost()
                    .small()
                    .disabled(!can_redo)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.redo();
                        }
                        this.update_window_title(window);
                        cx.notify();
                    })),
            )
            .child(sep())
            // Page nav
            .child(
                Button::new("btn-prev-page")
                    .icon(IconName::ChevronLeft)
                    .tooltip("Trang trước")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.go_to_page(tab.current_page.saturating_sub(1));
                        }
                        this.sync_page_input(window, cx);
                        cx.notify();
                    })),
            )
            .child(div().w(px(46.0)).child(Input::new(&self.page_input).xsmall()))
            .child(
                div()
                    .px(px(3.0))
                    .text_xs()
                    .text_color(muted)
                    .child(format!("/ {page_count}")),
            )
            .child(
                Button::new("btn-next-page")
                    .icon(IconName::ChevronRight)
                    .tooltip("Trang sau")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.go_to_page(tab.current_page + 1);
                        }
                        this.sync_page_input(window, cx);
                        cx.notify();
                    })),
            )
            .child(sep())
            // Zoom
            .child(
                Button::new("btn-zoom-out")
                    .icon(IconName::ZoomOut)
                    .tooltip("Thu nhỏ (Ctrl+-)")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.zoom_by(1.0 / 1.15);
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("btn-zoom-pct")
                    .label(format!("{zoom_pct}%"))
                    .tooltip("Đặt lại 100% (Ctrl+0)")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.set_zoom(1.0);
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("btn-zoom-in")
                    .icon(IconName::ZoomIn)
                    .tooltip("Phóng to (Ctrl+=)")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.zoom_by(1.15);
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("btn-fit-width")
                    .label("Fit W")
                    .tooltip("Vừa chiều rộng")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let vw = f32::from(this.canvas_scroll.bounds().size.width).max(600.0);
                        if let Some(tab) = this.active_tab_mut() {
                            tab.fit_width(vw);
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("btn-fit-page")
                    .label("Fit P")
                    .tooltip("Vừa toàn trang")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let b = this.canvas_scroll.bounds();
                        let vw = f32::from(b.size.width).max(600.0);
                        let vh = f32::from(b.size.height).max(400.0);
                        if let Some(tab) = this.active_tab_mut() {
                            tab.fit_page(Vec2f::new(vw, vh));
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new("btn-view-mode")
                    .label(match view_mode {
                        ViewMode::Continuous => "Liên tục",
                        ViewMode::Single => "1 trang",
                    })
                    .tooltip("Chuyển chế độ cuộn liên tục / từng trang")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let next = match this.settings.view_mode {
                            ViewMode::Continuous => ViewMode::Single,
                            ViewMode::Single => ViewMode::Continuous,
                        };
                        this.settings.view_mode = next;
                        if let Some(tab) = this.active_tab_mut() {
                            tab.view_mode = next;
                        }
                        this.settings.save();
                        cx.notify();
                    })),
            )
            .child(sep())
            // Page Operations
            .child(
                Button::new("btn-pg-rotate")
                    .icon(IconName::RotateCw)
                    .tooltip("Xoay trang...")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_page_op_dialog(PageOpKind::Rotate, window, cx);
                    })),
            )
            .child(
                Button::new("btn-pg-insert")
                    .icon(IconName::FilePlus)
                    .tooltip("Chèn trang trắng...")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_page_op_dialog(PageOpKind::InsertEmpty, window, cx);
                    })),
            )
            .child(
                Button::new("btn-pg-merge")
                    .icon(IconName::Files)
                    .tooltip("Chèn trang từ PDF khác...")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_page_op_dialog(PageOpKind::InsertFromPdf, window, cx);
                    })),
            )
            .child(
                Button::new("btn-pg-extract")
                    .icon(IconName::FileOutput)
                    .tooltip("Trích xuất trang...")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_page_op_dialog(PageOpKind::Extract, window, cx);
                    })),
            )
            .child(
                Button::new("btn-pg-crop")
                    .icon(IconName::Crop)
                    .tooltip("Cắt lề trang (Crop)...")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_page_op_dialog(PageOpKind::Crop, window, cx);
                    })),
            )
            .child(
                Button::new("btn-pg-delete")
                    .icon(IconName::Trash)
                    .tooltip("Xóa trang...")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_page_op_dialog(PageOpKind::Delete, window, cx);
                    })),
            )
            .child(sep())
            // Toggle annotations toolbar
            .child(
                Button::new("btn-toggle-annot")
                    .icon(IconName::PenTool)
                    .tooltip("Ẩn/Hiện thanh công cụ Chú thích")
                    .ghost()
                    .small()
                    .when(self.show_annot_bar, |b| b.primary())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_annot_bar = !this.show_annot_bar;
                        this.settings.show_annotations_toolbar = this.show_annot_bar;
                        this.settings.save();
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            // Search
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(
                        div()
                            .w(px(160.0))
                            .child(Input::new(&self.search_input).cleanable(true).xsmall()),
                    )
                    .when(!search_status.is_empty(), |el| {
                        el.child(div().text_xs().text_color(muted).child(search_status))
                    })
                    .child(
                        Button::new("btn-search-prev")
                            .icon(IconName::ArrowUp)
                            .tooltip("Kết quả trước")
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(tab) = this.active_tab_mut() {
                                    tab.prev_search_match();
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("btn-search-next")
                            .icon(IconName::ArrowDown)
                            .tooltip("Kết quả tiếp")
                            .ghost()
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(tab) = this.active_tab_mut() {
                                    tab.next_search_match();
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(sep())
            .child(
                Button::new("btn-lang")
                    .label(lang_label)
                    .tooltip("Đổi ngôn ngữ (VI / EN)")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_language(cx);
                    })),
            )
            .child(
                Button::new("btn-theme")
                    .icon(if self.is_dark {
                        IconName::Sun
                    } else {
                        IconName::Moon
                    })
                    .tooltip("Đổi giao diện Sáng / Tối")
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_theme(window, cx);
                    })),
            )
    }

    fn render_annotations_toolbar(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let bg = theme.title_bar;
        let border = theme.border;
        let active_tool = self.tool;
        let active_color = self.tool_style.color_hex.clone();
        let font_size = self.tool_style.font_size as u32;
        let is_bold = self.tool_style.is_bold;
        let is_italic = self.tool_style.is_italic;
        let stamp_label = self.tool_style.stamp_label.clone();
        let has_sel_text = !self.interaction.selected_text.is_empty();

        let sep = || div().w(px(1.0)).h(px(16.0)).mx(px(4.0)).bg(border);

        let tool_btn = |id: &'static str, kind: ToolKind, icon: IconName, cx: &mut Context<Self>| {
            Button::new(id)
                .icon(icon)
                .tooltip(kind.label())
                .xsmall()
                .ghost()
                .when(active_tool == kind, |b| b.primary())
                .on_click(cx.listener(move |this, _, window, cx| {
                    if kind == ToolKind::Image && this.interaction.pending_image_bytes.is_none() {
                        this.pick_image_for_canvas(window, cx);
                    } else {
                        this.tool = kind;
                        this.status_message = format!("Công cụ: {}", kind.label());
                        cx.notify();
                    }
                }))
        };

        div()
            .w_full()
            .h(px(34.0))
            .px(px(8.0))
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(tool_btn("t-select", ToolKind::Select, IconName::MousePointer2, cx))
            .child(sep())
            .child(tool_btn("t-hl", ToolKind::Highlight, IconName::Highlighter, cx))
            .child(tool_btn("t-ul", ToolKind::Underline, IconName::Underline, cx))
            .child(tool_btn("t-st", ToolKind::Strikeout, IconName::Strikethrough, cx))
            .child(sep())
            .child(tool_btn("t-tw", ToolKind::Typewriter, IconName::Type, cx))
            .child(tool_btn("t-tb", ToolKind::TextBox, IconName::SquarePen, cx))
            .child(tool_btn("t-note", ToolKind::StickyNote, IconName::StickyNote, cx))
            .child(sep())
            .child(tool_btn("t-rect", ToolKind::Rectangle, IconName::Square, cx))
            .child(tool_btn("t-oval", ToolKind::Ellipse, IconName::Circle, cx))
            .child(tool_btn("t-line", ToolKind::Line, IconName::Minus, cx))
            .child(tool_btn("t-arrow", ToolKind::Arrow, IconName::ArrowUpRight, cx))
            .child(sep())
            .child(tool_btn("t-stamp", ToolKind::Stamp, IconName::Stamp, cx))
            .child(tool_btn("t-img", ToolKind::Image, IconName::ImagePlus, cx))
            .child(tool_btn("t-eraser", ToolKind::Eraser, IconName::Eraser, cx))
            .child(sep())
            // Quick color swatches
            .children(COLOR_PRESETS.iter().enumerate().map(|(i, &(hex, u32_c))| {
                let is_sel = active_color.eq_ignore_ascii_case(hex);
                div()
                    .id(("color-swatch", i))
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded(px(4.0))
                    .bg(rgb(u32_c))
                    .border_2()
                    .border_color(if is_sel {
                        cx.theme().primary
                    } else {
                        border
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tool_style.color_hex = hex.to_owned();
                        if hex.eq_ignore_ascii_case("#FFFF00") {
                            this.tool_style.highlight_hex = hex.to_owned();
                        }
                        cx.notify();
                    }))
            }))
            .child(sep())
            // Font size + Bold/Italic
            .child(
                Button::new("fs-dec")
                    .label("A-")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tool_style.font_size = (this.tool_style.font_size - 1.0).max(8.0);
                        cx.notify();
                    })),
            )
            .child(div().text_xs().px(px(2.0)).child(format!("{font_size}pt")))
            .child(
                Button::new("fs-inc")
                    .label("A+")
                    .ghost()
                    .xsmall()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tool_style.font_size = (this.tool_style.font_size + 1.0).min(48.0);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("fmt-bold")
                    .label("B")
                    .ghost()
                    .xsmall()
                    .when(is_bold, |b| b.primary())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tool_style.is_bold = !this.tool_style.is_bold;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("fmt-italic")
                    .label("I")
                    .ghost()
                    .xsmall()
                    .when(is_italic, |b| b.primary())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.tool_style.is_italic = !this.tool_style.is_italic;
                        cx.notify();
                    })),
            )
            .when(active_tool == ToolKind::Stamp, |el| {
                el.child(sep()).child(
                    Button::new("stamp-cycle")
                        .label(format!("Dấu: {stamp_label}"))
                        .ghost()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let idx = STAMP_PRESETS
                                .iter()
                                .position(|&s| s == this.tool_style.stamp_label)
                                .unwrap_or(0);
                            this.tool_style.stamp_label =
                                STAMP_PRESETS[(idx + 1) % STAMP_PRESETS.len()].to_owned();
                            cx.notify();
                        })),
                )
            })
            .when(has_sel_text, |el| {
                el.child(div().flex_1()).child(
                    Button::new("btn-copy-sel")
                        .icon(IconName::Copy)
                        .label("Sao chép chữ")
                        .primary()
                        .xsmall()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.copy_selected_text(cx);
                        })),
                )
            })
    }

    fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let bg = theme.sidebar;
        let border = theme.border;
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let accent = theme.primary;
        let scale_factor = window.scale_factor();

        let header = div()
            .w_full()
            .h(px(34.0))
            .px(px(6.0))
            .border_b_1()
            .border_color(border)
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(
                Button::new("sb-thumbs")
                    .label("Trang")
                    .ghost()
                    .xsmall()
                    .when(self.sidebar_tab == SidebarTab::Thumbnails, |b| b.primary())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_tab = SidebarTab::Thumbnails;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sb-sigs")
                    .label("Chữ ký")
                    .ghost()
                    .xsmall()
                    .when(self.sidebar_tab == SidebarTab::Signatures, |b| b.primary())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_tab = SidebarTab::Signatures;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("sb-info")
                    .label("Thông tin")
                    .ghost()
                    .xsmall()
                    .when(self.sidebar_tab == SidebarTab::Info, |b| b.primary())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_tab = SidebarTab::Info;
                        cx.notify();
                    })),
            );

        let body: AnyElement = match self.sidebar_tab {
            SidebarTab::Thumbnails => {
                let mut items: Vec<AnyElement> = Vec::new();
                let thumb_scroll_y = (-f32::from(self.thumb_scroll.offset().y)).max(0.0);
                if let Some(tab) = self.active_tab_mut() {
                    let cur = tab.current_page;
                    let page_count = tab.page_count();
                    let est_item_h = 205.0_f32;
                    let first_vis = ((thumb_scroll_y / est_item_h).floor() as usize).saturating_sub(3);
                    let last_vis = (first_vis + 18).min(page_count);

                    for idx in 0..page_count {
                        let info = &tab.pages[idx];
                        let aspect = (info.height_pt / info.width_pt.max(1.0)).clamp(0.4, 2.5);
                        let tw = 148.0_f32;
                        let th = (tw * aspect).clamp(60.0, 220.0);
                        let is_cur = idx == cur;

                        let thumb_box = if idx >= first_vis && idx < last_vis {
                            if let Some(rimg) =
                                tab.get_or_render_image(idx, tw, th, scale_factor.min(1.5), true)
                            {
                                div()
                                    .w(px(tw))
                                    .h(px(th))
                                    .bg(rgb(0xffffff))
                                    .border_2()
                                    .border_color(if is_cur { accent } else { border })
                                    .rounded(px(4.0))
                                    .overflow_hidden()
                                    .shadow_sm()
                                    .child(img(rimg).w(px(tw)).h(px(th)).object_fit(ObjectFit::Fill))
                            } else {
                                div()
                                    .w(px(tw))
                                    .h(px(th))
                                    .bg(rgb(0xffffff))
                                    .border_1()
                                    .border_color(border)
                                    .rounded(px(4.0))
                            }
                        } else {
                            div()
                                .w(px(tw))
                                .h(px(th))
                                .bg(rgb(0xf4f4f6))
                                .border_1()
                                .border_color(border)
                                .rounded(px(4.0))
                        };

                        items.push(
                            div()
                                .id(("thumb-item", idx))
                                .w_full()
                                .py(px(6.0))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(4.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(t) = this.active_tab_mut() {
                                        t.go_to_page(idx);
                                    }
                                    this.sync_page_input(window, cx);
                                    cx.notify();
                                }))
                                .child(thumb_box)
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(if is_cur { accent } else { muted })
                                        .child(format!("{}", idx + 1)),
                                )
                                .into_any_element(),
                        );
                    }
                }
                div()
                    .id("sidebar-thumb-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.thumb_scroll)
                    .px(px(8.0))
                    .py(px(6.0))
                    .flex()
                    .flex_col()
                    .children(items)
                    .into_any_element()
            }
            SidebarTab::Signatures => {
                let sigs = self
                    .active_tab_mut()
                    .map(|t| t.ensure_signatures().to_vec())
                    .unwrap_or_default();
                if sigs.is_empty() {
                    div()
                        .p(px(12.0))
                        .text_xs()
                        .text_color(muted)
                        .child("Tài liệu chưa có chữ ký số nào.")
                        .into_any_element()
                } else {
                    let cards: Vec<AnyElement> = sigs
                        .into_iter()
                        .enumerate()
                        .map(|(i, sig)| {
                            let badge_color = match sig.status_overall.as_str() {
                                "VALID" => rgb(0x2e7d32),
                                "INVALID" => rgb(0xc62828),
                                _ => rgb(0xef6c00),
                            };
                            let signer = if !sig.signer_display.is_empty() {
                                sig.signer_display.clone()
                            } else if !sig.signer_name.is_empty() {
                                sig.signer_name.clone()
                            } else {
                                sig.field_name.clone()
                            };
                            let page_num = sig.page_num;
                            div()
                                .id(("sig-card", i))
                                .p(px(8.0))
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(border)
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(t) = this.active_tab_mut() {
                                        t.go_to_page(page_num);
                                    }
                                    this.sync_page_input(window, cx);
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_semibold()
                                        .text_color(fg)
                                        .child(signer),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(badge_color)
                                        .child(format!("Trạng thái: {}", sig.status_overall)),
                                )
                                .when(!sig.date_str.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(format!("Ngày ký: {}", sig.date_str)),
                                    )
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(format!("Trang {}", page_num + 1)),
                                )
                                .into_any_element()
                        })
                        .collect();
                    div()
                        .id("sidebar-sigs-scroll")
                        .flex_1()
                        .overflow_y_scroll()
                        .p(px(8.0))
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .children(cards)
                        .into_any_element()
                }
            }
            SidebarTab::Info => {
                let info_el = if let Some(tab) = self.active_tab() {
                    let s = build_doc_properties_summary(
                        tab.file_path.as_ref(),
                        &tab.pdf_bytes,
                        tab.page_count(),
                    );
                    let kb = (s.file_size_bytes as f64) / 1024.0;
                    let row = |k: &str, v: String| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_xs().text_color(muted).child(k.to_owned()))
                            .child(div().text_xs().text_color(fg).child(if v.is_empty() {
                                "—".to_owned()
                            } else {
                                v
                            }))
                    };
                    div()
                        .p(px(10.0))
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(row("Tên tệp", s.file_name))
                        .child(row("Đường dẫn", s.file_path))
                        .child(row("Dung lượng", format!("{kb:.1} KB")))
                        .child(row("Số trang", s.page_count.to_string()))
                        .child(row("Tiêu đề", s.metadata.title))
                        .child(row("Tác giả", s.metadata.author))
                        .child(row("Trình tạo", s.metadata.creator))
                        .child(row("PDF Producer", s.metadata.producer))
                } else {
                    div()
                };
                info_el.into_any_element()
            }
        };

        div()
            .w(px(220.0))
            .h_full()
            .bg(bg)
            .border_r_1()
            .border_color(border)
            .flex()
            .flex_col()
            .child(header)
            .child(body)
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let bg = theme.title_bar;
        let border = theme.border;
        let muted = theme.muted_foreground;

        let (page_str, dim_str, zoom_str) = if let Some(tab) = self.active_tab() {
            let (w_cm, h_cm) = tab.current_page_dimensions_cm();
            (
                format!("Trang {} / {}", tab.current_page + 1, tab.page_count()),
                format!("{w_cm:.1} × {h_cm:.1} cm"),
                format!("{}%", (tab.zoom * 100.0).round() as u32),
            )
        } else {
            ("—".to_owned(), "—".to_owned(), "100%".to_owned())
        };

        div()
            .w_full()
            .h(px(26.0))
            .px(px(10.0))
            .bg(bg)
            .border_t_1()
            .border_color(border)
            .flex()
            .items_center()
            .justify_between()
            .text_xs()
            .text_color(muted)
            .child(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(format!("[{}] {}", self.tool.label(), self.status_message)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.0))
                    .child(page_str)
                    .child(dim_str)
                    .child(zoom_str),
            )
    }
}

impl Render for PdfViewerApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab_bar = self.render_tab_bar(window, cx);
        let toolbar = self.render_toolbar(window, cx);
        let annot_bar = if self.show_annot_bar {
            Some(self.render_annotations_toolbar(cx))
        } else {
            None
        };
        let sidebar = if self.sidebar_visible {
            Some(self.render_sidebar(window, cx))
        } else {
            None
        };

        let canvas_scroll = self.canvas_scroll.clone();
        let active_tool = self.tool;
        let canvas_area: AnyElement = if let Some(tab) = self.tabs.get_mut(self.active_tab_idx) {
            render_pdf_canvas(
                tab,
                active_tool,
                &self.interaction,
                &canvas_scroll,
                window,
                cx,
                |this, page_idx, pt, _, cx| {
                    this.handle_canvas_drag_start(page_idx, pt, cx);
                },
                |this, page_idx, pt, _, cx| {
                    this.handle_canvas_drag_move(page_idx, pt, cx);
                },
                |this, action, window, cx| {
                    this.handle_canvas_action(action, window, cx);
                },
            )
            .into_any_element()
        } else {
            div().flex_1().into_any_element()
        };

        let status_bar = self.render_status_bar(cx);
        let modal = self.render_active_dialog(window, cx);
        let error_msg = self.error_banner.clone();
        let pdfium_warn = self.pdfium_warning.clone();

        div()
            .id("tron-pdf-root")
            .relative()
            .track_focus(&self.focus_handle)
            .key_context("PdfViewer")
            .on_action(cx.listener(|this, _: &OpenFile, window, cx| {
                this.open_file_dialog(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewDocument, window, cx| {
                this.add_empty_tab(true);
                this.sync_page_input(window, cx);
                this.update_window_title(window);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &SaveFile, window, cx| {
                this.save_active_tab(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveFileAs, window, cx| {
                this.save_active_tab(true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenPrintDialog, window, cx| {
                this.open_print_dialog(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CopySelection, _, cx| {
                this.copy_selected_text(cx);
            }))
            .on_action(cx.listener(|this, _: &DismissModal, _, cx| {
                if this.active_dialog.is_some() {
                    this.active_dialog = None;
                } else {
                    this.tool = ToolKind::Select;
                    this.interaction.clear_selection();
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                let idx = this.active_tab_idx;
                this.request_close_tab(idx, window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.search_input.update(cx, |s, cx| s.focus(window, cx));
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, _, cx| {
                if let Some(t) = this.active_tab_mut() {
                    t.zoom_by(1.15);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, _, cx| {
                if let Some(t) = this.active_tab_mut() {
                    t.zoom_by(1.0 / 1.15);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, _, cx| {
                if let Some(t) = this.active_tab_mut() {
                    t.set_zoom(1.0);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &UndoAction, window, cx| {
                if let Some(t) = this.active_tab_mut() {
                    t.undo();
                }
                this.update_window_title(window);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &RedoAction, window, cx| {
                if let Some(t) = this.active_tab_mut() {
                    t.redo();
                }
                this.update_window_title(window);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &PrevPage, window, cx| {
                if let Some(t) = this.active_tab_mut() {
                    t.go_to_page(t.current_page.saturating_sub(1));
                }
                this.sync_page_input(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &NextPage, window, cx| {
                if let Some(t) = this.active_tab_mut() {
                    t.go_to_page(t.current_page + 1);
                }
                this.sync_page_input(window, cx);
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_visible = !this.sidebar_visible;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleTheme, window, cx| {
                this.toggle_theme(window, cx);
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(tab_bar)
            .child(toolbar)
            .when_some(annot_bar, |el, bar| el.child(bar))
            .when_some(pdfium_warn, |el, warn| {
                el.child(
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(6.0))
                        .bg(rgb(0xfff3cd))
                        .text_xs()
                        .text_color(rgb(0x664d03))
                        .child(format!("Cảnh báo PDFium: {warn}")),
                )
            })
            .when_some(error_msg, |el, err| {
                el.child(
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(6.0))
                        .bg(rgb(0xf8d7da))
                        .text_xs()
                        .text_color(rgb(0x842029))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(err)
                        .child(
                            Button::new("dismiss-err")
                                .icon(IconName::X)
                                .ghost()
                                .xsmall()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.error_banner = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .flex()
                    .flex_row()
                    .when_some(sidebar, |el, sb| el.child(sb))
                    .child(canvas_area),
            )
            .child(status_bar)
            .when_some(modal, |el, m| el.child(m))
    }
}
