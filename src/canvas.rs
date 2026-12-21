//! Interactive PDF Canvas widget in pure Rust (`egui`):
//! - Continuous & Single Page View with page shadows & HiDPI crisp textures
//! - Full V1.5 annotation selection with 8 resize handles, drag-to-move, drag-to-resize,
//!   Delete key removal, and right-click Properties / Delete context menu
//! - All 18 V1.5 tools (Hand, Select Text, Snapshot, Typewriter, Text Box, Sticky Note,
//!   Highlight, Underline, Strikeout, Line, Arrow, Rect, Oval, Pencil, Eraser, Stamp,
//!   Image Signature, USB Token Signature Box drag)
//! - Inline Vietnamese Unicode Typewriter/TextBox overlay with live formatting preview
//! - V1.5 Clickable PDF links & plain URLs with tooltips & context menu
//! - Digital signature hit-testing & visual badges

use std::sync::Arc;

use egui::{
    Area, Color32, ComboBox, CursorIcon, FontFamily, FontId, Frame, Id, Key, Order, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, TextEdit, Ui, Vec2, pos2, vec2,
};

use crate::document_tab::{DocumentTab, PageLayoutRect};
use crate::icons::{self, IconKind};
use crate::pdf_engine::{
    self, FreeTextSpec, FreeTextStyleMeta, LeaderSpec, LinkTarget, MarkupKind, PageAnnotInfo,
    PdfRect, ShapeAnnotSpec, ShapeKind, TableSpec, WordBox,
};
use crate::signatures::{CertDetails, SignatureInfo};
use crate::translations::tr;
use crate::utils::{
    clipboard_has_image, clipboard_set_image, color32_to_hex, egui_font_family_key, hex_to_color32,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Hand,
    SelectText,
    Snapshot,
    StickyNote,
    Typewriter,
    TextBox,
    Highlight,
    Underline,
    Strikeout,
    Line,
    Arrow,
    Leader,
    Rect,
    Oval,
    Pencil,
    Eraser,
    Stamp,
    ImageSignature,
    UsbSignBox,
}

impl ToolKind {
    pub fn display_name(self) -> String {
        match self {
            ToolKind::Hand => tr("Hand Tool"),
            ToolKind::SelectText => tr("Select Text Tool"),
            ToolKind::Snapshot => tr("Snapshot Tool"),
            ToolKind::StickyNote => tr("Sticky Note"),
            ToolKind::Typewriter => tr("Typewriter"),
            ToolKind::TextBox => tr("Text Box"),
            ToolKind::Highlight => tr("Highlight Tool"),
            ToolKind::Underline => tr("Underline Tool"),
            ToolKind::Strikeout => tr("Strikeout Tool"),
            ToolKind::Line => tr("Line Tool"),
            ToolKind::Arrow => tr("Arrow Tool"),
            ToolKind::Leader => tr("Leader Tool"),
            ToolKind::Rect => tr("Rectangle Tool"),
            ToolKind::Oval => tr("Oval Tool"),
            ToolKind::Pencil => tr("Pencil (Draw)"),
            ToolKind::Eraser => tr("Eraser (Remove Annotation)"),
            ToolKind::Stamp => tr("Stamp Tool"),
            ToolKind::ImageSignature => tr("Signing -> Add Signature..."),
            ToolKind::UsbSignBox => tr("Sign with USB Token..."),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolStyle {
    pub font_family: String,
    pub font_size: f32,
    pub is_bold: bool,
    pub is_italic: bool,
    pub is_underline: bool,
    pub is_strikeout: bool,
    pub text_align: u8,
    pub text_color: String,
    pub text_border_color: String,
    pub stroke_color: String,
    pub fill_color: String,
    pub highlight_color: String,
    pub underline_color: String,
    pub strikeout_color: String,
    pub line_width: f32,
    pub stamp_name: String,
    pub signature_image_path: String,
}

#[derive(Debug, Clone)]
pub struct InlineTextEditor {
    pub page_index: usize,
    pub pdf_pos: (f32, f32),
    pub initial_rect: Option<PdfRect>,
    pub editing_annot_index: Option<usize>,
    pub text: String,
    pub show_border: bool,
    pub border_color: String,
    pub is_sticky_note: bool,
    pub request_focus: bool,
    pub text_columns: usize,     // 0 = Tự do, 2 = 2 cột, 3 = 3 cột, 4 = 4 cột
    pub table_mode: bool,        // "Bảng" toggle
    pub col_spacing_pt: f32,     // "Rộng cột" extra pt per column
    pub cells: Vec<Vec<String>>, // rows x cols
    pub aligns: Vec<Vec<u8>>,    // per-cell align (0=Left, 1=Center, 2=Right)
    pub active_cell: (usize, usize),
    pub focus_cell: Option<(usize, usize)>,
    pub manual_size: Option<Vec2>,
    pub leader: Option<LeaderSpec>,
}

impl InlineTextEditor {
    fn new_empty(
        page_index: usize,
        pdf_pos: (f32, f32),
        show_border: bool,
        border_color: String,
        is_sticky_note: bool,
    ) -> Self {
        Self {
            page_index,
            pdf_pos,
            initial_rect: None,
            editing_annot_index: None,
            text: String::new(),
            show_border,
            border_color,
            is_sticky_note,
            request_focus: true,
            text_columns: 0,
            table_mode: false,
            col_spacing_pt: 0.0,
            cells: Vec::new(),
            aligns: Vec::new(),
            active_cell: (0, 0),
            focus_cell: None,
            manual_size: None,
            leader: None,
        }
    }

    fn split_line_into_segments(line: &str) -> Vec<String> {
        let mut segs = Vec::new();
        for tab_part in line.split('\t') {
            // Also split on runs of 2+ spaces like V1.5 Python
            let mut cur = String::new();
            let mut spaces = 0usize;
            for ch in tab_part.chars() {
                if ch == ' ' {
                    spaces += 1;
                } else {
                    if spaces >= 2 {
                        segs.push(cur.trim().to_owned());
                        cur.clear();
                    } else if spaces == 1 && !cur.is_empty() {
                        cur.push(' ');
                    }
                    spaces = 0;
                    cur.push(ch);
                }
            }
            if !cur.trim().is_empty() || !tab_part.is_empty() {
                segs.push(cur.trim().to_owned());
            }
        }
        segs
    }

    fn switch_columns(&mut self, new_cols: usize, default_align: u8) {
        if new_cols < 2 {
            // Convert grid back into plain text ("Tự do")
            if self.text_columns >= 2 && !self.cells.is_empty() {
                self.text = self.flatten_cells_to_text();
            }
            self.text_columns = 0;
            self.table_mode = false;
            self.cells.clear();
            self.aligns.clear();
            self.request_focus = true;
            return;
        }

        if self.text_columns < 2 || self.cells.is_empty() {
            // Build grid from plain text
            let mut rows = Vec::new();
            let mut align_rows = Vec::new();
            let raw = self.text.clone();
            if raw.trim().is_empty() {
                rows.push(vec![String::new(); new_cols]);
                align_rows.push(vec![default_align; new_cols]);
            } else {
                for line in raw.split('\n') {
                    let segs = Self::split_line_into_segments(line);
                    let mut row = vec![String::new(); new_cols];
                    for (i, seg) in segs.into_iter().enumerate() {
                        if i < new_cols {
                            row[i] = seg;
                        } else if !seg.is_empty() {
                            if !row[new_cols - 1].is_empty() {
                                row[new_cols - 1].push(' ');
                            }
                            row[new_cols - 1].push_str(&seg);
                        }
                    }
                    rows.push(row);
                    align_rows.push(vec![default_align; new_cols]);
                }
            }
            self.cells = rows;
            self.aligns = align_rows;
        } else {
            // Resize existing grid to `new_cols` without losing any cell text
            for (r, row) in self.cells.iter_mut().enumerate() {
                let old_len = row.len();
                if new_cols > old_len {
                    row.resize(new_cols, String::new());
                    if let Some(ar) = self.aligns.get_mut(r) {
                        ar.resize(new_cols, default_align);
                    }
                } else if new_cols < old_len {
                    let extra: Vec<String> = row.drain(new_cols..).collect();
                    for piece in extra {
                        if !piece.trim().is_empty() {
                            if !row[new_cols - 1].is_empty() {
                                row[new_cols - 1].push(' ');
                            }
                            row[new_cols - 1].push_str(piece.trim());
                        }
                    }
                    if let Some(ar) = self.aligns.get_mut(r) {
                        ar.truncate(new_cols);
                    }
                }
            }
        }

        self.text_columns = new_cols;
        self.active_cell = (
            self.active_cell.0.min(self.cells.len().saturating_sub(1)),
            self.active_cell.1.min(new_cols - 1),
        );
        self.focus_cell = Some(self.active_cell);
    }

    fn toggle_table_mode(&mut self, enable: bool, default_align: u8) {
        self.table_mode = enable;
        if enable {
            if self.text_columns < 2 {
                self.switch_columns(3, default_align);
            }
            self.show_border = true;
        }
    }

    fn add_row(&mut self, default_align: u8) {
        let cols = self.text_columns.max(2);
        self.cells.push(vec![String::new(); cols]);
        self.aligns.push(vec![default_align; cols]);
    }

    fn remove_last_row(&mut self) {
        if self.cells.len() > 1 {
            self.cells.pop();
            self.aligns.pop();
            if self.active_cell.0 >= self.cells.len() {
                self.active_cell.0 = self.cells.len() - 1;
            }
        }
    }

    fn flatten_cells_to_text(&self) -> String {
        self.cells
            .iter()
            .map(|row| row.join("\t"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn has_any_content(&self) -> bool {
        if self.text_columns >= 2 && !self.cells.is_empty() {
            self.cells
                .iter()
                .any(|row| row.iter().any(|c| !c.trim().is_empty()))
        } else {
            !self.text.trim().is_empty()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeHandle {
    Tl,
    T,
    Tr,
    R,
    Br,
    B,
    Bl,
    L,
}

impl ResizeHandle {
    fn cursor(self) -> CursorIcon {
        match self {
            ResizeHandle::Tl | ResizeHandle::Br => CursorIcon::ResizeNwSe,
            ResizeHandle::Tr | ResizeHandle::Bl => CursorIcon::ResizeNeSw,
            ResizeHandle::T | ResizeHandle::B => CursorIcon::ResizeVertical,
            ResizeHandle::L | ResizeHandle::R => CursorIcon::ResizeHorizontal,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SelectedAnnotation {
    pub page_index: usize,
    pub annot_index: usize,
    pub subtype: String,
    pub orig_rect: PdfRect,
    pub cur_rect: PdfRect,
    pub stroke_color: Option<String>,
    pub fill_color: Option<String>,
    pub line_width: f32,
    pub contents: String,
    pub freetext_style: Option<FreeTextStyleMeta>,
}

impl SelectedAnnotation {
    pub fn from_info(page_index: usize, info: &PageAnnotInfo) -> Self {
        Self {
            page_index,
            annot_index: info.annot_index,
            subtype: info.subtype.clone(),
            orig_rect: info.ui_rect,
            cur_rect: info.ui_rect,
            stroke_color: info.stroke_color.clone(),
            fill_color: info.fill_color.clone(),
            line_width: info.line_width,
            contents: info.contents.clone(),
            freetext_style: info.freetext_style.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum ActiveDrag {
    Pan { last_pointer: Pos2 },
    SelectText {
        page_index: usize,
        start_pdf: (f32, f32),
        start_word: Option<usize>,
    },
    RectDrag { page_index: usize, start_pdf: (f32, f32), cur_pdf: (f32, f32) },
    Pencil { page_index: usize, points_pdf: Vec<(f32, f32)> },
    MoveAnnot { start_pdf: (f32, f32), orig_rect: PdfRect },
    ResizeAnnot { handle: ResizeHandle, start_pdf: (f32, f32), orig_rect: PdfRect },
}

#[derive(Debug, Clone)]
pub enum ContextTarget {
    SelectedText,
    Signature(SignatureInfo),
    Annotation(SelectedAnnotation),
    Document {
        page_index: usize,
        pdf_pt: Option<(f32, f32)>,
        link: Option<LinkTarget>,
        has_clipboard_image: bool,
    },
}

#[derive(Debug, Clone)]
pub struct LeaderDraft {
    pub page_index: usize,
    pub tip_pdf: (f32, f32),
    pub knee_pdf: Option<(f32, f32)>,
}

#[derive(Debug, Default)]
pub struct CanvasState {
    pub drag: Option<ActiveDrag>,
    pub leader_draft: Option<LeaderDraft>,
    pub inline_editor: Option<InlineTextEditor>,
    pub selected_annot: Option<SelectedAnnotation>,
    pub selected_text_page: Option<usize>,
    pub selected_word_rects: Vec<PdfRect>,
    pub selected_text: String,
    pub context_target: Option<ContextTarget>,
    pub last_viewport_size: Vec2,
    pub last_hover_pdf_pt: Option<(usize, (f32, f32))>,
    /// Mirrors the app-level annotation clipboard so menus can enable "Paste object".
    pub clipboard_has_object: bool,
}

#[derive(Debug)]
pub enum CanvasEvent {
    StatusMessage(String),
    ErrorMessage(String),
    InspectSignature(SignatureInfo),
    ViewCertificate(CertDetails),
    RevalidateSignature(SignatureInfo),
    EditAnnotProperties(SelectedAnnotation),
    OpenDocumentProperties,
    PasteClipboardImage {
        page_index: usize,
        pdf_pt: Option<(f32, f32)>,
    },
    /// Copy the given annotation object into the app-level object clipboard.
    CopyAnnotation(SelectedAnnotation),
    /// Paste the copied annotation object onto a page (at the cursor when available).
    PasteAnnotation {
        page_index: usize,
        pdf_pt: Option<(f32, f32)>,
    },
    /// The OS clipboard now holds text or an image, so the object clipboard is stale.
    ClearAnnotationClipboard,
    SyncFormattingFromAnnot(FreeTextStyleMeta),
    StyleModifiedInEditor,
    UsbSignBoxDrawn { page_index: usize, ui_rect: PdfRect },
    OpenExternalFile(String),
    ZoomDelta(f32),
    ReturnToHandTool,
}

pub fn show_canvas(
    ui: &mut Ui,
    tab: &mut DocumentTab,
    tool: ToolKind,
    style: &mut ToolStyle,
    state: &mut CanvasState,
    defer_rerender: bool,
) -> Vec<CanvasEvent> {
    let mut events = Vec::new();
    let avail = ui.available_size();
    let size_jumped = (avail - state.last_viewport_size).length() > 2.0;
    state.last_viewport_size = avail;
    let defer_tex = defer_rerender || size_jumped;

    let pt_to_px_global = (96.0 / 72.0) * tab.zoom;

    // Keyboard shortcuts for selected annotation:
    // - Delete / Backspace to remove
    // - Escape to deselect
    // - Ctrl + Arrow keys to nudge by exactly 1 screen pixel
    if state.inline_editor.is_none()
        && let Some(sel) = state.selected_annot.clone()
        && !ui.ctx().wants_keyboard_input()
    {
        let (del_pressed, esc_pressed, nudge_px) = ui.input(|i| {
            let del = i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace);
            let esc = i.key_pressed(Key::Escape);
            let ctrl = i.modifiers.ctrl || i.modifiers.command;
            let mut dx = 0.0_f32;
            let mut dy = 0.0_f32;
            if ctrl {
                if i.key_pressed(Key::ArrowLeft) {
                    dx -= 1.0;
                }
                if i.key_pressed(Key::ArrowRight) {
                    dx += 1.0;
                }
                if i.key_pressed(Key::ArrowUp) {
                    dy -= 1.0;
                }
                if i.key_pressed(Key::ArrowDown) {
                    dy += 1.0;
                }
            }
            (del, esc, (dx, dy))
        });

        if del_pressed {
            match pdf_engine::delete_annotation_by_index(
                &tab.pdf_bytes,
                sel.page_index,
                sel.annot_index,
            ) {
                Ok(nb) => {
                    let _ = tab.apply_edit(nb);
                    state.selected_annot = None;
                    events.push(CanvasEvent::StatusMessage(
                        "Đã xóa chú thích đã chọn.".to_owned(),
                    ));
                }
                Err(e) => events.push(CanvasEvent::ErrorMessage(e.to_string())),
            }
        } else if esc_pressed {
            state.selected_annot = None;
        } else if nudge_px.0 != 0.0 || nudge_px.1 != 0.0 {
            let step_pt = 1.0 / pt_to_px_global.max(0.1);
            let dx_pt = nudge_px.0 * step_pt;
            let dy_pt = nudge_px.1 * step_pt;
            let (pw, ph) = tab
                .pages
                .get(sel.page_index)
                .map(|p| (p.width_pt, p.height_pt))
                .unwrap_or((595.28, 841.89));
            let w = sel.cur_rect.width();
            let h = sel.cur_rect.height();
            let nx0 = (sel.cur_rect.x0 + dx_pt).clamp(0.0, (pw - w).max(0.0));
            let ny0 = (sel.cur_rect.y0 + dy_pt).clamp(0.0, (ph - h).max(0.0));
            let new_rect = PdfRect::new(nx0, ny0, nx0 + w, ny0 + h);
            match pdf_engine::transform_annotation_rect(
                &tab.pdf_bytes,
                sel.page_index,
                sel.annot_index,
                new_rect,
            ) {
                Ok(nb) => {
                    if let Err(e) = tab.apply_edit(nb) {
                        events.push(CanvasEvent::ErrorMessage(e.to_string()));
                    } else if let Some(ref mut s) = state.selected_annot {
                        s.cur_rect = new_rect;
                        s.orig_rect = new_rect;
                    }
                }
                Err(e) => events.push(CanvasEvent::ErrorMessage(e.to_string())),
            }
        }
    }

    // Ctrl + Mouse Wheel zoom
    let ctrl_held = ui.input(|i| i.modifiers.ctrl || i.modifiers.command);
    if ctrl_held {
        let scroll_y = ui.input(|i| i.raw_scroll_delta.y);
        if scroll_y.abs() > 1.0 && ui.rect_contains_pointer(ui.available_rect_before_wrap()) {
            let delta = if scroll_y > 0.0 { 1.12 } else { 1.0 / 1.12 };
            events.push(CanvasEvent::ZoomDelta(delta));
        }
    }

    let (layouts, content_size) = tab.compute_layout(avail.x);

    // Handle pending scroll-to-page navigation
    let mut scroll_area = ScrollArea::both()
        .id_salt(("pdf_canvas_scroll", tab.id))
        .auto_shrink([false, false]);

    if let Some(target_page) = tab.pending_scroll_to_page.take()
        && let Some(lay) = layouts.iter().find(|l| l.page_index == target_page)
    {
        let target_y = (lay.y - 10.0).max(0.0);
        tab.scroll_offset.y = target_y;
        scroll_area = scroll_area.vertical_scroll_offset(target_y);
    } else if let Some(target_y) = tab.pending_scroll_to_y.take() {
        tab.scroll_offset.y = target_y.max(0.0);
        scroll_area = scroll_area.vertical_scroll_offset(tab.scroll_offset.y);
    }

    let bg_color = Color32::from_rgb(0x70, 0x74, 0x7A);
    let output = Frame::NONE
        .fill(bg_color)
        .show(ui, |ui| {
            scroll_area.show(ui, |ui| {
                let (canvas_rect, response) = ui.allocate_exact_size(
                    content_size.max(avail),
                    Sense::click_and_drag(),
                );
                let painter = ui.painter_at(ui.clip_rect());
                let clip = ui.clip_rect();
                let pt_to_px = (96.0 / 72.0) * tab.zoom;

                // Track current visible page from scroll viewport center
                let view_center_y = clip.center().y - canvas_rect.top();
                if let Some(best) = layouts.iter().min_by(|a, b| {
                    let da = ((a.y + a.height * 0.5) - view_center_y).abs();
                    let db = ((b.y + b.height * 0.5) - view_center_y).abs();
                    da.total_cmp(&db)
                }) {
                    tab.current_page = best.page_index;
                }

                let sigs_snapshot: Vec<SignatureInfo> = tab.ensure_signatures().to_vec();

                let mut hovered_tooltip: Option<(String, String)> = None;
                let mut desired_cursor: Option<CursorIcon> = None;
                let pointer_pos = ui.input(|i| i.pointer.hover_pos());
                state.last_hover_pdf_pt = pointer_pos
                    .filter(|p| clip.contains(*p))
                    .and_then(|p| hit_test_page(&layouts, canvas_rect, p, pt_to_px))
                    .map(|(pno, pt, _)| (pno, pt));

                for lay in &layouts {
                    let page_screen = Rect::from_min_size(
                        canvas_rect.min + vec2(lay.x, lay.y),
                        vec2(lay.width, lay.height),
                    );
                    if !page_screen.intersects(clip.expand(200.0)) {
                        continue;
                    }

                    // Drop shadow & paper
                    let shadow_rect = page_screen.translate(vec2(3.0, 4.0));
                    painter.rect_filled(shadow_rect, 1.0, Color32::from_rgba_unmultiplied(0, 0, 0, 75));
                    painter.rect_filled(page_screen, 0.0, Color32::WHITE);

                    if let Some(tex_id) = tab.get_or_render_texture(
                        ui.ctx(),
                        lay.page_index,
                        lay.width,
                        lay.height,
                        defer_tex,
                    ) {
                        painter.image(
                            tex_id,
                            page_screen,
                            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        painter.text(
                            page_screen.center(),
                            egui::Align2::CENTER_CENTER,
                            "PDFium library (pdfium.dll / libpdfium.so) not found.",
                            egui::FontId::proportional(14.0),
                            Color32::DARK_GRAY,
                        );
                    }
                    painter.rect_stroke(
                        page_screen,
                        0.0,
                        Stroke::new(1.0_f32, Color32::from_rgb(160, 160, 160)),
                        egui::StrokeKind::Outside,
                    );

                    // Search match highlights
                    for (match_idx, mrect) in tab.matches_on_page(lay.page_index) {
                        let sr = pdf_to_screen(page_screen, *mrect, pt_to_px);
                        let is_active = tab.current_match_index == Some(match_idx);
                        let col = if is_active {
                            Color32::from_rgba_unmultiplied(255, 140, 0, 145)
                        } else {
                            Color32::from_rgba_unmultiplied(255, 235, 59, 120)
                        };
                        painter.rect_filled(sr, 2.0, col);
                    }

                    // Selected text highlight (matching Python V1.5 translucent blue + 1px border)
                    if state.selected_text_page == Some(lay.page_index) {
                        let fill_col = Color32::from_rgba_unmultiplied(0, 120, 215, 80);
                        let border_col = Color32::from_rgba_unmultiplied(0, 120, 215, 160);
                        for wr in &state.selected_word_rects {
                            let sr = pdf_to_screen(page_screen, *wr, pt_to_px);
                            painter.rect_filled(sr, 0.0, fill_col);
                            painter.rect_stroke(
                                sr,
                                0.0,
                                Stroke::new(1.0_f32, border_col),
                                egui::StrokeKind::Inside,
                            );
                        }
                    }

                    // Selected annotation blue outline + 8 white/blue square handles
                    if let Some(ref sel) = state.selected_annot
                        && sel.page_index == lay.page_index
                    {
                        let sr = pdf_to_screen(page_screen, sel.cur_rect, pt_to_px);
                        draw_selection_handles(&painter, sr);

                        // Hover cursor for resize handles or move interior
                        if let Some(ppos) = pointer_pos {
                            if let Some(h) = hit_test_handle(sr, ppos) {
                                desired_cursor = Some(h.cursor());
                            } else if sr.expand(4.0).contains(ppos) {
                                desired_cursor = Some(CursorIcon::Move);
                            }
                        }
                    }

                    // Hover tooltips for Signatures, ALL Annotations (Sticky Note, FreeText, Shapes, Markups), and V1.5 Links
                    if state.drag.is_none()
                        && state.inline_editor.is_none()
                        && let Some(ppos) = pointer_pos
                        && page_screen.contains(ppos)
                    {
                        let pdf_pt = screen_to_pdf(page_screen, ppos, pt_to_px);

                        // 1. Digital Signature tooltip
                        if hovered_tooltip.is_none() {
                            for sig in &sigs_snapshot {
                                if sig.page_num == lay.page_index && sig.ui_rect.contains(pdf_pt.0, pdf_pt.1) {
                                    if desired_cursor.is_none() {
                                        desired_cursor = Some(CursorIcon::PointingHand);
                                    }
                                    let signer_lbl = tr(&sig.signer_display);
                                    let status_lbl = tr(&sig.status_overall);
                                    let header = format!("{} {}", tr("Digital Signature:"), signer_lbl);
                                    let body = format!(
                                        "{} {}\n{} {}\n{}",
                                        tr("Status:"),
                                        status_lbl,
                                        tr("Signing Time:"),
                                        if sig.date_str.is_empty() { "-" } else { &sig.date_str },
                                        tr("(Click to view properties)"),
                                    );
                                    hovered_tooltip = Some((header, body));
                                    break;
                                }
                            }
                        }

                        // 2. Editable Annotation tooltip (Sticky Note, FreeText, Rectangle, Oval, Line/Arrow, Pencil, Highlight, Stamp...)
                        if hovered_tooltip.is_none() {
                            let annots = tab.ensure_annots(lay.page_index);
                            if let Some(found) = find_annot_at_point(annots, pdf_pt, pt_to_px) {
                                if desired_cursor.is_none()
                                    && matches!(
                                        tool,
                                        ToolKind::Hand
                                            | ToolKind::StickyNote
                                            | ToolKind::Typewriter
                                            | ToolKind::TextBox
                                    )
                                {
                                    desired_cursor = Some(CursorIcon::PointingHand);
                                }
                                let header = if found
                                    .freetext_style
                                    .as_ref()
                                    .is_some_and(|m| m.leader.is_some())
                                {
                                    "Leader".to_owned()
                                } else {
                                    annot_tooltip_header(&found.subtype)
                                };
                                let trimmed = found.contents.trim();
                                let body = if !trimmed.is_empty() {
                                    trimmed.to_owned()
                                } else {
                                    let col_str = found
                                        .stroke_color
                                        .as_deref()
                                        .unwrap_or("-");
                                    format!(
                                        "Màu: {col_str} | Nét: {:.1} pt\n(Nhấp để chọn / Nhấp đúp hoặc Chuột phải → Thuộc tính)",
                                        found.line_width
                                    )
                                };
                                hovered_tooltip = Some((header, body));
                            }
                        }

                        // 3. V1.5 PDF Links & plain URLs tooltip
                        if hovered_tooltip.is_none()
                            && matches!(tool, ToolKind::Hand | ToolKind::SelectText)
                        {
                            let links = tab.ensure_links(lay.page_index);
                            for lnk in links {
                                if lnk.rect.contains(pdf_pt.0, pdf_pt.1) {
                                    if desired_cursor.is_none() {
                                        desired_cursor = Some(CursorIcon::PointingHand);
                                    }
                                    let sr = pdf_to_screen(page_screen, lnk.rect, pt_to_px);
                                    painter.rect_stroke(
                                        sr,
                                        1.0,
                                        Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(0, 120, 215, 180)),
                                        egui::StrokeKind::Outside,
                                    );
                                    hovered_tooltip = Some(match &lnk.target {
                                        LinkTarget::Uri(u) => (tr("Link:"), u.clone()),
                                        LinkTarget::InternalPage { page, .. } => {
                                            (tr("Link -> Page"), format!("Trang {}", page + 1))
                                        }
                                        LinkTarget::RemoteFile { path } => {
                                            (tr("Open file:"), path.clone())
                                        }
                                    });
                                    break;
                                }
                            }
                        }
                    }
                }

                // Draw active rubberband / pencil preview
                let shift_held = ui.input(|i| i.modifiers.shift);
                if let Some(ref drag) = state.drag {
                    match drag {
                        ActiveDrag::RectDrag { page_index, start_pdf, cur_pdf } => {
                            if let Some(lay) = layouts.iter().find(|l| l.page_index == *page_index) {
                                let page_screen = Rect::from_min_size(
                                    canvas_rect.min + vec2(lay.x, lay.y),
                                    vec2(lay.width, lay.height),
                                );
                                let eff_end = constrain_drag_end(tool, *start_pdf, *cur_pdf, shift_held);
                                let p0 = page_screen.min + vec2(start_pdf.0 * pt_to_px, start_pdf.1 * pt_to_px);
                                let p1 = page_screen.min + vec2(eff_end.0 * pt_to_px, eff_end.1 * pt_to_px);
                                let drag_rect = Rect::from_two_pos(p0, p1);
                                let stroke_col = match tool {
                                    ToolKind::Snapshot | ToolKind::UsbSignBox => Color32::from_rgb(0, 120, 215),
                                    ToolKind::TextBox => hex_to_color32(&style.text_border_color),
                                    ToolKind::Highlight => hex_to_color32(&style.highlight_color),
                                    ToolKind::Underline => hex_to_color32(&style.underline_color),
                                    ToolKind::Strikeout => hex_to_color32(&style.strikeout_color),
                                    _ => hex_to_color32(&style.stroke_color),
                                };
                                let stroke_w = (style.line_width * tab.zoom).max(1.0);
                                match tool {
                                    ToolKind::Line => {
                                        painter.line_segment([p0, p1], Stroke::new(stroke_w, stroke_col));
                                    }
                                    ToolKind::Arrow => {
                                        painter.line_segment([p0, p1], Stroke::new(stroke_w, stroke_col));
                                        let dir = p1 - p0;
                                        let dist = dir.length();
                                        if dist > 4.0 {
                                            let u = dir / dist;
                                            let head_len = (stroke_w * 5.0).clamp(8.0, 24.0);
                                            let head_w = head_len * 0.45;
                                            let base = p1 - u * head_len;
                                            let perp = vec2(-u.y, u.x) * head_w;
                                            painter.add(egui::Shape::convex_polygon(
                                                vec![p1, base + perp, base - perp],
                                                stroke_col,
                                                Stroke::NONE,
                                            ));
                                        }
                                    }
                                    ToolKind::Leader => {
                                        let leader_col = hex_to_color32(&style.text_color);
                                        let knee_pt = if let Some(ref draft) = state.leader_draft
                                            && draft.page_index == *page_index
                                            && let Some(k) = draft.knee_pdf
                                        {
                                            let end_pt = (cur_pdf.0, k.1);
                                            draw_leader_preview(
                                                &painter,
                                                page_screen,
                                                pt_to_px,
                                                draft.tip_pdf,
                                                k,
                                                Some(end_pt),
                                                stroke_w,
                                                leader_col,
                                            );
                                            None
                                        } else {
                                            Some(constrain_leader_knee(*start_pdf, *cur_pdf, shift_held))
                                        };
                                        if let Some(k_pt) = knee_pt {
                                            draw_leader_preview(
                                                &painter,
                                                page_screen,
                                                pt_to_px,
                                                *start_pdf,
                                                k_pt,
                                                None,
                                                stroke_w,
                                                leader_col,
                                            );
                                        }
                                    }
                                    ToolKind::Oval => {
                                        let rx = drag_rect.width() * 0.5;
                                        let ry = drag_rect.height() * 0.5;
                                        if rx > 1.0 && ry > 1.0 {
                                            let center = drag_rect.center();
                                            let steps = 64usize;
                                            let pts: Vec<Pos2> = (0..steps)
                                                .map(|i| {
                                                    let theta = (i as f32 / steps as f32) * std::f32::consts::TAU;
                                                    pos2(
                                                        center.x + rx * theta.cos(),
                                                        center.y + ry * theta.sin(),
                                                    )
                                                })
                                                .collect();
                                            let fill_c = hex_to_color32(&style.fill_color);
                                            if fill_c != Color32::TRANSPARENT {
                                                painter.add(egui::Shape::convex_polygon(
                                                    pts.clone(),
                                                    fill_c,
                                                    Stroke::NONE,
                                                ));
                                            }
                                            painter.add(egui::Shape::closed_line(
                                                pts,
                                                Stroke::new(stroke_w, stroke_col),
                                            ));
                                        }
                                    }
                                    _ => {
                                        painter.rect_filled(
                                            drag_rect,
                                            1.0,
                                            Color32::from_rgba_unmultiplied(
                                                stroke_col.r(),
                                                stroke_col.g(),
                                                stroke_col.b(),
                                                45,
                                            ),
                                        );
                                        painter.rect_stroke(
                                            drag_rect,
                                            1.0,
                                            Stroke::new(1.5_f32, stroke_col),
                                            egui::StrokeKind::Inside,
                                        );
                                    }
                                }
                            }
                        }
                        ActiveDrag::Pencil { page_index, points_pdf } => {
                            if points_pdf.len() >= 2
                                && let Some(lay) = layouts.iter().find(|l| l.page_index == *page_index)
                            {
                                let page_screen = Rect::from_min_size(
                                    canvas_rect.min + vec2(lay.x, lay.y),
                                    vec2(lay.width, lay.height),
                                );
                                let stroke_col = hex_to_color32(&style.stroke_color);
                                let screen_pts: Vec<Pos2> = points_pdf
                                    .iter()
                                    .map(|&(x, y)| page_screen.min + vec2(x * pt_to_px, y * pt_to_px))
                                    .collect();
                                painter.add(egui::Shape::line(
                                    screen_pts,
                                    Stroke::new((style.line_width * tab.zoom).max(1.0), stroke_col),
                                ));
                            }
                        }
                        ActiveDrag::MoveAnnot { .. }
                        | ActiveDrag::ResizeAnnot { .. }
                        | ActiveDrag::Pan { .. }
                        | ActiveDrag::SelectText { .. } => {}
                    }
                }

                // Live preview for multi-click LeaderDraft (Step 2: knee, Step 3: horizontal shoulder)
                // AND for uncommitted new Leader while its InlineTextEditor is open!
                if state.drag.is_none()
                    && let Some(ref draft) = state.leader_draft
                    && let Some(lay) = layouts.iter().find(|l| l.page_index == draft.page_index)
                {
                    let page_screen = Rect::from_min_size(
                        canvas_rect.min + vec2(lay.x, lay.y),
                        vec2(lay.width, lay.height),
                    );
                    let cur_pdf = pointer_pos
                        .map(|p| screen_to_pdf(page_screen, p, pt_to_px))
                        .unwrap_or(draft.tip_pdf);
                    let stroke_w = (style.line_width * tab.zoom).max(1.0);
                    let leader_col = hex_to_color32(&style.text_color);
                    if let Some(knee) = draft.knee_pdf {
                        let end_pt = (cur_pdf.0, knee.1);
                        draw_leader_preview(
                            &painter,
                            page_screen,
                            pt_to_px,
                            draft.tip_pdf,
                            knee,
                            Some(end_pt),
                            stroke_w,
                            leader_col,
                        );
                    } else {
                        let knee_pt = constrain_leader_knee(draft.tip_pdf, cur_pdf, shift_held);
                        draw_leader_preview(
                            &painter,
                            page_screen,
                            pt_to_px,
                            draft.tip_pdf,
                            knee_pt,
                            None,
                            stroke_w,
                            leader_col,
                        );
                    }
                } else if let Some(ref ed) = state.inline_editor
                    && ed.editing_annot_index.is_none()
                    && let Some(ref ldr) = ed.leader
                    && let Some(lay) = layouts.iter().find(|l| l.page_index == ed.page_index)
                {
                    let page_screen = Rect::from_min_size(
                        canvas_rect.min + vec2(lay.x, lay.y),
                        vec2(lay.width, lay.height),
                    );
                    let stroke_w = (ldr.line_width * tab.zoom).max(1.0);
                    let leader_col = hex_to_color32(&style.text_color);
                    draw_leader_preview(
                        &painter,
                        page_screen,
                        pt_to_px,
                        ldr.tip,
                        ldr.knee,
                        Some(ldr.end),
                        stroke_w,
                        leader_col,
                    );
                }

                // Apply cursor icon
                let drag_cursor = match state.drag {
                    Some(ActiveDrag::Pan { .. }) => Some(CursorIcon::Grabbing),
                    Some(ActiveDrag::MoveAnnot { .. }) => Some(CursorIcon::Move),
                    Some(ActiveDrag::ResizeAnnot { handle, .. }) => Some(handle.cursor()),
                    _ => None,
                };
                if let Some(cur) = drag_cursor.or(desired_cursor) {
                    ui.ctx().set_cursor_icon(cur);
                } else if response.hovered() {
                    let cur = match tool {
                        ToolKind::Hand => {
                            if response.dragged() || ui.input(|i| i.pointer.primary_down()) {
                                CursorIcon::Grabbing
                            } else {
                                CursorIcon::Grab
                            }
                        }
                        ToolKind::SelectText => CursorIcon::Text,
                        _ => CursorIcon::Crosshair,
                    };
                    ui.ctx().set_cursor_icon(cur);
                }

                // Pale-yellow PDF-XChange style hover tooltip (matching V1.5 Screenshots 1 & 2)
                if let Some((tip_header, tip_body)) = hovered_tooltip
                    && let Some(ppos) = pointer_pos
                {
                    Area::new(Id::new("pdf_rich_annot_tooltip"))
                        .order(Order::Tooltip)
                        .interactable(false)
                        .fixed_pos(ppos + vec2(14.0, 18.0))
                        .show(ui.ctx(), |ui| {
                            Frame::NONE
                                .fill(Color32::from_rgb(0xFF, 0xFF, 0xDC))
                                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x40, 0x40, 0x40)))
                                .inner_margin(egui::Margin::symmetric(7, 4))
                                .show(ui, |ui| {
                                    ui.set_max_width(320.0);
                                    ui.label(
                                        RichText::new(tip_header)
                                            .strong()
                                            .size(11.5)
                                            .color(Color32::BLACK),
                                    );
                                    if !tip_body.is_empty() {
                                        ui.label(
                                            RichText::new(tip_body)
                                                .size(11.0)
                                                .color(Color32::from_rgb(30, 30, 30)),
                                        );
                                    }
                                });
                        });
                }

                // Right-click context menu (matches Python V1.5 canvas.contextMenuEvent):
                // 1. Selected text -> Copy / Highlight / Deselect / Document Properties
                // 2. Digital signature -> Signature Properties / View Certificate / Validate / Document Properties
                // 3. Annotation -> Edit / Properties / Delete / Document Properties
                // 4. Default canvas -> (Optional Link Open/Copy) / Paste Image / Copy Text / Zoom In/Out/100% / Document Properties
                if response.secondary_clicked() {
                    let hit = response
                        .interact_pointer_pos()
                        .and_then(|pos| hit_test_page(&layouts, canvas_rect, pos, pt_to_px));

                    if !state.selected_text.is_empty() && !state.selected_word_rects.is_empty() {
                        state.context_target = Some(ContextTarget::SelectedText);
                    } else if let Some((pno, pdf_pt, _)) = hit
                        && let Some(sig) = sigs_snapshot
                            .iter()
                            .find(|s| s.page_num == pno && s.ui_rect.contains(pdf_pt.0, pdf_pt.1))
                    {
                        state.selected_annot = None;
                        state.selected_word_rects.clear();
                        state.selected_text.clear();
                        state.selected_text_page = None;
                        state.context_target = Some(ContextTarget::Signature(sig.clone()));
                    } else if let Some((pno, pdf_pt, _)) = hit
                        && let Some(found) = {
                            let annots = tab.ensure_annots(pno).to_vec();
                            find_annot_at_point(&annots, pdf_pt, pt_to_px).cloned()
                        }
                    {
                        let sel = SelectedAnnotation::from_info(pno, &found);
                        state.selected_annot = Some(sel.clone());
                        state.context_target = Some(ContextTarget::Annotation(sel));
                    } else {
                        let (page_index, pdf_pt, link) = if let Some((pno, pt, _)) = hit {
                            let lnk = tab
                                .ensure_links(pno)
                                .iter()
                                .find(|l| l.rect.contains(pt.0, pt.1))
                                .map(|l| l.target.clone());
                            (pno, Some(pt), lnk)
                        } else {
                            (tab.current_page, None, None)
                        };
                        let has_clipboard_image = clipboard_has_image();
                        state.context_target = Some(ContextTarget::Document {
                            page_index,
                            pdf_pt,
                            link,
                            has_clipboard_image,
                        });
                    }
                }

                let active_ctx_target = state.context_target.clone().unwrap_or(ContextTarget::Document {
                    page_index: tab.current_page,
                    pdf_pt: None,
                    link: None,
                    has_clipboard_image: false,
                });

                response.context_menu(|ui| {
                    ui.set_min_width(240.0);
                    ui.spacing_mut().item_spacing.y = 1.0;

                    match &active_ctx_target {
                        ContextTarget::SelectedText => {
                            if icons::menu_item(
                                ui,
                                Some(IconKind::Copy),
                                &tr("Copy Selected Text (Sao chép)  Ctrl+C"),
                                true,
                            )
                            .clicked()
                            {
                                ui.ctx().copy_text(state.selected_text.clone());
                                events.push(CanvasEvent::ClearAnnotationClipboard);
                                events.push(CanvasEvent::StatusMessage(
                                    tr("Copied {0} characters to clipboard!")
                                        .replace("{0}", &state.selected_text.chars().count().to_string()),
                                ));
                                ui.close_menu();
                            }
                            if icons::menu_item(
                                ui,
                                Some(IconKind::Highlight),
                                &tr("Highlight Selected Text (Tô sáng màu vàng)"),
                                state.selected_text_page.is_some(),
                            )
                            .clicked()
                            {
                                if let Some(pno) = state.selected_text_page {
                                    let rects = state.selected_word_rects.clone();
                                    match pdf_engine::add_markup_annotation(
                                        &tab.pdf_bytes,
                                        pno,
                                        MarkupKind::Highlight,
                                        &rects,
                                        &style.highlight_color,
                                        style.line_width,
                                    ) {
                                        Ok(nb) => {
                                            let _ = tab.apply_edit(nb);
                                            state.selected_word_rects.clear();
                                            state.selected_text.clear();
                                            state.selected_text_page = None;
                                            events.push(CanvasEvent::StatusMessage(tr(
                                                "Added Highlight annotation.",
                                            )));
                                        }
                                        Err(e) => {
                                            events.push(CanvasEvent::ErrorMessage(e.to_string()));
                                        }
                                    }
                                }
                                ui.close_menu();
                            }
                            ui.separator();
                            if icons::menu_item(ui, None, &tr("Deselect (Bỏ chọn)"), true).clicked() {
                                state.selected_word_rects.clear();
                                state.selected_text.clear();
                                state.selected_text_page = None;
                                ui.close_menu();
                            }
                        }

                        ContextTarget::Signature(sig) => {
                            if icons::menu_item(
                                ui,
                                Some(IconKind::Signature),
                                &tr("Signature Properties... (Thuộc tính chữ ký số)"),
                                true,
                            )
                            .clicked()
                            {
                                events.push(CanvasEvent::InspectSignature(sig.clone()));
                                ui.close_menu();
                            }
                            if let Some(cert) = &sig.cert_details
                                && icons::menu_item(
                                    ui,
                                    Some(IconKind::Certificate),
                                    &tr("View Certificate... (Xem chứng thư số)"),
                                    true,
                                )
                                .clicked()
                            {
                                events.push(CanvasEvent::ViewCertificate(cert.clone()));
                                ui.close_menu();
                            }
                            if icons::menu_item(
                                ui,
                                Some(IconKind::ValidCheck),
                                &tr("Validate Signature (Kiểm tra chữ ký số)"),
                                true,
                            )
                            .clicked()
                            {
                                events.push(CanvasEvent::RevalidateSignature(sig.clone()));
                                ui.close_menu();
                            }
                        }

                        ContextTarget::Annotation(sel) => {
                            if icons::menu_item(
                                ui,
                                Some(IconKind::Copy),
                                &tr("Copy Object (Sao chép)  Ctrl+C"),
                                true,
                            )
                            .clicked()
                            {
                                events.push(CanvasEvent::CopyAnnotation(sel.clone()));
                                ui.close_menu();
                            }
                            if icons::menu_item(
                                ui,
                                Some(IconKind::Paste),
                                &tr("Paste Object (Dán)  Ctrl+V"),
                                state.clipboard_has_object,
                            )
                            .clicked()
                            {
                                events.push(CanvasEvent::PasteAnnotation {
                                    page_index: sel.page_index,
                                    pdf_pt: None,
                                });
                                ui.close_menu();
                            }
                            ui.separator();

                            if sel.subtype == "FreeText" || sel.subtype == "Text" {
                                let edit_lbl = if sel.subtype == "FreeText" {
                                    tr("Edit Text...")
                                } else {
                                    tr("Edit Sticky Note...")
                                };
                                if icons::menu_item(ui, None, &edit_lbl, true).clicked() {
                                    open_inline_editor_for_annot(
                                        state,
                                        sel,
                                        &style.text_border_color,
                                        &mut events,
                                    );
                                    ui.close_menu();
                                }
                                ui.separator();
                                if icons::menu_item(ui, None, &tr("Properties..."), true).clicked() {
                                    events.push(CanvasEvent::EditAnnotProperties(sel.clone()));
                                    ui.close_menu();
                                }
                                if icons::menu_item(ui, None, &tr("Delete Annotation (Del)"), true)
                                    .clicked()
                                {
                                    match pdf_engine::delete_annotation_by_index(
                                        &tab.pdf_bytes,
                                        sel.page_index,
                                        sel.annot_index,
                                    ) {
                                        Ok(nb) => {
                                            let _ = tab.apply_edit(nb);
                                            state.selected_annot = None;
                                            events.push(CanvasEvent::StatusMessage(
                                                "Đã xóa chú thích.".to_owned(),
                                            ));
                                        }
                                        Err(e) => events.push(CanvasEvent::ErrorMessage(e.to_string())),
                                    }
                                    ui.close_menu();
                                }
                            } else if sel.subtype == "Stamp" {
                                if icons::menu_item(
                                    ui,
                                    None,
                                    &tr("Delete Stamp / Image (Xóa ảnh)  Del"),
                                    true,
                                )
                                .clicked()
                                {
                                    match pdf_engine::delete_annotation_by_index(
                                        &tab.pdf_bytes,
                                        sel.page_index,
                                        sel.annot_index,
                                    ) {
                                        Ok(nb) => {
                                            let _ = tab.apply_edit(nb);
                                            state.selected_annot = None;
                                            events.push(CanvasEvent::StatusMessage(
                                                "Đã xóa con dấu / hình ảnh.".to_owned(),
                                            ));
                                        }
                                        Err(e) => events.push(CanvasEvent::ErrorMessage(e.to_string())),
                                    }
                                    ui.close_menu();
                                }
                            } else {
                                if icons::menu_item(ui, None, &tr("Properties..."), true).clicked() {
                                    events.push(CanvasEvent::EditAnnotProperties(sel.clone()));
                                    ui.close_menu();
                                }
                                ui.separator();
                                if icons::menu_item(ui, None, &tr("Delete Annotation (Del)"), true)
                                    .clicked()
                                {
                                    match pdf_engine::delete_annotation_by_index(
                                        &tab.pdf_bytes,
                                        sel.page_index,
                                        sel.annot_index,
                                    ) {
                                        Ok(nb) => {
                                            let _ = tab.apply_edit(nb);
                                            state.selected_annot = None;
                                            events.push(CanvasEvent::StatusMessage(
                                                "Đã xóa chú thích.".to_owned(),
                                            ));
                                        }
                                        Err(e) => events.push(CanvasEvent::ErrorMessage(e.to_string())),
                                    }
                                    ui.close_menu();
                                }
                            }
                        }

                        ContextTarget::Document {
                            page_index,
                            pdf_pt,
                            link,
                            has_clipboard_image,
                        } => {
                            if let Some(lnk) = link {
                                if icons::menu_item(ui, None, &tr("Open Link"), true).clicked() {
                                    match lnk {
                                        LinkTarget::Uri(url) => {
                                            let _ = open::that(url);
                                            events.push(CanvasEvent::StatusMessage(format!(
                                                "{} {}",
                                                tr("Opened link:"),
                                                url
                                            )));
                                        }
                                        LinkTarget::InternalPage { page, .. } => {
                                            tab.go_to_page(*page);
                                            events.push(CanvasEvent::StatusMessage(format!(
                                                "{} {}",
                                                tr("Navigated to page"),
                                                page + 1
                                            )));
                                        }
                                        LinkTarget::RemoteFile { path } => {
                                            events.push(CanvasEvent::OpenExternalFile(path.clone()));
                                        }
                                    }
                                    ui.close_menu();
                                }
                                if let LinkTarget::Uri(url) = lnk
                                    && icons::menu_item(ui, None, &tr("Copy Link Address"), true)
                                        .clicked()
                                {
                                    ui.ctx().copy_text(url.clone());
                                    events.push(CanvasEvent::StatusMessage(tr(
                                        "Link address copied to clipboard.",
                                    )));
                                    ui.close_menu();
                                }
                                ui.separator();
                            }

                            let can_paste_obj =
                                state.clipboard_has_object && !tab.pages.is_empty();
                            if icons::menu_item(
                                ui,
                                Some(IconKind::Paste),
                                &tr("Paste Copied Object (Dán đối tượng)  Ctrl+V"),
                                can_paste_obj,
                            )
                            .clicked()
                            {
                                events.push(CanvasEvent::PasteAnnotation {
                                    page_index: *page_index,
                                    pdf_pt: *pdf_pt,
                                });
                                ui.close_menu();
                            }

                            let can_paste = *has_clipboard_image && !tab.pages.is_empty();
                            if icons::menu_item(
                                ui,
                                Some(IconKind::Paste),
                                &tr("Paste Image from Clipboard (Dán ảnh)  Ctrl+V"),
                                can_paste,
                            )
                            .clicked()
                            {
                                events.push(CanvasEvent::PasteClipboardImage {
                                    page_index: *page_index,
                                    pdf_pt: *pdf_pt,
                                });
                                ui.close_menu();
                            }
                            ui.separator();

                            if icons::menu_item(
                                ui,
                                Some(IconKind::Copy),
                                &tr("Copy Selected Text  Ctrl+C"),
                                true,
                            )
                            .clicked()
                            {
                                if !state.selected_text.is_empty() {
                                    ui.ctx().copy_text(state.selected_text.clone());
                                    events.push(CanvasEvent::ClearAnnotationClipboard);
                                    events.push(CanvasEvent::StatusMessage(
                                        tr("Copied {0} characters to clipboard!").replace(
                                            "{0}",
                                            &state.selected_text.chars().count().to_string(),
                                        ),
                                    ));
                                } else if *page_index < tab.pages.len() {
                                    if let Ok(text) = pdf_engine::extract_page_text(
                                        &tab.pdf_bytes,
                                        *page_index,
                                    ) && !text.is_empty()
                                    {
                                        ui.ctx().copy_text(text);
                                        events.push(CanvasEvent::ClearAnnotationClipboard);
                                        events.push(CanvasEvent::StatusMessage(tr(
                                            "Page text copied to clipboard!",
                                        )));
                                    }
                                }
                                ui.close_menu();
                            }
                            ui.separator();

                            if icons::menu_item(ui, Some(IconKind::ZoomIn), &tr("Zoom In"), true)
                                .clicked()
                            {
                                let z = tab.zoom * 1.25;
                                tab.set_zoom(z);
                                ui.close_menu();
                            }
                            if icons::menu_item(ui, Some(IconKind::ZoomOut), &tr("Zoom Out"), true)
                                .clicked()
                            {
                                let z = tab.zoom / 1.25;
                                tab.set_zoom(z);
                                ui.close_menu();
                            }
                            if icons::menu_item(
                                ui,
                                Some(IconKind::ActualSize),
                                &tr("Actual Size (100%)"),
                                true,
                            )
                            .clicked()
                            {
                                tab.set_zoom(1.0);
                                ui.close_menu();
                            }
                        }
                    }

                    // Always append "Document Properties..." at the bottom (matching Python _add_document_properties_action)
                    ui.separator();
                    if icons::menu_item(
                        ui,
                        Some(IconKind::Properties),
                        &tr("Document Properties..."),
                        true,
                    )
                    .clicked()
                    {
                        events.push(CanvasEvent::OpenDocumentProperties);
                        ui.close_menu();
                    }
                });

                // Triple-click & Double-click handling:
                // - SelectText: triple-click selects entire line, double-click selects word (matching Python V1.5)
                // - Digital signature: double-click opens Signature Properties
                // - FreeText / StickyNote ("Text"): re-open inline editor
                // - Drawn shapes & markups (Square, Circle, Line/Arrow, Ink, Highlight, Stamp...):
                //   select the object and open its Properties dialog!
                if response.triple_clicked()
                    && tool == ToolKind::SelectText
                    && let Some(pos) = response.interact_pointer_pos()
                    && let Some((pno, pdf_pt, _)) = hit_test_page(&layouts, canvas_rect, pos, pt_to_px)
                {
                    let words = tab.ensure_words(pno);
                    if let Some(w_idx) = find_word_at_point(words, pdf_pt, 15.0) {
                        let target_line = words[w_idx].line_id;
                        let indices: Vec<usize> = words
                            .iter()
                            .enumerate()
                            .filter(|(_, w)| w.line_id == target_line)
                            .map(|(i, _)| i)
                            .collect();
                        let (text, rects) = words_to_selection(words, &indices);
                        state.selected_annot = None;
                        state.selected_text_page = Some(pno);
                        state.selected_word_rects = rects;
                        state.selected_text = text;
                        if !state.selected_text.is_empty() {
                            events.push(CanvasEvent::StatusMessage(format!(
                                "Đã chọn dòng ({} ký tự). Nhấn Ctrl+C để sao chép.",
                                state.selected_text.chars().count()
                            )));
                        }
                    }
                } else if response.double_clicked()
                    && tool != ToolKind::Eraser
                    && let Some(pos) = response.interact_pointer_pos()
                    && let Some((pno, pdf_pt, _)) = hit_test_page(&layouts, canvas_rect, pos, pt_to_px)
                {
                    if state.inline_editor.is_some() {
                        commit_inline_editor(tab, style, state, false, &mut events);
                    }
                    let mut handled_double = false;
                    if let Some(sig) = sigs_snapshot
                        .iter()
                        .find(|s| s.page_num == pno && s.ui_rect.contains(pdf_pt.0, pdf_pt.1))
                    {
                        events.push(CanvasEvent::InspectSignature(sig.clone()));
                        handled_double = true;
                    }
                    if !handled_double && tool == ToolKind::SelectText {
                        let words = tab.ensure_words(pno);
                        if let Some(w_idx) = find_word_at_point(words, pdf_pt, 15.0) {
                            let (text, rects) = words_to_selection(words, &[w_idx]);
                            state.selected_annot = None;
                            state.selected_text_page = Some(pno);
                            state.selected_word_rects = rects;
                            state.selected_text = text;
                            events.push(CanvasEvent::StatusMessage(format!(
                                "Đã chọn từ: '{}'. Nhấn Ctrl+C để sao chép.",
                                state.selected_text
                            )));
                            handled_double = true;
                        }
                    }
                    if !handled_double {
                        let annots = tab.ensure_annots(pno).to_vec();
                        if let Some(found) = find_annot_at_point(&annots, pdf_pt, pt_to_px) {
                            let sel = SelectedAnnotation::from_info(pno, found);
                            state.selected_annot = Some(sel.clone());
                            if found.subtype == "FreeText" || found.subtype == "Text" {
                                open_inline_editor_for_annot(
                                    state,
                                    &sel,
                                    &style.text_border_color,
                                    &mut events,
                                );
                            } else {
                                events.push(CanvasEvent::EditAnnotProperties(sel));
                            }
                        }
                    }
                } else if response.clicked()
                    && let Some(pos) = response.interact_pointer_pos()
                    && let Some((pno, pdf_pt, _)) = hit_test_page(&layouts, canvas_rect, pos, pt_to_px)
                {
                    if state.inline_editor.is_some() {
                        commit_inline_editor(tab, style, state, false, &mut events);
                    } else {
                        handle_click(
                            tab,
                            tool,
                            style,
                            state,
                            pno,
                            pdf_pt,
                            pt_to_px,
                            &sigs_snapshot,
                            &mut events,
                        );
                    }
                }

                // Drag start handling:
                // 1) Check handles/interior of currently selected annotation FIRST (works in ANY tool!)
                // 2) In Hand tool, dragging directly on an annotation selects & moves it immediately!
                if response.drag_started()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    if state.inline_editor.is_some() {
                        commit_inline_editor(tab, style, state, false, &mut events);
                    }
                    let mut started_annot_drag = false;

                    if let Some(ref sel) = state.selected_annot
                        && let Some(lay) = layouts.iter().find(|l| l.page_index == sel.page_index)
                    {
                        let ps = Rect::from_min_size(
                            canvas_rect.min + vec2(lay.x, lay.y),
                            vec2(lay.width, lay.height),
                        );
                        let sr = pdf_to_screen(ps, sel.cur_rect, pt_to_px);
                        let start_pdf = screen_to_pdf(ps, pos, pt_to_px);
                        if let Some(handle) = hit_test_handle(sr, pos) {
                            state.drag = Some(ActiveDrag::ResizeAnnot {
                                handle,
                                start_pdf,
                                orig_rect: sel.cur_rect,
                            });
                            started_annot_drag = true;
                        } else if sr.expand(4.0).contains(pos) {
                            state.drag = Some(ActiveDrag::MoveAnnot {
                                start_pdf,
                                orig_rect: sel.cur_rect,
                            });
                            started_annot_drag = true;
                        }
                    }

                    if !started_annot_drag
                        && matches!(tool, ToolKind::Hand | ToolKind::Typewriter | ToolKind::TextBox)
                    {
                        if let Some((pno, pdf_pt, _)) = hit_test_page(&layouts, canvas_rect, pos, pt_to_px) {
                            let annots = tab.ensure_annots(pno).to_vec();
                            if let Some(found) = find_annot_at_point(&annots, pdf_pt, pt_to_px)
                                && (tool == ToolKind::Hand || found.subtype == "FreeText")
                            {
                                let sel = SelectedAnnotation::from_info(pno, found);
                                if let Some(ref meta) = sel.freetext_style {
                                    events.push(CanvasEvent::SyncFormattingFromAnnot(meta.clone()));
                                }
                                let orig_rect = sel.cur_rect;
                                state.selected_annot = Some(sel);
                                state.drag = Some(ActiveDrag::MoveAnnot {
                                    start_pdf: pdf_pt,
                                    orig_rect,
                                });
                                started_annot_drag = true;
                            }
                        }
                    }

                    if !started_annot_drag {
                        if tool == ToolKind::Hand {
                            state.selected_annot = None;
                            state.drag = Some(ActiveDrag::Pan { last_pointer: pos });
                        } else if tool == ToolKind::SelectText {
                            let press_pos = ui.input(|i| i.pointer.press_origin()).unwrap_or(pos);
                            if let Some((pno, start_pdf, page_screen)) =
                                hit_test_page(&layouts, canvas_rect, press_pos, pt_to_px)
                                    .or_else(|| hit_test_page(&layouts, canvas_rect, pos, pt_to_px))
                            {
                                state.selected_annot = None;
                                state.selected_word_rects.clear();
                                state.selected_text.clear();
                                state.selected_text_page = None;
                                let start_word =
                                    find_word_at_point(tab.ensure_words(pno), start_pdf, 20.0);
                                let cur_pdf = screen_to_pdf(page_screen, pos, pt_to_px);
                                state.drag = Some(ActiveDrag::SelectText {
                                    page_index: pno,
                                    start_pdf,
                                    start_word,
                                });
                                update_text_selection(
                                    tab,
                                    state,
                                    pno,
                                    start_pdf,
                                    start_word,
                                    cur_pdf,
                                );
                            }
                        } else if let Some((pno, pdf_pt, _)) =
                            hit_test_page(&layouts, canvas_rect, pos, pt_to_px)
                        {
                            state.selected_annot = None;
                            if tool == ToolKind::Pencil {
                                state.drag = Some(ActiveDrag::Pencil {
                                    page_index: pno,
                                    points_pdf: vec![pdf_pt],
                                });
                            } else if !matches!(
                                tool,
                                ToolKind::Typewriter | ToolKind::StickyNote | ToolKind::Eraser
                            ) {
                                state.drag = Some(ActiveDrag::RectDrag {
                                    page_index: pno,
                                    start_pdf: pdf_pt,
                                    cur_pdf: pdf_pt,
                                });
                            }
                        }
                    }
                }

                // Drag update handling
                if response.dragged()
                    && let Some(pos) = response.interact_pointer_pos()
                {
                    let select_drag = if let Some(ActiveDrag::SelectText {
                        page_index,
                        start_pdf,
                        start_word,
                    }) = state.drag
                    {
                        Some((page_index, start_pdf, start_word))
                    } else {
                        None
                    };
                    if let Some((pno, start_pdf, start_word)) = select_drag {
                        if let Some(lay) = layouts.iter().find(|l| l.page_index == pno) {
                            let ps = Rect::from_min_size(
                                canvas_rect.min + vec2(lay.x, lay.y),
                                vec2(lay.width, lay.height),
                            );
                            let cur_pdf = screen_to_pdf(ps, pos, pt_to_px);
                            update_text_selection(tab, state, pno, start_pdf, start_word, cur_pdf);
                        }
                    } else {
                        match state.drag.as_mut() {
                            Some(ActiveDrag::Pan { last_pointer }) => {
                                let delta = pos - *last_pointer;
                                *last_pointer = pos;
                                tab.scroll_offset -= delta;
                                tab.pending_scroll_to_y = Some(tab.scroll_offset.y.max(0.0));
                            }
                            Some(ActiveDrag::MoveAnnot { start_pdf, orig_rect }) => {
                                if let Some(ref mut sel) = state.selected_annot
                                    && let Some(lay) = layouts.iter().find(|l| l.page_index == sel.page_index)
                                {
                                    let ps = Rect::from_min_size(
                                        canvas_rect.min + vec2(lay.x, lay.y),
                                        vec2(lay.width, lay.height),
                                    );
                                    let cur_pdf = screen_to_pdf(ps, pos, pt_to_px);
                                    let dx = cur_pdf.0 - start_pdf.0;
                                    let dy = cur_pdf.1 - start_pdf.1;
                                    let (pw, ph) = tab
                                        .pages
                                        .get(sel.page_index)
                                        .map(|p| (p.width_pt, p.height_pt))
                                        .unwrap_or((595.28, 841.89));
                                    let w = orig_rect.width();
                                    let h = orig_rect.height();
                                    let nx0 = (orig_rect.x0 + dx).clamp(0.0, (pw - w).max(0.0));
                                    let ny0 = (orig_rect.y0 + dy).clamp(0.0, (ph - h).max(0.0));
                                    sel.cur_rect = PdfRect::new(nx0, ny0, nx0 + w, ny0 + h);
                                }
                            }
                            Some(ActiveDrag::ResizeAnnot {
                                handle,
                                start_pdf,
                                orig_rect,
                            }) => {
                                if let Some(ref mut sel) = state.selected_annot
                                    && let Some(lay) = layouts.iter().find(|l| l.page_index == sel.page_index)
                                {
                                    let ps = Rect::from_min_size(
                                        canvas_rect.min + vec2(lay.x, lay.y),
                                        vec2(lay.width, lay.height),
                                    );
                                    let cur_pdf = screen_to_pdf(ps, pos, pt_to_px);
                                    let dx = cur_pdf.0 - start_pdf.0;
                                    let dy = cur_pdf.1 - start_pdf.1;
                                    sel.cur_rect = apply_resize(*orig_rect, *handle, dx, dy);
                                }
                            }
                            Some(ActiveDrag::RectDrag {
                                page_index,
                                cur_pdf,
                                ..
                            }) => {
                                if let Some(lay) = layouts.iter().find(|l| l.page_index == *page_index) {
                                    let ps = Rect::from_min_size(
                                        canvas_rect.min + vec2(lay.x, lay.y),
                                        vec2(lay.width, lay.height),
                                    );
                                    *cur_pdf = screen_to_pdf(ps, pos, pt_to_px);
                                }
                            }
                            Some(ActiveDrag::Pencil {
                                page_index,
                                points_pdf,
                            }) => {
                                if let Some(lay) = layouts.iter().find(|l| l.page_index == *page_index) {
                                    let ps = Rect::from_min_size(
                                        canvas_rect.min + vec2(lay.x, lay.y),
                                        vec2(lay.width, lay.height),
                                    );
                                    let pt = screen_to_pdf(ps, pos, pt_to_px);
                                    if points_pdf
                                        .last()
                                        .is_none_or(|&(lx, ly)| (lx - pt.0).hypot(ly - pt.1) > 1.5)
                                    {
                                        points_pdf.push(pt);
                                    }
                                }
                            }
                            Some(ActiveDrag::SelectText { .. }) | None => {}
                        }
                    }
                }

                // Drag stop handling
                if response.drag_stopped()
                    && let Some(drag) = state.drag.take()
                {
                    handle_drag_finish(tab, tool, style, state, drag, shift_held, &mut events);
                }

                // Inline Vietnamese Typewriter / TextBox / StickyNote floating overlay
                show_inline_editor_overlay(
                    ui,
                    tab,
                    &layouts,
                    canvas_rect,
                    pt_to_px,
                    style,
                    state,
                    &mut events,
                );
            })
        })
        .inner;

    tab.scroll_offset = output.state.offset;
    events
}

// ============================================================================
// Selection Handles & Hit-Testing Helpers (Matching V1.5 Python)
// ============================================================================

fn annot_handles(sr: Rect) -> [(ResizeHandle, Rect); 8] {
    let hs = 7.0_f32;
    let half = hs * 0.5;
    let mk = |cx: f32, cy: f32| Rect::from_min_size(pos2(cx - half, cy - half), vec2(hs, hs));
    [
        (ResizeHandle::Tl, mk(sr.left(), sr.top())),
        (ResizeHandle::T, mk(sr.center().x, sr.top())),
        (ResizeHandle::Tr, mk(sr.right(), sr.top())),
        (ResizeHandle::R, mk(sr.right(), sr.center().y)),
        (ResizeHandle::Br, mk(sr.right(), sr.bottom())),
        (ResizeHandle::B, mk(sr.center().x, sr.bottom())),
        (ResizeHandle::Bl, mk(sr.left(), sr.bottom())),
        (ResizeHandle::L, mk(sr.left(), sr.center().y)),
    ]
}

fn draw_selection_handles(painter: &egui::Painter, sr: Rect) {
    let blue = Color32::from_rgb(0x00, 0x78, 0xD7);
    painter.rect_stroke(sr, 0.0, Stroke::new(1.2_f32, blue), egui::StrokeKind::Outside);
    for (_, hr) in annot_handles(sr) {
        painter.rect_filled(hr, 0.0, Color32::WHITE);
        painter.rect_stroke(hr, 0.0, Stroke::new(1.2_f32, blue), egui::StrokeKind::Inside);
    }
}

fn hit_test_handle(sr: Rect, pos: Pos2) -> Option<ResizeHandle> {
    for (h, hr) in annot_handles(sr) {
        if hr.expand(3.0).contains(pos) {
            return Some(h);
        }
    }
    None
}

fn apply_resize(orig: PdfRect, handle: ResizeHandle, dx: f32, dy: f32) -> PdfRect {
    let min_dim = 8.0_f32;
    let mut x0 = orig.x0;
    let mut y0 = orig.y0;
    let mut x1 = orig.x1;
    let mut y1 = orig.y1;

    match handle {
        ResizeHandle::Tl => {
            x0 = (orig.x0 + dx).min(orig.x1 - min_dim);
            y0 = (orig.y0 + dy).min(orig.y1 - min_dim);
        }
        ResizeHandle::T => {
            y0 = (orig.y0 + dy).min(orig.y1 - min_dim);
        }
        ResizeHandle::Tr => {
            x1 = (orig.x1 + dx).max(orig.x0 + min_dim);
            y0 = (orig.y0 + dy).min(orig.y1 - min_dim);
        }
        ResizeHandle::R => {
            x1 = (orig.x1 + dx).max(orig.x0 + min_dim);
        }
        ResizeHandle::Br => {
            x1 = (orig.x1 + dx).max(orig.x0 + min_dim);
            y1 = (orig.y1 + dy).max(orig.y0 + min_dim);
        }
        ResizeHandle::B => {
            y1 = (orig.y1 + dy).max(orig.y0 + min_dim);
        }
        ResizeHandle::Bl => {
            x0 = (orig.x0 + dx).min(orig.x1 - min_dim);
            y1 = (orig.y1 + dy).max(orig.y0 + min_dim);
        }
        ResizeHandle::L => {
            x0 = (orig.x0 + dx).min(orig.x1 - min_dim);
        }
    }
    PdfRect::new(x0.max(0.0), y0.max(0.0), x1.max(min_dim), y1.max(min_dim))
}

fn seg_point_dist(pt: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let vx = b.0 - a.0;
    let vy = b.1 - a.1;
    let wx = pt.0 - a.0;
    let wy = pt.1 - a.1;
    let len_sq = vx * vx + vy * vy;
    let t = if len_sq > 1e-5 {
        ((wx * vx + wy * vy) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = pt.0 - (a.0 + t * vx);
    let dy = pt.1 - (a.1 + t * vy);
    (dx * dx + dy * dy).sqrt()
}

fn find_annot_at_point<'a>(
    annots: &'a [PageAnnotInfo],
    pdf_pt: (f32, f32),
    pt_to_px: f32,
) -> Option<&'a PageAnnotInfo> {
    let pad_pt = (6.0 / pt_to_px).max(4.0);
    for a in annots.iter().rev() {
        if let Some(ref ldr) = a.freetext_style.as_ref().and_then(|m| m.leader.as_ref()) {
            let tol = (7.0 / pt_to_px).max(5.0) + ldr.line_width * 0.5;
            if seg_point_dist(pdf_pt, ldr.tip, ldr.knee) <= tol
                || seg_point_dist(pdf_pt, ldr.knee, ldr.end) <= tol
            {
                return Some(a);
            }
            // Also hit-test the text label area beside `ldr.end`
            let fs = a
                .freetext_style
                .as_ref()
                .map(|m| m.font_size)
                .unwrap_or(12.0);
            let points_right = if (ldr.end.0 - ldr.knee.0).abs() > 0.5 {
                ldr.end.0 >= ldr.knee.0
            } else {
                ldr.end.0 >= ldr.tip.0
            };
            let text_rect = if points_right {
                PdfRect::new(
                    ldr.end.0 - 2.0,
                    ldr.end.1 - fs * 0.9 - pad_pt,
                    a.ui_rect.x1 + pad_pt,
                    a.ui_rect.y1.min(ldr.end.1 + fs * 3.0 + pad_pt),
                )
            } else {
                PdfRect::new(
                    a.ui_rect.x0 - pad_pt,
                    ldr.end.1 - fs * 0.9 - pad_pt,
                    ldr.end.0 + 2.0,
                    a.ui_rect.y1.min(ldr.end.1 + fs * 3.0 + pad_pt),
                )
            };
            if text_rect.contains(pdf_pt.0, pdf_pt.1) {
                return Some(a);
            }
            continue;
        }

        let mut r = a.ui_rect;
        if a.subtype == "Text" {
            let min_pt = (26.0 / pt_to_px).max(16.0);
            let cx = (r.x0 + r.x1) * 0.5;
            let cy = (r.y0 + r.y1) * 0.5;
            let hw = (r.width() * 0.5).max(min_pt * 0.5);
            let hh = (r.height() * 0.5).max(min_pt * 0.5);
            r = PdfRect::new(cx - hw, cy - hh, cx + hw, cy + hh);
        } else {
            r = PdfRect::new(r.x0 - pad_pt, r.y0 - pad_pt, r.x1 + pad_pt, r.y1 + pad_pt);
        }
        if r.contains(pdf_pt.0, pdf_pt.1) {
            return Some(a);
        }
    }
    None
}

fn pdf_to_screen(page_screen: Rect, r: PdfRect, pt_to_px: f32) -> Rect {
    Rect::from_min_max(
        page_screen.min + vec2(r.x0 * pt_to_px, r.y0 * pt_to_px),
        page_screen.min + vec2(r.x1 * pt_to_px, r.y1 * pt_to_px),
    )
}

fn screen_to_pdf(page_screen: Rect, pos: Pos2, pt_to_px: f32) -> (f32, f32) {
    let rel = pos - page_screen.min;
    ((rel.x / pt_to_px).max(0.0), (rel.y / pt_to_px).max(0.0))
}

fn hit_test_page(
    layouts: &[PageLayoutRect],
    canvas_rect: Rect,
    pos: Pos2,
    pt_to_px: f32,
) -> Option<(usize, (f32, f32), Rect)> {
    for lay in layouts {
        let ps = Rect::from_min_size(
            canvas_rect.min + vec2(lay.x, lay.y),
            vec2(lay.width, lay.height),
        );
        if ps.contains(pos) {
            return Some((lay.page_index, screen_to_pdf(ps, pos, pt_to_px), ps));
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn handle_click(
    tab: &mut DocumentTab,
    tool: ToolKind,
    style: &ToolStyle,
    state: &mut CanvasState,
    page_index: usize,
    pdf_pt: (f32, f32),
    pt_to_px: f32,
    sigs: &[SignatureInfo],
    events: &mut Vec<CanvasEvent>,
) {
    match tool {
        ToolKind::Hand | ToolKind::SelectText => {
            // 1. In Hand tool, check editable annotation selection first (matches V1.5 Python!)
            //    In SelectText tool, let the user sweep/click text freely without grabbing annotations.
            if tool == ToolKind::Hand {
                let annots = tab.ensure_annots(page_index).to_vec();
                if let Some(found) = find_annot_at_point(&annots, pdf_pt, pt_to_px) {
                    let sel = SelectedAnnotation::from_info(page_index, found);
                    if let Some(ref meta) = sel.freetext_style {
                        events.push(CanvasEvent::SyncFormattingFromAnnot(meta.clone()));
                    }
                    let hint = if sel.subtype == "FreeText" || sel.subtype == "Text" {
                        "kéo để di chuyển, kéo 8 nút góc để đổi kích thước, nhấp đúp để sửa chữ, Del để xóa"
                    } else {
                        "kéo để di chuyển, kéo 8 nút góc để đổi kích thước, nhấp đúp để xem thuộc tính, Del để xóa"
                    };
                    events.push(CanvasEvent::StatusMessage(format!(
                        "Đã chọn {} ({hint}).",
                        sel.subtype
                    )));
                    state.selected_annot = Some(sel);
                    return;
                }
            }
            state.selected_annot = None;
            if tool == ToolKind::SelectText {
                state.selected_word_rects.clear();
                state.selected_text.clear();
                state.selected_text_page = None;
            }

            // 2. Check digital signature hit
            for sig in sigs {
                if sig.page_num == page_index && sig.ui_rect.contains(pdf_pt.0, pdf_pt.1) {
                    events.push(CanvasEvent::InspectSignature(sig.clone()));
                    return;
                }
            }

            // 3. Check V1.5 PDF links & plain URLs
            let links = tab.ensure_links(page_index).to_vec();
            for lnk in links {
                if lnk.rect.contains(pdf_pt.0, pdf_pt.1) {
                    match lnk.target {
                        LinkTarget::Uri(url) => {
                            if open::that(&url).is_ok() {
                                events.push(CanvasEvent::StatusMessage(format!(
                                    "{} {}",
                                    tr("Opened link:"),
                                    url
                                )));
                            }
                        }
                        LinkTarget::InternalPage { page, .. } => {
                            tab.go_to_page(page);
                            events.push(CanvasEvent::StatusMessage(format!(
                                "{} {}",
                                tr("Navigated to page"),
                                page + 1
                            )));
                        }
                        LinkTarget::RemoteFile { path } => {
                            events.push(CanvasEvent::OpenExternalFile(path));
                        }
                    }
                    return;
                }
            }
        }
        ToolKind::Typewriter | ToolKind::TextBox => {
            // Clicking an existing FreeText selects it so it can be moved, resized, or double-clicked to edit!
            let annots = tab.ensure_annots(page_index).to_vec();
            if let Some(found) = find_annot_at_point(&annots, pdf_pt, pt_to_px)
                && found.subtype == "FreeText"
            {
                let sel = SelectedAnnotation::from_info(page_index, found);
                if let Some(ref meta) = sel.freetext_style {
                    events.push(CanvasEvent::SyncFormattingFromAnnot(meta.clone()));
                }
                events.push(CanvasEvent::StatusMessage(
                    "Đã chọn khung chữ (kéo để di chuyển/đổi kích thước, nhấp đúp để sửa chữ, Del để xóa)."
                        .to_owned(),
                ));
                state.selected_annot = Some(sel);
                return;
            }
            state.selected_annot = None;
            state.inline_editor = Some(InlineTextEditor::new_empty(
                page_index,
                pdf_pt,
                tool == ToolKind::TextBox,
                style.text_border_color.clone(),
                false,
            ));
        }
        ToolKind::StickyNote => {
            let annots = tab.ensure_annots(page_index).to_vec();
            if let Some(found) = find_annot_at_point(&annots, pdf_pt, pt_to_px) {
                state.selected_annot = Some(SelectedAnnotation::from_info(page_index, found));
                return;
            }
            state.selected_annot = None;
            state.inline_editor = Some(InlineTextEditor::new_empty(
                page_index,
                pdf_pt,
                false,
                "#000000".to_owned(),
                true,
            ));
        }
        ToolKind::Eraser => match pdf_engine::erase_annotation_at(&tab.pdf_bytes, page_index, pdf_pt.0, pdf_pt.1) {
            Ok(Some(new_bytes)) => {
                state.selected_annot = None;
                if let Err(e) = tab.apply_edit(new_bytes) {
                    events.push(CanvasEvent::ErrorMessage(e.to_string()));
                } else {
                    events.push(CanvasEvent::StatusMessage(tr("Annotation removed.")));
                }
            }
            Ok(None) => {}
            Err(e) => events.push(CanvasEvent::ErrorMessage(e.to_string())),
        },
        ToolKind::Stamp => {
            let rect = PdfRect::new(pdf_pt.0, pdf_pt.1, pdf_pt.0 + 145.0, pdf_pt.1 + 42.0);
            match pdf_engine::add_stamp_annotation(
                &tab.pdf_bytes,
                page_index,
                rect,
                &style.stamp_name,
                &style.stroke_color,
            ) {
                Ok(new_bytes) => {
                    let _ = tab.apply_edit(new_bytes);
                    state.selected_annot = None;
                    events.push(CanvasEvent::StatusMessage(format!("Stamp '{}' added.", style.stamp_name)));
                }
                Err(e) => events.push(CanvasEvent::ErrorMessage(e.to_string())),
            }
        }
        ToolKind::ImageSignature => {
            if style.signature_image_path.is_empty() {
                events.push(CanvasEvent::StatusMessage(
                    "Vui lòng chọn ảnh chữ ký qua Tài liệu -> Thêm chữ ký...".to_owned(),
                ));
                return;
            }
            if let Ok(img_bytes) = std::fs::read(&style.signature_image_path) {
                let (w, h) = image::load_from_memory(&img_bytes)
                    .map(|img| {
                        let aspect = (img.width() as f32 / img.height().max(1) as f32).max(0.2);
                        (140.0, 140.0 / aspect)
                    })
                    .unwrap_or((140.0, 60.0));
                let rect = PdfRect::new(pdf_pt.0, pdf_pt.1, pdf_pt.0 + w, pdf_pt.1 + h);
                match pdf_engine::add_image_annotation(&tab.pdf_bytes, page_index, rect, &img_bytes) {
                    Ok(new_bytes) => {
                        let _ = tab.apply_edit(new_bytes);
                        state.selected_annot = None;
                        events.push(CanvasEvent::StatusMessage("Đã chèn ảnh chữ ký.".to_owned()));
                    }
                    Err(e) => events.push(CanvasEvent::ErrorMessage(e.to_string())),
                }
            }
        }
        ToolKind::Leader => {
            state.selected_annot = None;
            let shift_held = false;
            match state.leader_draft.clone() {
                None => {
                    state.leader_draft = Some(LeaderDraft {
                        page_index,
                        tip_pdf: pdf_pt,
                        knee_pdf: None,
                    });
                    events.push(CanvasEvent::StatusMessage(
                        "Đã đặt đầu mũi tên Leader (Bước 1/3). Di chuyển và nhấp chọn điểm gãy khúc (Bước 2/3)."
                            .to_owned(),
                    ));
                }
                Some(draft) if draft.page_index != page_index => {
                    state.leader_draft = Some(LeaderDraft {
                        page_index,
                        tip_pdf: pdf_pt,
                        knee_pdf: None,
                    });
                    events.push(CanvasEvent::StatusMessage(
                        "Đã đặt lại đầu mũi tên Leader trên trang mới (Bước 1/3).".to_owned(),
                    ));
                }
                Some(mut draft) => match draft.knee_pdf {
                    None => {
                        let mut knee = constrain_leader_knee(draft.tip_pdf, pdf_pt, shift_held);
                        if (knee.0 - draft.tip_pdf.0).hypot(knee.1 - draft.tip_pdf.1) < 4.0 {
                            knee = (draft.tip_pdf.0 + 28.0, (draft.tip_pdf.1 - 36.0).max(8.0));
                        }
                        draft.knee_pdf = Some(knee);
                        state.leader_draft = Some(draft);
                        events.push(CanvasEvent::StatusMessage(
                            "Đã chọn điểm gãy khúc (Bước 2/3). Kéo sang ngang và nhấp để đặt chữ ghi chú Leader (Bước 3/3)."
                                .to_owned(),
                        ));
                    }
                    Some(knee) => {
                        state.leader_draft = None;
                        let end_x = if (pdf_pt.0 - knee.0).abs() < 4.0 {
                            if knee.0 >= draft.tip_pdf.0 {
                                knee.0 + 48.0
                            } else {
                                (knee.0 - 48.0).max(10.0)
                            }
                        } else {
                            pdf_pt.0
                        };
                        let ldr = LeaderSpec {
                            tip: draft.tip_pdf,
                            knee,
                            end: (end_x, knee.1),
                            line_width: style.line_width.clamp(0.8, 8.0),
                        };
                        open_leader_inline_editor(
                            state,
                            page_index,
                            ldr,
                            style.font_size,
                            &style.text_border_color,
                        );
                        events.push(CanvasEvent::StatusMessage(
                            "Nhập nội dung ghi chú Leader (Shift+Enter hoặc Xong để hoàn tất, Esc để hủy)."
                                .to_owned(),
                        ));
                    }
                },
            }
        }
        _ => {}
    }
}

/// Draw a Leader preview (`tip` with sharp filled arrowhead <- `knee` --- `end`) on screen.
#[allow(clippy::too_many_arguments)]
fn draw_leader_preview(
    painter: &egui::Painter,
    page_screen: Rect,
    pt_to_px: f32,
    tip_pdf: (f32, f32),
    knee_pdf: (f32, f32),
    end_pdf: Option<(f32, f32)>,
    stroke_w: f32,
    col: Color32,
) {
    let p0 = page_screen.min + vec2(tip_pdf.0 * pt_to_px, tip_pdf.1 * pt_to_px);
    let p1 = page_screen.min + vec2(knee_pdf.0 * pt_to_px, knee_pdf.1 * pt_to_px);
    let dir = p0 - p1;
    let dist = dir.length();
    if dist > 2.0 {
        let u = dir / dist;
        let head_len = (stroke_w * 5.2).clamp(8.5 * pt_to_px / 1.33, 26.0).min(dist * 0.85);
        let head_w = head_len * 0.38;
        let stem_start = p0 - u * (head_len * 0.72);
        let base = p0 - u * head_len;
        let perp = vec2(-u.y, u.x) * head_w;
        painter.line_segment([stem_start, p1], Stroke::new(stroke_w, col));
        painter.add(egui::Shape::convex_polygon(
            vec![p0, base + perp, base - perp],
            col,
            Stroke::NONE,
        ));
    }
    if let Some(ep) = end_pdf {
        let p2 = page_screen.min + vec2(ep.0 * pt_to_px, ep.1 * pt_to_px);
        if (p2 - p1).length() > 1.0 {
            painter.line_segment([p1, p2], Stroke::new(stroke_w, col));
        }
    }
}

/// Optional Shift constraint for Leader's inclined segment (snaps to 45° increments).
pub fn constrain_leader_knee(
    tip: (f32, f32),
    cur: (f32, f32),
    shift_held: bool,
) -> (f32, f32) {
    if !shift_held {
        return cur;
    }
    let dx = cur.0 - tip.0;
    let dy = cur.1 - tip.1;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return cur;
    }
    let angle = dy.atan2(dx);
    let step = std::f32::consts::FRAC_PI_4;
    let snapped = (angle / step).round() * step;
    (
        (tip.0 + len * snapped.cos()).max(0.0),
        (tip.1 + len * snapped.sin()).max(0.0),
    )
}

fn open_leader_inline_editor(
    state: &mut CanvasState,
    page_index: usize,
    ldr: LeaderSpec,
    font_size: f32,
    border_color: &str,
) {
    let points_right = if (ldr.end.0 - ldr.knee.0).abs() > 0.5 {
        ldr.end.0 >= ldr.knee.0
    } else {
        ldr.end.0 >= ldr.tip.0
    };
    let anchor_x = if points_right {
        ldr.end.0 + 6.0
    } else {
        (ldr.end.0 - 180.0).max(4.0)
    };
    let anchor_y = (ldr.end.1 - font_size * 0.72).max(2.0);
    let mut ed = InlineTextEditor::new_empty(
        page_index,
        (anchor_x, anchor_y),
        false,
        border_color.to_owned(),
        false,
    );
    ed.leader = Some(ldr);
    state.inline_editor = Some(ed);
}

/// Apply Shift key geometric constraints during drawing:
/// - `Line` / `Arrow`: lock strictly horizontal (0°) or strictly vertical (90°)
/// - `Oval` / `Rect`: lock to a perfect circle / square
pub fn constrain_drag_end(
    tool: ToolKind,
    start: (f32, f32),
    cur: (f32, f32),
    shift_held: bool,
) -> (f32, f32) {
    if !shift_held {
        return cur;
    }
    let dx = cur.0 - start.0;
    let dy = cur.1 - start.1;
    match tool {
        ToolKind::Line | ToolKind::Arrow => {
            if dx.abs() >= dy.abs() {
                (cur.0, start.1)
            } else {
                (start.x_or(start.0), cur.1)
            }
        }
        ToolKind::Oval | ToolKind::Rect => {
            let side = dx.abs().max(dy.abs());
            let sx = if dx < 0.0 { -1.0 } else { 1.0 };
            let sy = if dy < 0.0 { -1.0 } else { 1.0 };
            ((start.0 + sx * side).max(0.0), (start.1 + sy * side).max(0.0))
        }
        _ => cur,
    }
}

trait TupleFirstF32 {
    fn x_or(self, v: f32) -> f32;
}
impl TupleFirstF32 for (f32, f32) {
    fn x_or(self, v: f32) -> f32 {
        v
    }
}

fn handle_drag_finish(
    tab: &mut DocumentTab,
    tool: ToolKind,
    style: &ToolStyle,
    state: &mut CanvasState,
    drag: ActiveDrag,
    shift_held: bool,
    events: &mut Vec<CanvasEvent>,
) {
    match drag {
        ActiveDrag::Pan { .. } => {}
        ActiveDrag::SelectText { .. } => {
            if !state.selected_text.is_empty() {
                let n_chars = state.selected_text.chars().count();
                let n_words = state.selected_text.split_whitespace().count();
                events.push(CanvasEvent::StatusMessage(format!(
                    "Đã chọn {n_chars} ký tự ({n_words} từ). Nhấn Ctrl+C để sao chép."
                )));
            }
        }
        ActiveDrag::MoveAnnot { orig_rect, .. } | ActiveDrag::ResizeAnnot { orig_rect, .. } => {
            if let Some(ref mut sel) = state.selected_annot {
                let moved = (sel.cur_rect.x0 - orig_rect.x0).abs() > 0.5
                    || (sel.cur_rect.y0 - orig_rect.y0).abs() > 0.5
                    || (sel.cur_rect.x1 - orig_rect.x1).abs() > 0.5
                    || (sel.cur_rect.y1 - orig_rect.y1).abs() > 0.5;
                if moved {
                    match pdf_engine::transform_annotation_rect(
                        &tab.pdf_bytes,
                        sel.page_index,
                        sel.annot_index,
                        sel.cur_rect,
                    ) {
                        Ok(nb) => {
                            if let Err(e) = tab.apply_edit(nb) {
                                events.push(CanvasEvent::ErrorMessage(e.to_string()));
                            } else {
                                sel.orig_rect = sel.cur_rect;
                                events.push(CanvasEvent::StatusMessage(
                                    "Đã cập nhật vị trí / kích thước chú thích.".to_owned(),
                                ));
                            }
                        }
                        Err(e) => {
                            sel.cur_rect = orig_rect;
                            events.push(CanvasEvent::ErrorMessage(e.to_string()));
                        }
                    }
                }
            }
        }
        ActiveDrag::Pencil {
            page_index,
            points_pdf,
        } => {
            if points_pdf.len() >= 2 {
                let spec = ShapeAnnotSpec {
                    kind: ShapeKind::Ink { points: points_pdf },
                    stroke_color_hex: style.stroke_color.clone(),
                    fill_color_hex: None,
                    line_width: style.line_width,
                };
                match pdf_engine::add_shape_annotation(&tab.pdf_bytes, page_index, &spec) {
                    Ok(nb) => {
                        let _ = tab.apply_edit(nb);
                        state.selected_annot = None;
                    }
                    Err(e) => events.push(CanvasEvent::ErrorMessage(e.to_string())),
                }
            }
        }
        ActiveDrag::RectDrag {
            page_index,
            start_pdf,
            cur_pdf,
        } => {
            if tool == ToolKind::Leader {
                match state.leader_draft.clone() {
                    Some(draft) if draft.page_index == page_index && draft.knee_pdf.is_some() => {
                        let knee = draft.knee_pdf.unwrap();
                        state.leader_draft = None;
                        let end_x = if (cur_pdf.0 - knee.0).abs() < 4.0 {
                            if knee.0 >= draft.tip_pdf.0 {
                                knee.0 + 48.0
                            } else {
                                (knee.0 - 48.0).max(10.0)
                            }
                        } else {
                            cur_pdf.0
                        };
                        let ldr = LeaderSpec {
                            tip: draft.tip_pdf,
                            knee,
                            end: (end_x, knee.1),
                            line_width: style.line_width.clamp(0.8, 8.0),
                        };
                        open_leader_inline_editor(
                            state,
                            page_index,
                            ldr,
                            style.font_size,
                            &style.text_border_color,
                        );
                        events.push(CanvasEvent::StatusMessage(
                            "Nhập nội dung ghi chú Leader (Shift+Enter hoặc Xong để hoàn tất, Esc để hủy)."
                                .to_owned(),
                        ));
                    }
                    Some(mut draft) if draft.page_index == page_index => {
                        let knee = constrain_leader_knee(draft.tip_pdf, cur_pdf, shift_held);
                        draft.knee_pdf = Some(knee);
                        state.leader_draft = Some(draft);
                        events.push(CanvasEvent::StatusMessage(
                            "Đã chọn điểm gãy khúc (Bước 2/3). Kéo sang ngang và nhấp để đặt chữ ghi chú Leader (Bước 3/3)."
                                .to_owned(),
                        ));
                    }
                    _ => {
                        let dist = (cur_pdf.0 - start_pdf.0).hypot(cur_pdf.1 - start_pdf.1);
                        if dist >= 6.0 {
                            let knee = constrain_leader_knee(start_pdf, cur_pdf, shift_held);
                            state.leader_draft = Some(LeaderDraft {
                                page_index,
                                tip_pdf: start_pdf,
                                knee_pdf: Some(knee),
                            });
                            events.push(CanvasEvent::StatusMessage(
                                "Đã chọn điểm gãy khúc (Bước 2/3). Kéo sang ngang và nhấp để đặt chữ ghi chú Leader (Bước 3/3)."
                                    .to_owned(),
                            ));
                        } else {
                            state.leader_draft = Some(LeaderDraft {
                                page_index,
                                tip_pdf: start_pdf,
                                knee_pdf: None,
                            });
                            events.push(CanvasEvent::StatusMessage(
                                "Đã đặt đầu mũi tên Leader (Bước 1/3). Di chuyển và nhấp chọn điểm gãy khúc (Bước 2/3)."
                                    .to_owned(),
                            ));
                        }
                    }
                }
                return;
            }
            let eff_end = constrain_drag_end(tool, start_pdf, cur_pdf, shift_held);
            let rect = PdfRect::new(start_pdf.0, start_pdf.1, eff_end.0, eff_end.1);
            if tool == ToolKind::TextBox {
                state.selected_annot = None;
                let mut ed = InlineTextEditor::new_empty(
                    page_index,
                    (rect.x0, rect.y0),
                    true,
                    style.text_border_color.clone(),
                    false,
                );
                if rect.width() >= 20.0 && rect.height() >= 14.0 {
                    ed.initial_rect = Some(rect);
                }
                state.inline_editor = Some(ed);
                return;
            }
            if rect.width() < 4.0 && rect.height() < 4.0 {
                return;
            }
            match tool {
                ToolKind::Snapshot => {
                    copy_snapshot_to_clipboard(tab, page_index, rect, events);
                }
                ToolKind::UsbSignBox => {
                    events.push(CanvasEvent::UsbSignBoxDrawn {
                        page_index,
                        ui_rect: rect,
                    });
                }
                ToolKind::Highlight | ToolKind::Underline | ToolKind::Strikeout => {
                    let words = tab.ensure_words(page_index);
                    let sel_indices: Vec<usize> = words
                        .iter()
                        .enumerate()
                        .filter(|(_, w)| w.rect.intersects(&rect))
                        .map(|(i, _)| i)
                        .collect();
                    let (_, mut target_rects) = words_to_selection(words, &sel_indices);
                    if target_rects.is_empty() {
                        target_rects.push(rect);
                    }
                    let (kind, col) = match tool {
                        ToolKind::Highlight => (MarkupKind::Highlight, &style.highlight_color),
                        ToolKind::Underline => (MarkupKind::Underline, &style.underline_color),
                        _ => (MarkupKind::Strikeout, &style.strikeout_color),
                    };
                    match pdf_engine::add_markup_annotation(
                        &tab.pdf_bytes,
                        page_index,
                        kind,
                        &target_rects,
                        col,
                        style.line_width,
                    ) {
                        Ok(nb) => {
                            let _ = tab.apply_edit(nb);
                            state.selected_annot = None;
                        }
                        Err(e) => events.push(CanvasEvent::ErrorMessage(e.to_string())),
                    }
                }
                ToolKind::Line | ToolKind::Arrow => {
                    let spec = ShapeAnnotSpec {
                        kind: ShapeKind::Line {
                            start: start_pdf,
                            end: eff_end,
                            arrow: tool == ToolKind::Arrow,
                        },
                        stroke_color_hex: style.stroke_color.clone(),
                        fill_color_hex: None,
                        line_width: style.line_width,
                    };
                    if let Ok(nb) = pdf_engine::add_shape_annotation(&tab.pdf_bytes, page_index, &spec) {
                        let _ = tab.apply_edit(nb);
                        state.selected_annot = None;
                    }
                }
                ToolKind::Rect | ToolKind::Oval => {
                    let spec = ShapeAnnotSpec {
                        kind: if tool == ToolKind::Rect {
                            ShapeKind::Rect { rect }
                        } else {
                            ShapeKind::Oval { rect }
                        },
                        stroke_color_hex: style.stroke_color.clone(),
                        fill_color_hex: Some(style.fill_color.clone()),
                        line_width: style.line_width,
                    };
                    if let Ok(nb) = pdf_engine::add_shape_annotation(&tab.pdf_bytes, page_index, &spec) {
                        let _ = tab.apply_edit(nb);
                        state.selected_annot = None;
                    }
                }
                ToolKind::Stamp => {
                    if let Ok(nb) = pdf_engine::add_stamp_annotation(
                        &tab.pdf_bytes,
                        page_index,
                        rect,
                        &style.stamp_name,
                        &style.stroke_color,
                    ) {
                        let _ = tab.apply_edit(nb);
                        state.selected_annot = None;
                    }
                }
                ToolKind::ImageSignature => {
                    if let Ok(img_bytes) = std::fs::read(&style.signature_image_path)
                        && let Ok(nb) =
                            pdf_engine::add_image_annotation(&tab.pdf_bytes, page_index, rect, &img_bytes)
                    {
                        let _ = tab.apply_edit(nb);
                        state.selected_annot = None;
                    }
                }
                _ => {}
            }
        }
    }
}

fn copy_snapshot_to_clipboard(
    tab: &DocumentTab,
    page_index: usize,
    ui_rect: PdfRect,
    events: &mut Vec<CanvasEvent>,
) {
    let Some(pinfo) = tab.pages.get(page_index) else {
        return;
    };
    let dpi_scale = 2.5_f32;
    let full_w = ((pinfo.width_pt * dpi_scale).round() as u32).clamp(64, 3200);
    let full_h = ((pinfo.height_pt * dpi_scale).round() as u32).clamp(64, 3200);
    let Ok(rendered) = pdf_engine::render_page_rgba(&tab.pdf_bytes, page_index, full_w, full_h) else {
        events.push(CanvasEvent::ErrorMessage(
            "Không thể chụp vùng PDF (cần PDFium).".to_owned(),
        ));
        return;
    };

    let sx = rendered.width as f32 / pinfo.width_pt.max(1.0);
    let sy = rendered.height as f32 / pinfo.height_pt.max(1.0);
    let x0 = ((ui_rect.x0 * sx).floor() as usize).min(rendered.width.saturating_sub(1));
    let y0 = ((ui_rect.y0 * sy).floor() as usize).min(rendered.height.saturating_sub(1));
    let x1 = ((ui_rect.x1 * sx).ceil() as usize).clamp(x0 + 1, rendered.width);
    let y1 = ((ui_rect.y1 * sy).ceil() as usize).clamp(y0 + 1, rendered.height);
    let cw = x1 - x0;
    let ch = y1 - y0;

    let mut cropped = Vec::with_capacity(cw * ch * 4);
    for row in y0..y1 {
        let start = (row * rendered.width + x0) * 4;
        let end = start + cw * 4;
        cropped.extend_from_slice(&rendered.rgba[start..end]);
    }

    match clipboard_set_image(cw, ch, cropped) {
        Ok(()) => {
            events.push(CanvasEvent::ClearAnnotationClipboard);
            events.push(CanvasEvent::StatusMessage(format!(
                "Đã chụp vùng ({cw}x{ch} px) vào Clipboard. Nhấn Ctrl+V hoặc chuột phải để dán."
            )));
        }
        Err(e) => events.push(CanvasEvent::ErrorMessage(format!("Lỗi Clipboard: {e}"))),
    }
}

/// Find the closest word index to PDF point `pt` (exact hit first, then Euclidean distance <= `max_dist`),
/// matching Python V1.5 `PDFCanvas.find_word_at_point`.
pub fn find_word_at_point(words: &[WordBox], pt: (f32, f32), max_dist: f32) -> Option<usize> {
    if words.is_empty() {
        return None;
    }
    for (i, w) in words.iter().enumerate() {
        if w.rect.contains(pt.0, pt.1) {
            return Some(i);
        }
    }
    let mut best_idx = None;
    let mut min_dist = max_dist;
    for (i, w) in words.iter().enumerate() {
        let dx = (w.rect.x0 - pt.0).max(0.0).max(pt.0 - w.rect.x1);
        let dy = (w.rect.y0 - pt.1).max(0.0).max(pt.1 - w.rect.y1);
        let dist = dx.hypot(dy);
        if dist < min_dist {
            min_dist = dist;
            best_idx = Some(i);
        }
    }
    best_idx
}

/// Group selected word indices by `line_id` into continuous per-line bounding rectangles and
/// line-broken text, matching Python V1.5 `PDFCanvas._words_to_selection`.
pub fn words_to_selection(words: &[WordBox], sel_indices: &[usize]) -> (String, Vec<PdfRect>) {
    if sel_indices.is_empty() {
        return (String::new(), Vec::new());
    }
    let mut sorted: Vec<usize> = sel_indices
        .iter()
        .copied()
        .filter(|&i| i < words.len())
        .collect();
    sorted.sort_unstable();
    sorted.dedup();
    if sorted.is_empty() {
        return (String::new(), Vec::new());
    }

    let mut line_order: Vec<usize> = Vec::new();
    let mut line_groups: std::collections::HashMap<usize, Vec<&WordBox>> =
        std::collections::HashMap::new();
    for idx in sorted {
        let w = &words[idx];
        let entry = line_groups.entry(w.line_id).or_insert_with(|| {
            line_order.push(w.line_id);
            Vec::new()
        });
        entry.push(w);
    }

    let mut line_rects = Vec::with_capacity(line_order.len());
    let mut text_lines = Vec::with_capacity(line_order.len());
    for lid in line_order {
        if let Some(mut l_words) = line_groups.remove(&lid) {
            l_words.sort_by(|a, b| a.rect.x0.total_cmp(&b.rect.x0));
            let x0 = l_words
                .iter()
                .map(|w| w.rect.x0)
                .fold(f32::INFINITY, f32::min);
            let y0 = l_words
                .iter()
                .map(|w| w.rect.y0)
                .fold(f32::INFINITY, f32::min);
            let x1 = l_words
                .iter()
                .map(|w| w.rect.x1)
                .fold(f32::NEG_INFINITY, f32::max);
            let y1 = l_words
                .iter()
                .map(|w| w.rect.y1)
                .fold(f32::NEG_INFINITY, f32::max);
            line_rects.push(PdfRect::new(x0, y0, x1, y1));
            let line_txt: Vec<&str> = l_words.iter().map(|w| w.text.as_str()).collect();
            text_lines.push(line_txt.join(" "));
        }
    }

    (text_lines.join("\n"), line_rects)
}

fn update_text_selection(
    tab: &mut DocumentTab,
    state: &mut CanvasState,
    page_index: usize,
    start_pdf: (f32, f32),
    start_word: Option<usize>,
    cur_pdf: (f32, f32),
) {
    let words = tab.ensure_words(page_index);
    if words.is_empty() {
        state.selected_text_page = None;
        state.selected_word_rects.clear();
        state.selected_text.clear();
        return;
    }

    let sel_indices: Vec<usize> = if let Some(sw) = start_word {
        if let Some(cw) = find_word_at_point(words, cur_pdf, 35.0) {
            (sw.min(cw)..=sw.max(cw)).collect()
        } else {
            let sel_rect = PdfRect::new(start_pdf.0, start_pdf.1, cur_pdf.0, cur_pdf.1);
            words
                .iter()
                .enumerate()
                .filter(|(_, w)| w.rect.intersects(&sel_rect))
                .map(|(i, _)| i)
                .collect()
        }
    } else {
        let sel_rect = PdfRect::new(start_pdf.0, start_pdf.1, cur_pdf.0, cur_pdf.1);
        words
            .iter()
            .enumerate()
            .filter(|(_, w)| w.rect.intersects(&sel_rect))
            .map(|(i, _)| i)
            .collect()
    };

    let (text, rects) = words_to_selection(words, &sel_indices);
    if rects.is_empty() {
        state.selected_text_page = None;
        state.selected_word_rects.clear();
        state.selected_text.clear();
    } else {
        state.selected_text_page = Some(page_index);
        state.selected_word_rects = rects;
        state.selected_text = text;
    }
}

pub fn select_all_text_on_page(
    tab: &mut DocumentTab,
    state: &mut CanvasState,
    page_index: usize,
) -> usize {
    let words = tab.ensure_words(page_index);
    if words.is_empty() {
        state.selected_text_page = None;
        state.selected_word_rects.clear();
        state.selected_text.clear();
        return 0;
    }
    let all_indices: Vec<usize> = (0..words.len()).collect();
    let (text, rects) = words_to_selection(words, &all_indices);
    let n_chars = text.chars().count();
    state.selected_text_page = Some(page_index);
    state.selected_word_rects = rects;
    state.selected_text = text;
    n_chars
}

fn annot_tooltip_header(subtype: &str) -> String {
    match subtype {
        "Text" => "Sticky Note".to_owned(),
        "FreeText" => "FreeText".to_owned(),
        "Square" => "Rectangle".to_owned(),
        "Circle" => "Oval".to_owned(),
        "Line" => "Line / Arrow".to_owned(),
        "Ink" => "Pencil".to_owned(),
        "Highlight" => "Highlight".to_owned(),
        "Underline" => "Underline".to_owned(),
        "StrikeOut" => "Strikeout".to_owned(),
        "Stamp" => "Stamp".to_owned(),
        other => other.to_owned(),
    }
}

fn open_inline_editor_for_annot(
    state: &mut CanvasState,
    sel: &SelectedAnnotation,
    default_border_color: &str,
    events: &mut Vec<CanvasEvent>,
) {
    if let Some(ref meta) = sel.freetext_style {
        events.push(CanvasEvent::SyncFormattingFromAnnot(meta.clone()));
    }
    let existing_table = sel
        .freetext_style
        .as_ref()
        .and_then(|m| m.table.clone());
    let show_border = if let Some(ref tbl) = existing_table
        && tbl.table_mode
    {
        tbl.show_grid_border
    } else {
        sel.freetext_style
            .as_ref()
            .is_some_and(|m| m.border_width > 0.0 || m.border_color_hex.is_some())
    };
    let border_color = sel
        .freetext_style
        .as_ref()
        .and_then(|m| m.border_color_hex.clone())
        .filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("transparent"))
        .unwrap_or_else(|| {
            if default_border_color.is_empty() {
                "#000000".to_owned()
            } else {
                default_border_color.to_owned()
            }
        });
    let (text_columns, table_mode, col_spacing_pt, cells, aligns, focus_cell) =
        if let Some(tbl) = existing_table {
            (
                tbl.cols,
                tbl.table_mode,
                tbl.col_spacing_pt,
                tbl.cells,
                tbl.aligns,
                Some((0, 0)),
            )
        } else {
            (0, false, 0.0, Vec::new(), Vec::new(), None)
        };

    let existing_leader = sel
        .freetext_style
        .as_ref()
        .and_then(|m| m.leader.clone());
    let editor_pdf_pos = if let Some(ref ldr) = existing_leader {
        let fs = sel
            .freetext_style
            .as_ref()
            .map(|m| m.font_size)
            .unwrap_or(12.0);
        (ldr.end.0 + 6.0, (ldr.end.1 - fs * 0.72).max(2.0))
    } else {
        (sel.cur_rect.x0, sel.cur_rect.y0)
    };

    state.inline_editor = Some(InlineTextEditor {
        page_index: sel.page_index,
        pdf_pos: editor_pdf_pos,
        initial_rect: if existing_leader.is_some() {
            None
        } else {
            Some(sel.cur_rect)
        },
        editing_annot_index: Some(sel.annot_index),
        text: sel.contents.clone(),
        show_border,
        border_color,
        is_sticky_note: sel.subtype == "Text",
        request_focus: focus_cell.is_none(),
        text_columns,
        table_mode,
        col_spacing_pt,
        cells,
        aligns,
        active_cell: (0, 0),
        focus_cell,
        manual_size: None,
        leader: existing_leader,
    });
}

const EDITOR_CELL_PAD_PT: f32 = 4.0;

/// Compute each column's width in PDF points from its widest line + padding + extra spacing,
/// matching both `pdf_engine.rs` and Python V1.5 (`inline_table_column_widths`).
pub fn compute_table_column_widths_pt(
    widest_lines_pt: &[f32],
    font_size: f32,
    col_spacing_pt: f32,
) -> Vec<f32> {
    let extra = col_spacing_pt.max(0.0);
    let min_col_pt = (font_size * 4.5).max(52.0) + extra;
    widest_lines_pt
        .iter()
        .map(|&w| (w + EDITOR_CELL_PAD_PT * 2.0 + extra).max(min_col_pt))
        .collect()
}

fn build_aligned_galley(
    ui: &egui::Ui,
    text: &str,
    font_id: &FontId,
    color: Color32,
    is_underline: bool,
    is_strikeout: bool,
    halign: egui::Align,
) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::default();
    job.halign = halign;
    job.wrap.max_width = f32::INFINITY;
    let underline = if is_underline {
        Stroke::new((font_id.size * 0.075).max(1.0), color)
    } else {
        Stroke::NONE
    };
    let strikethrough = if is_strikeout {
        Stroke::new((font_id.size * 0.075).max(1.0), color)
    } else {
        Stroke::NONE
    };
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: font_id.clone(),
            color,
            underline,
            strikethrough,
            ..Default::default()
        },
    );
    let mut galley = ui.fonts(|f| f.layout_job(job));
    // egui::TextEdit positions galley_pos using `halign.align_size_within_rect(galley.size(), rect)`
    // assuming galley coordinates start at x = 0. When job.halign is Center/Max, epaint lays rows
    // out around x = 0 (producing negative min.x), which would double-shift and clip the left side!
    // Translating the galley by -galley.rect.min.x keeps every row individually aligned while
    // placing the galley cleanly inside [0 .. galley.size().x].
    let shift_x = -galley.rect.min.x;
    if shift_x.abs() > 0.001 {
        let g = Arc::make_mut(&mut galley);
        let delta = vec2(shift_x, 0.0);
        g.rect = g.rect.translate(delta);
        g.mesh_bounds = g.mesh_bounds.translate(delta);
        for row in &mut g.rows {
            row.rect = row.rect.translate(delta);
            row.visuals.mesh_bounds = row.visuals.mesh_bounds.translate(delta);
            for glyph in &mut row.glyphs {
                glyph.pos.x += shift_x;
            }
            for v in &mut row.visuals.mesh.vertices {
                v.pos.x += shift_x;
            }
        }
    }
    galley
}

fn align_u8_to_egui(align: u8) -> egui::Align {
    match align {
        1 => egui::Align::Center,
        2 => egui::Align::Max,
        _ => egui::Align::Min,
    }
}

fn toolbar_toggle_btn(
    ui: &mut Ui,
    selected: bool,
    text: impl Into<egui::WidgetText>,
    min_size: Vec2,
    tooltip: &str,
) -> egui::Response {
    let bg = if selected {
        Color32::from_rgb(0xCC, 0xE4, 0xF7)
    } else {
        Color32::WHITE
    };
    let border = if selected {
        Color32::from_rgb(0x00, 0x78, 0xD7)
    } else {
        Color32::from_rgb(0xBD, 0xBD, 0xBD)
    };
    ui.add(
        egui::Button::new(text)
            .fill(bg)
            .stroke(Stroke::new(1.0_f32, border))
            .corner_radius(2.0)
            .min_size(min_size),
    )
    .on_hover_text(tooltip)
}

fn toolbar_align_btn(ui: &mut Ui, selected: bool, align_idx: u8, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let bg = if selected {
            Color32::from_rgb(0xCC, 0xE4, 0xF7)
        } else if resp.hovered() {
            Color32::from_rgb(0xE8, 0xF0, 0xFA)
        } else {
            Color32::WHITE
        };
        let border = if selected {
            Color32::from_rgb(0x00, 0x78, 0xD7)
        } else {
            Color32::from_rgb(0xBD, 0xBD, 0xBD)
        };
        let p = ui.painter();
        p.rect_filled(rect, 2.0, bg);
        p.rect_stroke(rect, 2.0, Stroke::new(1.0_f32, border), egui::StrokeKind::Inside);

        let st = Stroke::new(1.4_f32, Color32::from_rgb(0x22, 0x22, 0x22));
        let full_w = 12.0_f32;
        let short_w = 7.5_f32;
        let x_left = rect.left() + 5.0;
        let x_right = rect.right() - 5.0;
        let cx = rect.center().x;
        for (i, is_short) in [(0, false), (1, true), (2, false), (3, true)] {
            let y = rect.top() + 5.5 + (i as f32) * 3.5;
            let w = if is_short { short_w } else { full_w };
            let (x0, x1) = match align_idx {
                1 => (cx - w * 0.5, cx + w * 0.5),
                2 => (x_right - w, x_right),
                _ => (x_left, x_left + w),
            };
            p.line_segment([pos2(x0, y), pos2(x1, y)], st);
        }
    }
    resp.on_hover_text(tooltip)
}

fn draw_dashed_segment(painter: &egui::Painter, a: Pos2, b: Pos2, stroke: Stroke) {
    let delta = b - a;
    let len = delta.length();
    if len < 1.0 {
        return;
    }
    let dir = delta / len;
    let dash = 4.0_f32;
    let gap = 3.0_f32;
    let mut t = 0.0_f32;
    while t < len {
        let t_end = (t + dash).min(len);
        painter.line_segment([a + dir * t, a + dir * t_end], stroke);
        t += dash + gap;
    }
}

fn commit_inline_editor(
    tab: &mut DocumentTab,
    style: &ToolStyle,
    state: &mut CanvasState,
    explicit_commit: bool,
    events: &mut Vec<CanvasEvent>,
) {
    let Some(ed) = state.inline_editor.take() else {
        return;
    };
    if !ed.has_any_content() && !(explicit_commit && ed.leader.is_some()) {
        return;
    }
    let pno = ed.page_index;
    let res = if ed.is_sticky_note {
        if let Some(a_idx) = ed.editing_annot_index {
            pdf_engine::update_annotation_properties(
                &tab.pdf_bytes,
                pno,
                a_idx,
                None,
                None,
                None,
                Some(&ed.text),
            )
        } else {
            pdf_engine::add_sticky_note(&tab.pdf_bytes, pno, ed.pdf_pos, &ed.text, "#FFEB3B")
        }
    } else {
        let is_columns = ed.text_columns >= 2 && !ed.cells.is_empty();
        // Trim trailing completely blank rows (e.g. opened accidentally by Tab)
        let mut clean_cells = ed.cells.clone();
        let mut clean_aligns = ed.aligns.clone();
        if is_columns {
            while clean_cells.len() > 1
                && !clean_cells
                    .last()
                    .is_some_and(|r| r.iter().any(|c| !c.trim().is_empty()))
            {
                clean_cells.pop();
                clean_aligns.pop();
            }
        }
        let plain_text = if is_columns {
            clean_cells
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|c| c.split('\n').filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join(" "))
                        .collect::<Vec<_>>()
                        .join("\t")
                })
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            ed.text.clone()
        };
        let table_spec = if is_columns {
            Some(TableSpec {
                cols: ed.text_columns,
                cells: clean_cells,
                aligns: clean_aligns,
                col_spacing_pt: ed.col_spacing_pt,
                table_mode: ed.table_mode,
                show_grid_border: ed.table_mode && ed.show_border,
            })
        } else {
            None
        };
        let target_rect = ed.initial_rect.unwrap_or_else(|| {
            PdfRect::new(
                ed.pdf_pos.0,
                ed.pdf_pos.1,
                ed.pdf_pos.0 + 180.0,
                ed.pdf_pos.1 + style.font_size * 1.8,
            )
        });
        let outer_border_on = ed.show_border && !ed.table_mode;
        let spec = FreeTextSpec {
            rect: target_rect,
            text: plain_text,
            font_family: style.font_family.clone(),
            font_size: style.font_size,
            is_bold: style.is_bold,
            is_italic: style.is_italic,
            is_underline: style.is_underline,
            is_strikeout: style.is_strikeout,
            align: style.text_align,
            text_color_hex: style.text_color.clone(),
            border_color_hex: if ed.show_border {
                Some(ed.border_color.clone())
            } else {
                None
            },
            fill_color_hex: if outer_border_on || ed.table_mode {
                Some(style.fill_color.clone())
            } else {
                None
            },
            border_width: if outer_border_on {
                style.line_width.max(1.5)
            } else {
                0.0
            },
            table: table_spec,
            leader: ed.leader.clone(),
        };
        if let Some(a_idx) = ed.editing_annot_index {
            pdf_engine::update_freetext_annotation(&tab.pdf_bytes, pno, a_idx, &spec, true)
        } else {
            pdf_engine::add_freetext_annotation(&tab.pdf_bytes, pno, &spec)
        }
    };
    match res {
        Ok(nb) => {
            let _ = tab.apply_edit(nb);
            if let Some(a_idx) = ed.editing_annot_index {
                if let Some(found) = tab
                    .ensure_annots(pno)
                    .iter()
                    .find(|a| a.annot_index == a_idx)
                {
                    state.selected_annot = Some(SelectedAnnotation::from_info(pno, found));
                }
            } else if !ed.is_sticky_note {
                if let Some(found) = tab
                    .ensure_annots(pno)
                    .iter()
                    .rev()
                    .find(|a| a.subtype == "FreeText")
                {
                    state.selected_annot = Some(SelectedAnnotation::from_info(pno, found));
                } else {
                    state.selected_annot = None;
                }
            } else {
                state.selected_annot = None;
            }
            events.push(CanvasEvent::StatusMessage(
                "Đã cập nhật văn bản vào PDF.".to_owned(),
            ));
        }
        Err(e) => events.push(CanvasEvent::ErrorMessage(e.to_string())),
    }
}

fn vector_confirm_button(ui: &mut Ui, with_label: bool, tooltip: &str) -> egui::Response {
    let w = if with_label { 56.0 } else { 22.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let bg = if resp.hovered() {
            Color32::from_rgb(56, 142, 60)
        } else {
            Color32::from_rgb(46, 125, 50)
        };
        let p = ui.painter();
        p.rect_filled(rect, 3.0, bg);
        let ck_center = if with_label {
            pos2(rect.left() + 11.0, rect.center().y)
        } else {
            rect.center()
        };
        let st = Stroke::new(2.0_f32, Color32::WHITE);
        p.line_segment([ck_center + vec2(-4.5, 0.5), ck_center + vec2(-1.5, 3.8)], st);
        p.line_segment([ck_center + vec2(-1.5, 3.8), ck_center + vec2(4.5, -3.5)], st);
        if with_label {
            p.text(
                pos2(rect.left() + 20.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                "Xong",
                FontId::proportional(11.5),
                Color32::WHITE,
            );
        }
    }
    resp.on_hover_text(tooltip)
}

fn vector_cancel_button(ui: &mut Ui, tooltip: &str) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let bg = if resp.hovered() {
            Color32::from_rgb(211, 47, 47)
        } else {
            Color32::from_rgb(198, 40, 40)
        };
        let p = ui.painter();
        p.rect_filled(rect, 3.0, bg);
        let c = rect.center();
        let st = Stroke::new(2.0_f32, Color32::WHITE);
        p.line_segment([c + vec2(-4.0, -4.0), c + vec2(4.0, 4.0)], st);
        p.line_segment([c + vec2(4.0, -4.0), c + vec2(-4.0, 4.0)], st);
    }
    resp.on_hover_text(tooltip)
}

#[allow(clippy::too_many_arguments)]
fn show_inline_editor_overlay(
    ui: &mut Ui,
    tab: &mut DocumentTab,
    layouts: &[PageLayoutRect],
    canvas_rect: Rect,
    pt_to_px: f32,
    style: &mut ToolStyle,
    state: &mut CanvasState,
    events: &mut Vec<CanvasEvent>,
) {
    const FONTS: &[&str] = &[
        "Times New Roman",
        "Arial",
        "Calibri",
        "Segoe UI",
        "Tahoma",
        "Courier New",
    ];
    const SIZES: &[u16] = &[8, 9, 10, 11, 12, 14, 16, 18, 20, 24, 28, 36, 48, 72];

    let Some(editor) = state.inline_editor.as_mut() else {
        return;
    };
    let Some(lay) = layouts.iter().find(|l| l.page_index == editor.page_index) else {
        return;
    };

    let font_px = (style.font_size * pt_to_px).clamp(10.0, 120.0);
    let font_id = if editor.is_sticky_note {
        FontId::proportional(13.0)
    } else {
        let fam_key = egui_font_family_key(&style.font_family, style.is_bold, style.is_italic);
        FontId::new(font_px, FontFamily::Name(Arc::from(fam_key)))
    };
    let text_col = if editor.is_sticky_note {
        Color32::BLACK
    } else {
        hex_to_color32(&style.text_color)
    };
    let row_line_h = ui.fonts(|f| f.row_height(&font_id)).max(font_px * 1.25);
    let cell_pad_px = (EDITOR_CELL_PAD_PT * pt_to_px).max(4.0);
    let is_columns = !editor.is_sticky_note && editor.text_columns >= 2 && !editor.cells.is_empty();

    // Pre-measure exact column widths & row heights in pixels so editor matches PDF 1:1
    let (col_widths_pt, col_widths_px, row_heights_px, free_max_line_px) = if is_columns {
        let ncols = editor.text_columns;
        let mut widest_pt = vec![0.0_f32; ncols];
        for row in &editor.cells {
            for (c, cell) in row.iter().take(ncols).enumerate() {
                for line in cell.split('\n') {
                    if !line.is_empty() {
                        let w_px = ui.fonts(|f| {
                            f.layout_no_wrap(line.to_owned(), font_id.clone(), text_col)
                                .size()
                                .x
                        });
                        let w_pt = w_px / pt_to_px.max(0.1);
                        if w_pt > widest_pt[c] {
                            widest_pt[c] = w_pt;
                        }
                    }
                }
            }
        }
        let widths_pt =
            compute_table_column_widths_pt(&widest_pt, style.font_size, editor.col_spacing_pt);
        // Add small caret slack (+10px) so typing at end of line never wraps prematurely
        let widths_px: Vec<f32> = widths_pt
            .iter()
            .map(|&w_pt| (w_pt * pt_to_px + 10.0).max(58.0))
            .collect();
        let min_row_h = (row_line_h * 1.35 + cell_pad_px * 2.0).max(34.0);
        let heights_px: Vec<f32> = editor
            .cells
            .iter()
            .map(|row| {
                let max_lines = row
                    .iter()
                    .map(|c| c.split('\n').count().max(1))
                    .max()
                    .unwrap_or(1);
                ((max_lines as f32) * row_line_h + cell_pad_px * 2.0 + 6.0).max(min_row_h)
            })
            .collect();
        (widths_pt, widths_px, heights_px, 0.0_f32)
    } else {
        let max_line_px = editor
            .text
            .split('\n')
            .map(|line| {
                if line.is_empty() {
                    0.0
                } else {
                    ui.fonts(|f| {
                        f.layout_no_wrap(line.to_owned(), font_id.clone(), text_col)
                            .size()
                            .x
                    })
                }
            })
            .fold(0.0_f32, f32::max);
        (Vec::new(), Vec::new(), Vec::new(), max_line_px)
    };

    let screen = ui.ctx().screen_rect();
    let toolbar_min_w = if editor.is_sticky_note { 260.0 } else { 868.0 };
    let max_panel_w = (screen.width() - 24.0).max(toolbar_min_w);
    let max_body_h = (screen.height() - 160.0).max(120.0);

    let total_table_w: f32 = col_widths_px.iter().sum();
    let total_table_h: f32 = row_heights_px.iter().sum();

    let desired_content_w = if editor.is_sticky_note {
        260.0
    } else if is_columns {
        total_table_w + 14.0
    } else {
        let init_w = editor
            .initial_rect
            .map(|r| r.width() * pt_to_px)
            .unwrap_or(0.0);
        (free_max_line_px + cell_pad_px * 2.0 + 36.0).max(init_w).max(320.0)
    };
    let desired_body_h = if editor.is_sticky_note {
        86.0
    } else if is_columns {
        (total_table_h + 10.0).max(70.0)
    } else {
        let nlines = editor.text.split('\n').count().max(1);
        ((nlines as f32) * row_line_h + cell_pad_px * 2.0 + 18.0).max(74.0)
    };

    let manual_w = editor.manual_size.map_or(0.0, |s| s.x);
    let manual_h = editor.manual_size.map_or(0.0, |s| s.y);
    let panel_w = desired_content_w
        .max(toolbar_min_w)
        .max(manual_w)
        .min(max_panel_w);
    let body_h = desired_body_h.max(manual_h).min(max_body_h);

    let raw_anchor = canvas_rect.min
        + vec2(
            lay.x + editor.pdf_pos.0 * pt_to_px,
            lay.y + editor.pdf_pos.1 * pt_to_px - if editor.is_sticky_note { 0.0 } else { 34.0 },
        );
    let total_est_h = body_h + if editor.is_sticky_note { 16.0 } else { 66.0 };
    let anchor = pos2(
        raw_anchor
            .x
            .clamp(screen.left() + 8.0, (screen.right() - panel_w - 16.0).max(screen.left() + 8.0)),
        raw_anchor
            .y
            .clamp(screen.top() + 8.0, (screen.bottom() - total_est_h - 12.0).max(screen.top() + 8.0)),
    );

    let mut commit = false;
    let mut cancel = false;
    let mut cancel_via_esc = false;
    let mut style_changed = false;

    Area::new(Id::new("inline_vietnamese_editor"))
        .order(Order::Foreground)
        .fixed_pos(anchor)
        .show(ui.ctx(), |ui| {
            let outer_border = if editor.is_sticky_note {
                Color32::from_rgb(210, 160, 20)
            } else {
                Color32::from_rgb(0, 120, 215)
            };

            Frame::NONE
                .fill(Color32::from_rgb(245, 247, 251))
                .stroke(Stroke::new(1.5_f32, outer_border))
                .corner_radius(3.0)
                .inner_margin(4.0)
                .show(ui, |ui| {
                    ui.set_width(panel_w);

                    // Intercept commit/cancel keys BEFORE TextEdit consumes Shift+Enter / Escape
                    if !ui.ctx().memory(|m| m.any_popup_open())
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
                    {
                        cancel = true;
                        cancel_via_esc = true;
                    }
                    if ui.input_mut(|i| {
                        i.consume_key(egui::Modifiers::SHIFT, Key::Enter)
                            || i.consume_key(egui::Modifiers::CTRL, Key::Enter)
                    }) {
                        commit = true;
                    }

                    // Attached inline formatting mini-bar matching Python V1.5!
                    if !editor.is_sticky_note {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;

                            ComboBox::from_id_salt("inline_ed_font")
                                .width(114.0)
                                .selected_text(&style.font_family)
                                .show_ui(ui, |ui| {
                                    for &f in FONTS {
                                        if ui.selectable_label(style.font_family == f, f).clicked() {
                                            style.font_family = f.to_owned();
                                            style_changed = true;
                                        }
                                    }
                                });
                            let cur_sz = style.font_size.round() as u16;
                            ComboBox::from_id_salt("inline_ed_size")
                                .width(42.0)
                                .selected_text(cur_sz.to_string())
                                .show_ui(ui, |ui| {
                                    for &s in SIZES {
                                        if ui.selectable_label(cur_sz == s, s.to_string()).clicked() {
                                            style.font_size = s as f32;
                                            style_changed = true;
                                        }
                                    }
                                });
                            if toolbar_toggle_btn(
                                ui,
                                style.is_bold,
                                RichText::new("B").strong().color(Color32::from_rgb(20, 20, 20)),
                                vec2(22.0, 22.0),
                                "In đậm (Bold)",
                            )
                            .clicked()
                            {
                                style.is_bold = !style.is_bold;
                                style_changed = true;
                            }
                            if toolbar_toggle_btn(
                                ui,
                                style.is_italic,
                                RichText::new("I").italics().color(Color32::from_rgb(20, 20, 20)),
                                vec2(22.0, 22.0),
                                "In nghiêng (Italic)",
                            )
                            .clicked()
                            {
                                style.is_italic = !style.is_italic;
                                style_changed = true;
                            }
                            let mut tc = hex_to_color32(&style.text_color);
                            if ui.color_edit_button_srgba(&mut tc).on_hover_text("Màu chữ").changed() {
                                style.text_color = color32_to_hex(tc);
                                style_changed = true;
                            }
                            if toolbar_toggle_btn(
                                ui,
                                style.is_underline,
                                RichText::new("U").underline().color(Color32::from_rgb(20, 20, 20)),
                                vec2(22.0, 22.0),
                                "Gạch chân (Underline)",
                            )
                            .clicked()
                            {
                                style.is_underline = !style.is_underline;
                                style_changed = true;
                            }
                            if toolbar_toggle_btn(
                                ui,
                                style.is_strikeout,
                                RichText::new("S")
                                    .strikethrough()
                                    .color(Color32::from_rgb(20, 20, 20)),
                                vec2(22.0, 22.0),
                                "Gạch ngang (Strikethrough)",
                            )
                            .clicked()
                            {
                                style.is_strikeout = !style.is_strikeout;
                                style_changed = true;
                            }

                            ui.separator();

                            // Alignment (per active cell in Table mode, or whole text otherwise)
                            let cur_align = if editor.table_mode && editor.text_columns >= 2 {
                                editor
                                    .aligns
                                    .get(editor.active_cell.0)
                                    .and_then(|r| r.get(editor.active_cell.1))
                                    .copied()
                                    .unwrap_or(style.text_align)
                            } else {
                                style.text_align
                            };
                            for (idx, tip) in [
                                (0u8, "Căn trái (Align Left)"),
                                (1, "Căn giữa (Align Center)"),
                                (2, "Căn phải (Align Right)"),
                            ] {
                                if toolbar_align_btn(ui, cur_align == idx, idx, tip).clicked() {
                                    if editor.table_mode && editor.text_columns >= 2 {
                                        if let Some(ar) = editor.aligns.get_mut(editor.active_cell.0)
                                            && let Some(cell_a) = ar.get_mut(editor.active_cell.1)
                                        {
                                            *cell_a = idx;
                                        }
                                    } else {
                                        style.text_align = idx;
                                        for ar in &mut editor.aligns {
                                            for a in ar.iter_mut() {
                                                *a = idx;
                                            }
                                        }
                                        style_changed = true;
                                    }
                                }
                            }

                            ui.separator();

                            // Column layout selector: Tự do / 2 cột / 3 cột / 4 cột
                            let col_label = match editor.text_columns {
                                2 => "2 cột",
                                3 => "3 cột",
                                4 => "4 cột",
                                _ => "Tự do",
                            };
                            ComboBox::from_id_salt("inline_ed_cols")
                                .width(64.0)
                                .selected_text(col_label)
                                .show_ui(ui, |ui| {
                                    for (val, lbl) in [
                                        (0usize, "Tự do"),
                                        (2, "2 cột"),
                                        (3, "3 cột"),
                                        (4, "4 cột"),
                                    ] {
                                        if ui.selectable_label(editor.text_columns == val, lbl).clicked() {
                                            editor.switch_columns(val, style.text_align);
                                        }
                                    }
                                })
                                .response
                                .on_hover_text("Bố cục cột văn bản — nhấn Tab để sang cột kế tiếp");

                            // Clearly bordered Table mode toggle ("Bảng")
                            if toolbar_toggle_btn(
                                ui,
                                editor.table_mode,
                                RichText::new("Bảng").strong().size(11.5).color(Color32::from_rgb(20, 20, 20)),
                                vec2(44.0, 22.0),
                                "Bật chế độ bảng: mỗi ô căn lề riêng, Tab sang ô kế tiếp",
                            )
                            .clicked()
                            {
                                let next = !editor.table_mode;
                                editor.toggle_table_mode(next, style.text_align);
                            }

                            // Column extra width spinbox ("Rộng cột: - [ 20 pt ] +")
                            let cols_enabled = editor.text_columns >= 2;
                            ui.add_enabled_ui(cols_enabled, |ui| {
                                ui.label(RichText::new("Rộng cột:").size(11.5));
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("−").strong())
                                            .min_size(vec2(18.0, 22.0))
                                            .fill(Color32::WHITE)
                                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0xBD, 0xBD, 0xBD)))
                                            .corner_radius(2.0),
                                    )
                                    .on_hover_text("Giảm độ rộng mỗi cột 6 pt")
                                    .clicked()
                                {
                                    editor.col_spacing_pt = (editor.col_spacing_pt - 6.0).max(0.0);
                                }
                                ui.add(
                                    egui::DragValue::new(&mut editor.col_spacing_pt)
                                        .range(0.0..=300.0)
                                        .speed(2.0)
                                        .fixed_decimals(0)
                                        .suffix(" pt"),
                                )
                                .on_hover_text("Tăng độ rộng thêm cho mỗi cột (pt) — kéo hoặc nhấp đúp để gõ");
                                if ui
                                    .add(
                                        egui::Button::new(RichText::new("+").strong())
                                            .min_size(vec2(18.0, 22.0))
                                            .fill(Color32::WHITE)
                                            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(0xBD, 0xBD, 0xBD)))
                                            .corner_radius(2.0),
                                    )
                                    .on_hover_text("Tăng độ rộng mỗi cột 6 pt")
                                    .clicked()
                                {
                                    editor.col_spacing_pt = (editor.col_spacing_pt + 6.0).min(300.0);
                                }
                            });

                            ui.checkbox(&mut editor.show_border, RichText::new("Viền").size(11.5))
                                .on_hover_text(if editor.table_mode {
                                    "Hiện hoặc ẩn đường viền lưới của bảng"
                                } else {
                                    "Bật hoặc tắt khung viền quanh Text Box / FreeText"
                                });

                            ui.add_enabled_ui(editor.show_border, |ui| {
                                let mut bc = hex_to_color32(&editor.border_color);
                                if ui
                                    .color_edit_button_srgba(&mut bc)
                                    .on_hover_text("Màu viền khung chữ / bảng (mặc định đen)")
                                    .changed()
                                {
                                    editor.border_color = color32_to_hex(bc);
                                    style.text_border_color = editor.border_color.clone();
                                    style_changed = true;
                                }
                            });

                            // Push Done/Cancel to the right only when there is slack space so
                            // they can NEVER overlap the "Viền" checkbox on narrow windows!
                            let remaining = (ui.available_width() - 84.0).max(4.0);
                            ui.add_space(remaining);
                            if vector_confirm_button(ui, true, "Hoàn tất nhập chữ (Shift+Enter)").clicked() {
                                commit = true;
                            }
                            if vector_cancel_button(ui, "Hủy (Esc)").clicked() {
                                cancel = true;
                            }
                        });
                        ui.add_space(4.0);
                    }

                    // Full-width WYSIWYG white editing viewport (matching Python Screenshot 1!)
                    let inner_bg = if editor.is_sticky_note {
                        Color32::from_rgb(255, 249, 196)
                    } else if !style.fill_color.eq_ignore_ascii_case("transparent") {
                        hex_to_color32(&style.fill_color)
                    } else {
                        Color32::WHITE
                    };
                    let viewport_stroke = if editor.is_sticky_note {
                        Stroke::NONE
                    } else if !editor.table_mode && editor.show_border {
                        Stroke::new(
                            style.line_width.clamp(1.0, 4.0),
                            hex_to_color32(&editor.border_color),
                        )
                    } else {
                        Stroke::new(1.0_f32, Color32::from_rgb(185, 196, 212))
                    };

                    Frame::NONE
                        .fill(inner_bg)
                        .stroke(viewport_stroke)
                        .inner_margin(2.0)
                        .show(ui, |ui| {
                            ui.set_width((panel_w - 6.0).max(120.0));
                            ui.set_min_height(body_h);

                            if is_columns {
                                // Tab / Shift+Tab navigation across cells (auto-adds row after last cell)
                                let ncols = editor.text_columns;
                                let nrows = editor.cells.len();
                                let tab_dir = ui.input_mut(|i| {
                                    if i.consume_key(egui::Modifiers::NONE, Key::Tab) {
                                        Some(1i32)
                                    } else if i.consume_key(egui::Modifiers::SHIFT, Key::Tab) {
                                        Some(-1i32)
                                    } else {
                                        None
                                    }
                                });
                                if let Some(dir) = tab_dir {
                                    let (ar, ac) = editor.active_cell;
                                    if dir > 0 {
                                        if ac + 1 < ncols {
                                            editor.active_cell = (ar, ac + 1);
                                        } else if ar + 1 < nrows {
                                            editor.active_cell = (ar + 1, 0);
                                        } else {
                                            editor.add_row(style.text_align);
                                            editor.active_cell = (ar + 1, 0);
                                        }
                                    } else if ac > 0 {
                                        editor.active_cell = (ar, ac - 1);
                                    } else if ar > 0 {
                                        editor.active_cell = (ar - 1, ncols - 1);
                                    }
                                    editor.focus_cell = Some(editor.active_cell);
                                }

                                // Recompute height if Tab just added a row
                                let mut row_h_list = row_heights_px.clone();
                                while row_h_list.len() < editor.cells.len() {
                                    row_h_list.push((row_line_h * 1.35 + cell_pad_px * 2.0).max(34.0));
                                }
                                let table_h: f32 = row_h_list.iter().sum();

                                ScrollArea::both()
                                    .id_salt("inline_table_scroll")
                                    .max_width((panel_w - 8.0).max(120.0))
                                    .max_height(body_h)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        let (table_rect, _) = ui.allocate_exact_size(
                                            vec2(total_table_w, table_h),
                                            Sense::hover(),
                                        );

                                        // Background & continuous grid lines matching PDF output
                                        let painter = ui.painter();
                                        painter.rect_filled(table_rect, 0.0, inner_bg);

                                        let solid_grid = editor.table_mode && editor.show_border;
                                        let grid_stroke = if solid_grid {
                                            Stroke::new(1.0_f32, hex_to_color32(&editor.border_color))
                                        } else {
                                            Stroke::new(0.8_f32, Color32::from_rgb(192, 210, 232))
                                        };

                                        // Outer border of table
                                        if solid_grid {
                                            painter.rect_stroke(
                                                table_rect,
                                                0.0,
                                                grid_stroke,
                                                egui::StrokeKind::Inside,
                                            );
                                        } else {
                                            draw_dashed_segment(painter, table_rect.left_top(), table_rect.right_top(), grid_stroke);
                                            draw_dashed_segment(painter, table_rect.left_bottom(), table_rect.right_bottom(), grid_stroke);
                                            draw_dashed_segment(painter, table_rect.left_top(), table_rect.left_bottom(), grid_stroke);
                                            draw_dashed_segment(painter, table_rect.right_top(), table_rect.right_bottom(), grid_stroke);
                                        }

                                        // Vertical column dividers
                                        let mut cx = table_rect.left();
                                        for &cw in &col_widths_px[..col_widths_px.len().saturating_sub(1)] {
                                            cx += cw;
                                            if solid_grid {
                                                painter.line_segment(
                                                    [pos2(cx, table_rect.top()), pos2(cx, table_rect.bottom())],
                                                    grid_stroke,
                                                );
                                            } else {
                                                draw_dashed_segment(
                                                    painter,
                                                    pos2(cx, table_rect.top()),
                                                    pos2(cx, table_rect.bottom()),
                                                    grid_stroke,
                                                );
                                            }
                                        }

                                        // Horizontal row dividers
                                        let mut ry = table_rect.top();
                                        for &rh in &row_h_list[..row_h_list.len().saturating_sub(1)] {
                                            ry += rh;
                                            if solid_grid {
                                                painter.line_segment(
                                                    [pos2(table_rect.left(), ry), pos2(table_rect.right(), ry)],
                                                    grid_stroke,
                                                );
                                            } else {
                                                draw_dashed_segment(
                                                    painter,
                                                    pos2(table_rect.left(), ry),
                                                    pos2(table_rect.right(), ry),
                                                    grid_stroke,
                                                );
                                            }
                                        }

                                        // Place each cell's WYSIWYG TextEdit in its exact pixel rect!
                                        let mut y_acc = table_rect.top();
                                        let row_count = editor.cells.len();
                                        for r in 0..row_count {
                                            let rh = row_h_list[r];
                                            let mut x_acc = table_rect.left();
                                            for c in 0..ncols {
                                                let cw = col_widths_px[c];
                                                let cell_rect =
                                                    Rect::from_min_size(pos2(x_acc, y_acc), vec2(cw, rh));
                                                let is_active = editor.active_cell == (r, c);
                                                if is_active {
                                                    ui.painter().rect_stroke(
                                                        cell_rect.shrink(0.5),
                                                        0.0,
                                                        Stroke::new(1.4_f32, Color32::from_rgb(0, 120, 215)),
                                                        egui::StrokeKind::Inside,
                                                    );
                                                }

                                                let cell_align_u8 = editor
                                                    .aligns
                                                    .get(r)
                                                    .and_then(|ar| ar.get(c))
                                                    .copied()
                                                    .unwrap_or(style.text_align);
                                                let halign = align_u8_to_egui(cell_align_u8);
                                                let inner_rect = Rect::from_min_max(
                                                    pos2(
                                                        cell_rect.left() + cell_pad_px,
                                                        cell_rect.top() + cell_pad_px,
                                                    ),
                                                    pos2(
                                                        (cell_rect.right() - cell_pad_px).max(cell_rect.left() + 16.0),
                                                        (cell_rect.bottom() - cell_pad_px).max(cell_rect.top() + 16.0),
                                                    ),
                                                );
                                                let cell_font = font_id.clone();
                                                let is_u = style.is_underline;
                                                let is_s = style.is_strikeout;
                                                let mut layouter = |ui: &egui::Ui,
                                                                    text: &str,
                                                                    _wrap_width: f32| {
                                                    build_aligned_galley(
                                                        ui,
                                                        text,
                                                        &cell_font,
                                                        text_col,
                                                        is_u,
                                                        is_s,
                                                        halign,
                                                    )
                                                };

                                                // Clicking anywhere inside cell padding focuses this cell
                                                let bg_click = ui.interact(
                                                    cell_rect,
                                                    Id::new(("inline_cell_bg", r, c)),
                                                    Sense::click(),
                                                );
                                                if bg_click.clicked() {
                                                    editor.active_cell = (r, c);
                                                    editor.focus_cell = Some((r, c));
                                                }

                                                let cell_text = &mut editor.cells[r][c];
                                                let mut cell_ui = ui.new_child(
                                                    egui::UiBuilder::new()
                                                        .max_rect(inner_rect)
                                                        .layout(egui::Layout::top_down(egui::Align::Min)),
                                                );
                                                cell_ui.set_min_size(inner_rect.size());
                                                let resp = cell_ui.add(
                                                    TextEdit::multiline(cell_text)
                                                        .id(Id::new(("inline_cell", r, c)))
                                                        .desired_width(inner_rect.width())
                                                        .min_size(inner_rect.size())
                                                        .horizontal_align(halign)
                                                        .frame(false)
                                                        .text_color(text_col)
                                                        .font(font_id.clone())
                                                        .layouter(&mut layouter)
                                                        .hint_text(format!("Cột {}", c + 1)),
                                                );
                                                if resp.has_focus() || resp.gained_focus() || resp.clicked() {
                                                    editor.active_cell = (r, c);
                                                }
                                                if editor.focus_cell == Some((r, c)) {
                                                    resp.request_focus();
                                                    editor.focus_cell = None;
                                                }

                                                x_acc += cw;
                                            }
                                            y_acc += rh;
                                        }
                                    });
                            } else if editor.is_sticky_note {
                                ui.horizontal(|ui| {
                                    let resp = ui.add(
                                        TextEdit::multiline(&mut editor.text)
                                            .desired_width(218.0)
                                            .desired_rows(3)
                                            .frame(false)
                                            .text_color(Color32::BLACK)
                                            .font(font_id.clone())
                                            .hint_text("Nhập ghi chú..."),
                                    );
                                    if editor.request_focus {
                                        resp.request_focus();
                                        editor.request_focus = false;
                                    }
                                    ui.vertical(|ui| {
                                        if vector_confirm_button(ui, false, "Xác nhận (Shift+Enter)").clicked() {
                                            commit = true;
                                        }
                                        if vector_cancel_button(ui, "Hủy (Esc)").clicked() {
                                            cancel = true;
                                        }
                                    });
                                });
                            } else {
                                // Free-form ("Tự do") WYSIWYG editor: full-width white area, NoWrap,
                                // live alignment, underline, strikeout & horizontal scroll!
                                let halign = align_u8_to_egui(style.text_align);
                                let free_w = (panel_w - 14.0)
                                    .max(free_max_line_px + cell_pad_px * 2.0 + 30.0);
                                let is_u = style.is_underline;
                                let is_s = style.is_strikeout;
                                let free_font = font_id.clone();

                                ScrollArea::both()
                                    .id_salt("inline_free_scroll")
                                    .max_width((panel_w - 8.0).max(120.0))
                                    .max_height(body_h)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        let mut layouter = |ui: &egui::Ui,
                                                            text: &str,
                                                            _wrap_width: f32| {
                                            build_aligned_galley(
                                                ui,
                                                text,
                                                &free_font,
                                                text_col,
                                                is_u,
                                                is_s,
                                                halign,
                                            )
                                        };
                                        let resp = ui.add(
                                            TextEdit::multiline(&mut editor.text)
                                                .id(Id::new("inline_free_text_edit"))
                                                .desired_width(free_w)
                                                .min_size(vec2(free_w, (body_h - 6.0).max(52.0)))
                                                .horizontal_align(halign)
                                                .frame(false)
                                                .text_color(text_col)
                                                .font(font_id.clone())
                                                .layouter(&mut layouter)
                                                .hint_text("Nhập văn bản tại đây (Shift+Enter để chèn)..."),
                                        );
                                        if editor.request_focus {
                                            resp.request_focus();
                                            editor.request_focus = false;
                                        }
                                    });
                            }
                        });

                    // Compact footer bar with live column widths (pt), row controls & resize grip
                    if !editor.is_sticky_note {
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if is_columns {
                                if ui.small_button("+ Thêm hàng").clicked() {
                                    let new_r = editor.cells.len();
                                    editor.add_row(style.text_align);
                                    editor.active_cell = (new_r, 0);
                                    editor.focus_cell = Some((new_r, 0));
                                }
                                if editor.cells.len() > 1 && ui.small_button("- Xóa hàng").clicked() {
                                    editor.remove_last_row();
                                }
                                let widths_txt = col_widths_pt
                                    .iter()
                                    .map(|w| format!("{:.0}", w))
                                    .collect::<Vec<_>>()
                                    .join(" | ");
                                let total_pt: f32 = col_widths_pt.iter().sum();
                                ui.label(
                                    RichText::new(format!(
                                        "{} cột: {} pt (Tổng {:.0} pt) • Tab: ô kế • Shift+Enter: Xong",
                                        editor.text_columns, widths_txt, total_pt
                                    ))
                                    .size(10.5)
                                    .color(Color32::from_rgb(95, 102, 114)),
                                );
                            } else {
                                let est_w_pt =
                                    ((free_max_line_px / pt_to_px.max(0.1)) + EDITOR_CELL_PAD_PT * 2.0 + 8.0)
                                        .max(40.0);
                                let nlines = editor.text.split('\n').count().max(1);
                                let est_h_pt = ((nlines as f32) * (style.font_size * 1.25)
                                    + EDITOR_CELL_PAD_PT * 2.0
                                    + 4.0)
                                    .max(style.font_size * 1.5);
                                ui.label(
                                    RichText::new(format!(
                                        "Khung chữ: {:.0} × {:.0} pt • Shift+Enter: Hoàn tất • Esc: Hủy",
                                        est_w_pt, est_h_pt
                                    ))
                                    .size(10.5)
                                    .color(Color32::from_rgb(95, 102, 114)),
                                );
                            }

                            // Bottom-right draggable resize grip (matching Python QSizeGrip)
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let (grip_rect, grip_resp) =
                                    ui.allocate_exact_size(vec2(14.0, 14.0), Sense::drag());
                                if grip_resp.hovered() || grip_resp.dragged() {
                                    ui.ctx().set_cursor_icon(CursorIcon::ResizeNwSe);
                                }
                                if grip_resp.dragged() {
                                    let delta = grip_resp.drag_delta();
                                    let cur = editor.manual_size.unwrap_or(vec2(panel_w, body_h));
                                    editor.manual_size = Some(vec2(
                                        (cur.x + delta.x).clamp(toolbar_min_w, max_panel_w),
                                        (cur.y + delta.y).clamp(72.0, max_body_h),
                                    ));
                                }
                                if ui.is_rect_visible(grip_rect) {
                                    let p = ui.painter();
                                    let st = Stroke::new(1.1_f32, Color32::from_rgb(130, 140, 155));
                                    for d in [3.0_f32, 6.5, 10.0] {
                                        p.line_segment(
                                            [
                                                pos2(grip_rect.right() - d, grip_rect.bottom() - 1.0),
                                                pos2(grip_rect.right() - 1.0, grip_rect.bottom() - d),
                                            ],
                                            st,
                                        );
                                    }
                                }
                            });
                        });
                    }
                });
        });

    if style_changed {
        events.push(CanvasEvent::StyleModifiedInEditor);
    }

    if cancel {
        state.inline_editor = None;
        if cancel_via_esc {
            events.push(CanvasEvent::ReturnToHandTool);
        }
    } else if commit {
        commit_inline_editor(tab, style, state, true, events);
    }
}

#[cfg(test)]
mod tests {
    use super::{ToolKind, compute_table_column_widths_pt, constrain_drag_end};

    #[test]
    fn shift_locks_lines_and_circles() {
        // Horizontal lock when |dx| >= |dy|
        assert_eq!(
            constrain_drag_end(ToolKind::Arrow, (100.0, 100.0), (220.0, 125.0), true),
            (220.0, 100.0)
        );
        // Vertical lock when |dy| > |dx|
        assert_eq!(
            constrain_drag_end(ToolKind::Line, (100.0, 100.0), (115.0, 260.0), true),
            (100.0, 260.0)
        );
        // Perfect circle lock for Oval + Shift
        assert_eq!(
            constrain_drag_end(ToolKind::Oval, (50.0, 50.0), (170.0, 110.0), true),
            (170.0, 170.0)
        );
        // Free oval when Shift is not pressed
        assert_eq!(
            constrain_drag_end(ToolKind::Oval, (50.0, 50.0), (170.0, 110.0), false),
            (170.0, 110.0)
        );
    }

    #[test]
    fn table_column_widths_reflect_text_and_spacing() {
        let base = compute_table_column_widths_pt(&[130.0, 95.0, 0.0], 12.0, 0.0);
        // Col 0: 130 + 8 = 138, Col 1: 95 + 8 = 103, Col 2: min = max(12*4.5=54, 52) = 54
        assert!((base[0] - 138.0).abs() < 0.01);
        assert!((base[1] - 103.0).abs() < 0.01);
        assert!((base[2] - 54.0).abs() < 0.01);

        let widened = compute_table_column_widths_pt(&[130.0, 95.0, 0.0], 12.0, 20.0);
        // Adding Rộng cột = 20 pt widens EVERY column by exactly 20 pt!
        for i in 0..3 {
            assert!((widened[i] - (base[i] + 20.0)).abs() < 0.01);
        }
    }

    #[test]
    fn text_edit_alignment_geometry() {
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::pos2(100.0, 50.0), egui::vec2(300.0, 80.0));
        for halign in [egui::Align::Min, egui::Align::Center, egui::Align::Max] {
            let mut text = "KT. TRUONG DIEN LUC\nTRAN HONG NHUT".to_owned();
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(800.0, 600.0),
            ));
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect)
                            .layout(egui::Layout::top_down(egui::Align::Min)),
                    );
                    child.set_min_size(rect.size());
                    let fid = egui::FontId::proportional(16.0);
                    let mut layouter = |ui: &egui::Ui, s: &str, _wrap_w: f32| {
                        super::build_aligned_galley(
                            ui,
                            s,
                            &fid,
                            egui::Color32::BLACK,
                            false,
                            false,
                            halign,
                        )
                    };
                    let out = egui::TextEdit::multiline(&mut text)
                        .desired_width(rect.width())
                        .min_size(rect.size())
                        .horizontal_align(halign)
                        .frame(false)
                        .layouter(&mut layouter)
                        .show(&mut child);
                    let g = &out.galley;
                    let r0 = g.rows[0].rect.translate(out.galley_pos.to_vec2());
                    let r1 = g.rows[1].rect.translate(out.galley_pos.to_vec2());
                    let box_r = out.response.rect;
                    // Every row must stay strictly inside box_r (never clipped on the left or right!)
                    assert!(
                        r0.min.x >= box_r.min.x - 1.0 && r0.max.x <= box_r.max.x + 1.0,
                        "{halign:?}: row0 {r0:?} escaped box {box_r:?}"
                    );
                    assert!(
                        r1.min.x >= box_r.min.x - 1.0 && r1.max.x <= box_r.max.x + 1.0,
                        "{halign:?}: row1 {r1:?} escaped box {box_r:?}"
                    );
                    // Verify rendered mesh vertices match row rects too!
                    let v0_min = g.rows[0]
                        .visuals
                        .mesh
                        .vertices
                        .iter()
                        .map(|v| v.pos.x + out.galley_pos.x)
                        .fold(f32::INFINITY, f32::min);
                    let v0_max = g.rows[0]
                        .visuals
                        .mesh
                        .vertices
                        .iter()
                        .map(|v| v.pos.x + out.galley_pos.x)
                        .fold(f32::NEG_INFINITY, f32::max);
                    assert!(
                        v0_min >= box_r.min.x - 1.0 && v0_max <= box_r.max.x + 1.0,
                        "{halign:?}: mesh vertices [{v0_min}..{v0_max}] escaped box {box_r:?}"
                    );
                    // Verify caret position at start & end of row 0 matches rendered row0 bounds!
                    let c_start = g.pos_from_ccursor(egui::text::CCursor::new(0)).translate(out.galley_pos.to_vec2());
                    let c_end = g.pos_from_ccursor(egui::text::CCursor::new(19)).translate(out.galley_pos.to_vec2());
                    assert!(
                        (c_start.min.x - r0.min.x).abs() < 2.0,
                        "{halign:?}: caret start {} != row0 left {}",
                        c_start.min.x,
                        r0.min.x
                    );
                    assert!(
                        (c_end.min.x - r0.max.x).abs() < 2.0,
                        "{halign:?}: caret end {} != row0 right {}",
                        c_end.min.x,
                        r0.max.x
                    );
                    match halign {
                        egui::Align::Min => {
                            assert!((r0.min.x - box_r.min.x).abs() < 2.0);
                            assert!((r1.min.x - box_r.min.x).abs() < 2.0);
                        }
                        egui::Align::Center => {
                            assert!(
                                (r0.center().x - box_r.center().x).abs() < 2.0,
                                "row0 center {} != box center {}",
                                r0.center().x,
                                box_r.center().x
                            );
                            assert!(
                                (r1.center().x - box_r.center().x).abs() < 2.0,
                                "row1 center {} != box center {}",
                                r1.center().x,
                                box_r.center().x
                            );
                        }
                        egui::Align::Max => {
                            assert!(
                                (r0.max.x - box_r.max.x).abs() < 2.0,
                                "row0 right {} != box right {}",
                                r0.max.x,
                                box_r.max.x
                            );
                            assert!(
                                (r1.max.x - box_r.max.x).abs() < 2.0,
                                "row1 right {} != box right {}",
                                r1.max.x,
                                box_r.max.x
                            );
                        }
                    }
                });
            });
        }
    }

    #[test]
    fn text_selection_stream_and_line_rects() {
        use super::{PdfRect, WordBox, find_word_at_point, words_to_selection};

        let words = vec![
            WordBox {
                text: "Về".to_owned(),
                rect: PdfRect::new(100.0, 200.0, 120.0, 214.0),
                line_id: 0,
            },
            WordBox {
                text: "việc".to_owned(),
                rect: PdfRect::new(124.0, 200.0, 150.0, 214.0),
                line_id: 0,
            },
            WordBox {
                text: "phê".to_owned(),
                rect: PdfRect::new(154.0, 200.0, 178.0, 214.0),
                line_id: 0,
            },
            WordBox {
                text: "trung".to_owned(),
                rect: PdfRect::new(110.0, 220.0, 145.0, 234.0),
                line_id: 1,
            },
            WordBox {
                text: "áp,".to_owned(),
                rect: PdfRect::new(149.0, 220.0, 170.0, 234.0),
                line_id: 1,
            },
        ];

        assert_eq!(find_word_at_point(&words, (110.0, 207.0), 15.0), Some(0));
        assert_eq!(find_word_at_point(&words, (122.0, 207.0), 15.0), Some(0));
        assert_eq!(find_word_at_point(&words, (160.0, 227.0), 15.0), Some(4));
        assert_eq!(find_word_at_point(&words, (500.0, 500.0), 15.0), None);

        // Stream selection from word 1 ("việc") through word 4 ("áp,")
        let (text, rects) = words_to_selection(&words, &[1, 2, 3, 4]);
        assert_eq!(text, "việc phê\ntrung áp,");
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0], PdfRect::new(124.0, 200.0, 178.0, 214.0));
        assert_eq!(rects[1], PdfRect::new(110.0, 220.0, 170.0, 234.0));
    }
}
