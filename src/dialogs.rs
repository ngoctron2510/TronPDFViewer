//! All modal dialogs matching `V1.5/dialogs.py`, `V1.5/print_dialog.py`, and USB Token signing.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use egui::{Color32, ColorImage, ComboBox, Context, RichText, ScrollArea, TextEdit, TextureHandle, TextureOptions, Window};

use crate::digital_signing::{
    self, TextMatchMode, TokenCertificate, TokenInfo, discover_pkcs11_libraries,
};
use crate::pdf_engine::{self, DocumentMetadata};
use crate::printing::{
    self, PageRangeMode, PageSubset, PrintDuplex, PrintOptions, PrintOrientation, PrintScaling,
};
use crate::signatures::{CertDetails, SignatureInfo};
use crate::translations::tr;
use crate::utils::{format_file_size, parse_page_range};

// ============================================================================
// Dialog Action Results Returned to App
// ============================================================================

#[derive(Debug, Clone)]
pub struct OpenDocOption {
    pub tab_id: u64,
    pub title: String,
    pub page_count: usize,
}

#[derive(Debug, Clone)]
pub enum InsertPagesSource {
    File(PathBuf),
    OpenTab { tab_id: u64, title: String },
}

#[derive(Debug)]
pub enum DialogAction {
    InsertPages {
        source: InsertPagesSource,
        src_pages: Vec<usize>,
        insert_at: usize,
    },
    InsertEmptyPages {
        width_pt: f32,
        height_pt: f32,
        count: usize,
        insert_at: usize,
    },
    ExtractPages {
        pages: Vec<usize>,
        delete_after: bool,
    },
    DeletePages {
        pages: Vec<usize>,
    },
    ReorderPages {
        new_order: Vec<usize>,
    },
    RotatePages {
        pages: Vec<usize>,
        delta_deg: i32,
    },
    CropPages {
        pages: Vec<usize>,
        top: f32,
        bottom: f32,
        left: f32,
        right: f32,
    },
    PrintNow(PrintOptions),
    ConfirmSignedSave {
        choice: SignedSaveChoice,
        is_save_as: bool,
    },
    ConfirmUnsavedClose {
        tab_id: u64,
        choice: UnsavedChoice,
    },
    ConfirmCloseMultipleTabs {
        confirmed: bool,
        dont_ask_again: bool,
        is_app_exit: bool,
    },
    SelectStamp(String),
    StartUsbSignDrag {
        config: UsbSignConfig,
    },
    RunUsbSignTextSearch {
        config: UsbSignConfig,
        search_text: String,
        match_mode: TextMatchMode,
        batch_folder: Option<PathBuf>,
    },
    RevalidateSignatures,
    UpdateAnnotProperties {
        page_index: usize,
        annot_index: usize,
        stroke_hex: Option<String>,
        fill_hex: Option<String>,
        line_width: f32,
        contents: String,
    },
    StatusMessage(String),
    ErrorMessage(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignedSaveChoice {
    SaveAnyway,
    SaveAs,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsavedChoice {
    Save,
    Discard,
    Cancel,
}

#[derive(Debug, Clone)]
pub struct UsbSignConfig {
    pub lib_path: String,
    pub token_info: Option<TokenInfo>,
    pub user_pin: String,
    pub cert_id: Vec<u8>,
    pub signature_image_path: PathBuf,
    pub reason: String,
    pub location: String,
}

// ============================================================================
// Active Dialog Enum & States
// ============================================================================

pub enum ActiveDialog {
    InsertPages(InsertPagesState),
    InsertEmpty(InsertEmptyState),
    ExtractPages(ExtractPagesState),
    DeletePages(DeletePagesState),
    ReorderPages(ReorderPagesState),
    RotatePages(RotatePagesState),
    CropPages(CropPagesState),
    OcrExtract(OcrExtractState),
    DocProperties(DocPropertiesState),
    Print(PrintDialogState),
    SignaturesList(Vec<SignatureInfo>),
    SignatureProps(SignatureInfo),
    CertViewer(CertDetails),
    UsbTokenSign(UsbTokenDialogState),
    ConfirmSaveSigned { allow_save_as: bool, is_save_as: bool },
    ConfirmUnsavedClose {
        tab_id: u64,
        doc_title: String,
        is_new_unsaved: bool,
        is_app_exit: bool,
    },
    ConfirmCloseMultipleTabs {
        count: usize,
        is_app_exit: bool,
        dont_ask_again: bool,
    },
    StampPicker { current: String, custom: String },
    AnnotProperties(AnnotPropertiesState),
    About,
}

pub struct AnnotPropertiesState {
    pub page_index: usize,
    pub annot_index: usize,
    pub subtype: String,
    pub is_leader: bool,
    pub has_border: bool,
    pub stroke_hex: String,
    pub fill_hex: String,
    pub transparent_fill: bool,
    pub line_width: f32,
    pub contents: String,
}

pub struct InsertPagesState {
    pub source_mode: u8, // 0 = From File, 1 = From Already Opened Document
    pub src_path: String,
    pub last_checked_path: String,
    pub file_page_count: usize,
    pub open_docs: Vec<OpenDocOption>,
    pub selected_open_idx: usize,
    pub use_range: bool, // false = All, true = Pages range
    pub range_str: String,
    pub subset_mode: u8, // 0 = All Pages, 1 = Odd Pages Only, 2 = Even Pages Only
    pub loc_before: bool, // false = After, true = Before
    pub dest_anchor: u8, // 0 = First Page, 1 = Last Page, 2 = Specific Page
    pub target_page_1based: usize,
    pub current_page: usize,
    pub total_pages: usize,
}

impl InsertPagesState {
    pub fn new(current_page: usize, total_pages: usize, open_docs: Vec<OpenDocOption>) -> Self {
        let tot = total_pages.max(1);
        let cur = current_page.min(tot - 1);
        let dest_anchor = if cur == tot - 1 { 1 } else { 2 };
        Self {
            source_mode: 0,
            src_path: String::new(),
            last_checked_path: String::new(),
            file_page_count: 0,
            open_docs,
            selected_open_idx: 0,
            use_range: false,
            range_str: String::new(),
            subset_mode: 0,
            loc_before: false,
            dest_anchor,
            target_page_1based: cur + 1,
            current_page: cur,
            total_pages: tot,
        }
    }

    pub fn active_src_page_count(&self) -> usize {
        if self.source_mode == 1 {
            self.open_docs
                .get(self.selected_open_idx)
                .map_or(0, |d| d.page_count)
        } else {
            self.file_page_count
        }
    }

    pub fn selected_source_pages(&self) -> Vec<usize> {
        let total = self.active_src_page_count();
        if total == 0 {
            return Vec::new();
        }
        let mut pages: Vec<usize> = if self.use_range {
            parse_page_range(self.range_str.trim(), total)
        } else {
            (0..total).collect()
        };
        match self.subset_mode {
            1 => pages.retain(|&p| (p + 1) % 2 == 1),
            2 => pages.retain(|&p| (p + 1) % 2 == 0),
            _ => {}
        }
        pages
    }

    pub fn compute_insert_at(&self) -> usize {
        let target_0based = match self.dest_anchor {
            0 => 0,
            1 => self.total_pages.saturating_sub(1),
            _ => self
                .target_page_1based
                .saturating_sub(1)
                .min(self.total_pages.saturating_sub(1)),
        };
        if self.loc_before {
            target_0based.min(self.total_pages)
        } else {
            (target_0based + 1).min(self.total_pages)
        }
    }
}

pub struct InsertEmptyState {
    pub paper_idx: usize, // 0=A4, 1=Letter, 2=A3, 3=Legal, 4=A5
    pub landscape: bool,
    pub count: usize,
    pub position_mode: u8,
    pub current_page: usize,
    pub total_pages: usize,
}

pub struct ExtractPagesState {
    pub mode: u8, // 0=Current, 1=All, 2=Range
    pub range_str: String,
    pub delete_after: bool,
    pub current_page: usize,
    pub total_pages: usize,
}

pub struct DeletePagesState {
    pub mode: u8, // 0=Current, 1=Range
    pub range_str: String,
    pub current_page: usize,
    pub total_pages: usize,
}

pub struct ReorderPagesState {
    /// Current sequence of 0-based original page indices.
    pub order: Vec<usize>,
    /// Currently selected slot index into `order` (`0..order.len()`).
    pub selected_slot: usize,
    /// 1-based target slot for quick "Move to position" input on the preview pane.
    pub move_target_1based: usize,
    /// Slot index currently being dragged, if any.
    pub dragging_slot: Option<usize>,
    /// Live insertion boundary (`0..=order.len()`) while dragging.
    pub drop_boundary: Option<usize>,
    /// Thumbnail card width in logical pixels.
    pub thumb_width: f32,
    /// Cached `(width_pt, height_pt)` per 0-based original page index.
    pub page_sizes: Vec<(f32, f32)>,
    /// Cached thumbnail textures keyed by 0-based original page index.
    pub thumbs: HashMap<usize, TextureHandle>,
    /// Cached high-res preview texture `(orig_page_idx, TextureHandle)` for the right preview panel.
    pub large_preview: Option<(usize, TextureHandle)>,
}

/// Apply a drag-and-drop move from `from_slot` to `insert_boundary` (`0..=order.len()`).
/// Returns the final slot index of the moved item, or `None` if `order` is empty / out of bounds.
pub fn apply_reorder_drop(
    order: &mut Vec<usize>,
    from_slot: usize,
    insert_boundary: usize,
) -> Option<usize> {
    let len = order.len();
    if len == 0 || from_slot >= len {
        return None;
    }
    let clamped_boundary = insert_boundary.min(len);
    let item = order.remove(from_slot);
    let target = if clamped_boundary > from_slot {
        clamped_boundary - 1
    } else {
        clamped_boundary
    }
    .min(order.len());
    order.insert(target, item);
    Some(target)
}

impl ReorderPagesState {
    pub fn new(current_page: usize, page_sizes: Vec<(f32, f32)>) -> Self {
        let total = page_sizes.len().max(1);
        let sizes = if page_sizes.is_empty() {
            vec![(595.28, 841.89)]
        } else {
            page_sizes
        };
        let sel = current_page.min(total - 1);
        Self {
            order: (0..total).collect(),
            selected_slot: sel,
            move_target_1based: sel + 1,
            dragging_slot: None,
            drop_boundary: None,
            thumb_width: 126.0,
            page_sizes: sizes,
            thumbs: HashMap::new(),
            large_preview: None,
        }
    }

    pub fn is_modified(&self) -> bool {
        self.order.iter().enumerate().any(|(i, &p)| i != p)
    }

    pub fn changed_count(&self) -> usize {
        self.order.iter().enumerate().filter(|&(i, &p)| i != p).count()
    }

    pub fn move_selected_to(&mut self, new_slot: usize) {
        if self.order.is_empty() {
            return;
        }
        let clamped = new_slot.min(self.order.len() - 1);
        if clamped != self.selected_slot {
            let item = self.order.remove(self.selected_slot);
            self.order.insert(clamped, item);
            self.selected_slot = clamped;
        }
        self.move_target_1based = self.selected_slot + 1;
    }

    pub fn reverse_order(&mut self) {
        if self.order.len() > 1 {
            let cur_orig = self.order.get(self.selected_slot).copied();
            self.order.reverse();
            if let Some(orig) = cur_orig
                && let Some(pos) = self.order.iter().position(|&p| p == orig)
            {
                self.selected_slot = pos;
                self.move_target_1based = pos + 1;
            }
        }
    }

    pub fn reset_order(&mut self) {
        let cur_orig = self.order.get(self.selected_slot).copied().unwrap_or(0);
        let total = self.order.len();
        self.order = (0..total).collect();
        self.selected_slot = cur_orig.min(total.saturating_sub(1));
        self.move_target_1based = self.selected_slot + 1;
    }
}

pub struct RotatePagesState {
    pub angle_idx: usize, // 0=90 CW, 1=-90 CCW, 2=180
    pub scope: u8,        // 0=Current, 1=All, 2=Range
    pub range_str: String,
    pub current_page: usize,
    pub total_pages: usize,
}

pub struct CropPagesState {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
    pub all_pages: bool,
    pub current_page: usize,
    pub total_pages: usize,
}

pub struct OcrExtractState {
    pub scope: u8, // 0=Current, 1=All, 2=Range
    pub range_str: String,
    pub current_page: usize,
    pub total_pages: usize,
    pub output_text: String,
    pub running: Arc<Mutex<bool>>,
    pub progress: Arc<Mutex<(usize, usize)>>,
    pub shared_result: Arc<Mutex<Option<Result<String, String>>>>,
}

pub struct DocPropertiesState {
    pub has_file: bool,
    pub file_name: String,
    pub location: String,
    pub created: String,
    pub modified: String,
    pub file_size: String,
    pub meta: DocumentMetadata,
}

pub struct PrintDialogState {
    pub printers: Vec<String>,
    pub opts: PrintOptions,
    pub current_page: usize,
    pub total_pages: usize,
    pub preview_page: usize, // 0-based index into `resolved_pages`
    pub preview_tex: Option<(usize, bool, f32, f32, TextureHandle)>,
}

#[derive(Debug, Clone, Copy)]
pub struct PrintPreviewLayout {
    pub sheet_rect: egui::Rect,
    pub content_rect: egui::Rect,
    pub is_landscape: bool,
}

pub fn paper_size_pt(paper_size: &str) -> (f32, f32) {
    match paper_size.trim().to_ascii_lowercase().as_str() {
        "a3" => (841.89, 1190.55),
        "a5" => (419.53, 595.28),
        "letter" => (612.0, 792.0),
        "legal" => (612.0, 1008.0),
        _ => (595.28, 841.89), // A4 / Auto default
    }
}

pub fn compute_print_preview_layout(
    page_w_pt: f32,
    page_h_pt: f32,
    opts: &PrintOptions,
    mat_rect: egui::Rect,
) -> PrintPreviewLayout {
    let pw = page_w_pt.max(1.0);
    let ph = page_h_pt.max(1.0);
    let (base_w, base_h) = paper_size_pt(&opts.paper_size);

    let is_landscape = match opts.orientation {
        PrintOrientation::Portrait => false,
        PrintOrientation::Landscape => true,
        PrintOrientation::Auto => opts.auto_center && pw > ph,
    };
    let (sheet_w_pt, sheet_h_pt) = if is_landscape {
        (base_h, base_w)
    } else {
        (base_w, base_h)
    };

    let mat_pad = 12.0_f32;
    let avail_w = (mat_rect.width() - mat_pad * 2.0).max(40.0);
    let avail_h = (mat_rect.height() - mat_pad * 2.0).max(40.0);
    let pt_to_px = (avail_w / sheet_w_pt).min(avail_h / sheet_h_pt);
    let sheet_size = egui::vec2(sheet_w_pt * pt_to_px, sheet_h_pt * pt_to_px);
    let sheet_rect = egui::Rect::from_center_size(mat_rect.center(), sheet_size);

    // Printable margin (~18 pt ≈ 6.35 mm on each side)
    let margin_pt = 18.0_f32;
    let printable_w_pt = (sheet_w_pt - margin_pt * 2.0).max(10.0);
    let printable_h_pt = (sheet_h_pt - margin_pt * 2.0).max(10.0);

    let fit_scale = (printable_w_pt / pw).min(printable_h_pt / ph);
    let scale = match opts.scaling {
        PrintScaling::FitToMargins => fit_scale,
        PrintScaling::ShrinkOversized => fit_scale.min(1.0),
        PrintScaling::ActualSize => 1.0,
        PrintScaling::CustomPercent => (opts.custom_scale_pct.clamp(10, 400) as f32) / 100.0,
    };

    let content_size = egui::vec2(pw * scale * pt_to_px, ph * scale * pt_to_px);
    let content_rect = if opts.auto_center {
        egui::Rect::from_center_size(sheet_rect.center(), content_size)
    } else {
        let margin_px = margin_pt * pt_to_px;
        let top_left = egui::pos2(sheet_rect.left() + margin_px, sheet_rect.top() + margin_px);
        egui::Rect::from_min_size(top_left, content_size)
    };

    PrintPreviewLayout {
        sheet_rect,
        content_rect,
        is_landscape,
    }
}

pub struct UsbTokenDialogState {
    pub discovered_libs: Vec<(String, String)>,
    pub lib_path: String,
    pub tokens: Vec<TokenInfo>,
    pub selected_token_idx: usize,
    pub user_pin: String,
    pub certs: Vec<TokenCertificate>,
    pub selected_cert_idx: usize,
    pub sig_image_path: String,
    pub mode_batch: bool,
    pub batch_folder: String,
    pub placement_text_search: bool,
    pub search_text: String,
    pub match_mode: TextMatchMode,
    pub reason: String,
    pub location: String,
    pub status_msg: String,
    pub error_msg: String,
}

impl UsbTokenDialogState {
    pub fn new(last_lib: &str, last_img: &str) -> Self {
        let discovered = discover_pkcs11_libraries();
        let lib_path = if !last_lib.is_empty() && std::path::Path::new(last_lib).is_file() {
            last_lib.to_owned()
        } else {
            discovered
                .first()
                .map(|(_, p)| p.clone())
                .unwrap_or_default()
        };
        Self {
            discovered_libs: discovered,
            lib_path,
            tokens: Vec::new(),
            selected_token_idx: 0,
            user_pin: String::new(),
            certs: Vec::new(),
            selected_cert_idx: 0,
            sig_image_path: last_img.to_owned(),
            mode_batch: false,
            batch_folder: String::new(),
            placement_text_search: false,
            search_text: String::new(),
            match_mode: TextMatchMode::First,
            reason: String::new(),
            location: String::new(),
            status_msg: String::new(),
            error_msg: String::new(),
        }
    }
}

impl PrintDialogState {
    pub fn new(current_page: usize, total_pages: usize) -> Self {
        let (printers, default_p) = printing::list_printers();
        let mut opts = PrintOptions::default();
        if let Some(dp) = default_p {
            opts.printer_name = dp;
            printing::sync_printer_defaults(&mut opts);
        }
        Self {
            printers,
            opts,
            current_page,
            total_pages,
            preview_page: current_page,
            preview_tex: None,
        }
    }
}

// ============================================================================
// Dialog Renderer
// ============================================================================

pub fn show_active_dialog(
    ctx: &Context,
    dialog: &mut Option<ActiveDialog>,
    active_pdf_bytes: &[u8],
) -> Vec<DialogAction> {
    let mut actions = Vec::new();
    let mut close_dialog = false;
    let mut next_dialog: Option<ActiveDialog> = None;

    let Some(dlg) = dialog.as_mut() else {
        return actions;
    };

    match dlg {
        ActiveDialog::InsertPages(st) => {
            Window::new(tr("Insert Pages"))
                .collapsible(false)
                .resizable(false)
                .min_width(500.0)
                .max_width(510.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    // Refresh file page count if user typed/pasted a path directly
                    if st.source_mode == 0 && st.src_path != st.last_checked_path {
                        st.last_checked_path = st.src_path.clone();
                        let trimmed = st.src_path.trim();
                        let p = PathBuf::from(trimmed);
                        st.file_page_count = if !trimmed.is_empty() && p.is_file() {
                            std::fs::read(&p)
                                .ok()
                                .and_then(|b| pdf_engine::get_page_infos(&b).ok())
                                .map_or(0, |v| v.len())
                        } else {
                            0
                        };
                    }

                    let group_w = 480.0_f32;

                    // --- 1. Source Group (Nguồn dữ liệu) ---
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(group_w);
                        ui.label(RichText::new(tr("Source")).strong());
                        ui.add_space(3.0);

                        ui.radio_value(&mut st.source_mode, 0, tr("From File"));
                        ui.horizontal(|ui| {
                            ui.add_space(18.0);
                            let from_file = st.source_mode == 0;
                            ui.add_enabled(
                                from_file,
                                TextEdit::singleline(&mut st.src_path)
                                    .desired_width(350.0)
                                    .hint_text(tr("Select PDF file to insert...")),
                            );
                            if ui
                                .add_enabled(from_file, egui::Button::new(tr("Browse...")))
                                .clicked()
                                && let Some(p) = rfd::FileDialog::new()
                                    .add_filter("PDF", &["pdf"])
                                    .pick_file()
                            {
                                st.src_path = p.display().to_string();
                                st.last_checked_path = st.src_path.clone();
                                st.file_page_count = std::fs::read(&p)
                                    .ok()
                                    .and_then(|b| pdf_engine::get_page_infos(&b).ok())
                                    .map_or(0, |v| v.len());
                            }
                        });

                        ui.add_space(3.0);
                        let has_open_docs = !st.open_docs.is_empty();
                        if ui
                            .add_enabled(
                                has_open_docs,
                                egui::RadioButton::new(
                                    st.source_mode == 1,
                                    tr("From Already Opened Document"),
                                ),
                            )
                            .clicked()
                        {
                            st.source_mode = 1;
                        }

                        ui.horizontal(|ui| {
                            ui.add_space(18.0);
                            let open_enabled = has_open_docs && st.source_mode == 1;
                            if st.selected_open_idx >= st.open_docs.len() {
                                st.selected_open_idx = 0;
                            }
                            let selected_label = st
                                .open_docs
                                .get(st.selected_open_idx)
                                .map(|d| d.title.as_str())
                                .unwrap_or("");
                            ui.add_enabled_ui(open_enabled, |ui| {
                                ComboBox::from_id_salt("insert_open_doc_combo")
                                    .width(440.0)
                                    .selected_text(selected_label)
                                    .show_ui(ui, |ui| {
                                        for (i, doc_opt) in st.open_docs.iter().enumerate() {
                                            ui.selectable_value(
                                                &mut st.selected_open_idx,
                                                i,
                                                &doc_opt.title,
                                            );
                                        }
                                    });
                            });
                        });
                    });

                    ui.add_space(5.0);

                    // --- 2. Source Page Range Group (Khoảng trang nguồn) ---
                    let src_total = st.active_src_page_count();
                    let selected_pages = st.selected_source_pages();
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(group_w);
                        ui.label(RichText::new(tr("Source Page Range")).strong());
                        ui.add_space(3.0);

                        ui.radio_value(&mut st.use_range, false, tr("All"));
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut st.use_range, true, tr("Pages:"));
                            ui.add_enabled(
                                st.use_range,
                                TextEdit::singleline(&mut st.range_str).desired_width(250.0),
                            );
                            let tot_lbl = tr("(total {0} pages)")
                                .replace("{0}", &src_total.to_string());
                            ui.label(tot_lbl);
                        });
                        ui.horizontal(|ui| {
                            ui.add_space(18.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(tr(
                                        "Type page numbers and/or page ranges separated by commas counting from the start of the document. For example, type 1, 3, 5-12",
                                    ))
                                    .size(11.5)
                                    .color(Color32::from_rgb(80, 80, 80)),
                                )
                                .wrap(),
                            );
                        });
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.add_space(38.0);
                            ui.label(tr("Insert:"));
                            let subset_lbl = match st.subset_mode {
                                1 => tr("Odd Pages Only"),
                                2 => tr("Even Pages Only"),
                                _ => tr("All Pages"),
                            };
                            ComboBox::from_id_salt("insert_subset_combo")
                                .width(190.0)
                                .selected_text(subset_lbl)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut st.subset_mode, 0, tr("All Pages"));
                                    ui.selectable_value(&mut st.subset_mode, 1, tr("Odd Pages Only"));
                                    ui.selectable_value(&mut st.subset_mode, 2, tr("Even Pages Only"));
                                });
                        });
                        ui.horizontal(|ui| {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let summary = tr("Summary: {0} selected of {1} pages")
                                    .replace("{0}", &selected_pages.len().to_string())
                                    .replace("{1}", &src_total.to_string());
                                ui.label(summary);
                            });
                        });
                    });

                    ui.add_space(5.0);

                    // --- 3. Destination Group (Vị trí chèn) ---
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.set_width(group_w);
                        ui.label(RichText::new(tr("Destination")).strong());
                        ui.add_space(3.0);

                        ui.horizontal(|ui| {
                            ui.add_space(38.0);
                            ui.label(tr("Location:"));
                            let loc_lbl = if st.loc_before {
                                tr("Before")
                            } else {
                                tr("After")
                            };
                            ComboBox::from_id_salt("insert_loc_combo")
                                .width(190.0)
                                .selected_text(loc_lbl)
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut st.loc_before, false, tr("After"));
                                    ui.selectable_value(&mut st.loc_before, true, tr("Before"));
                                });
                        });
                        ui.radio_value(&mut st.dest_anchor, 0, tr("First Page"));
                        ui.radio_value(&mut st.dest_anchor, 1, tr("Last Page"));
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut st.dest_anchor, 2, tr("Page:"));
                            let max_p = st.total_pages.max(1);
                            st.target_page_1based = st.target_page_1based.clamp(1, max_p);
                            ui.add_enabled(
                                st.dest_anchor == 2,
                                egui::DragValue::new(&mut st.target_page_1based)
                                    .range(1..=max_p)
                                    .speed(0.2),
                            );
                            let dest_tot_lbl = tr("(total {0} pages)")
                                .replace("{0}", &st.total_pages.to_string());
                            ui.label(dest_tot_lbl);
                        });
                    });

                    ui.add_space(6.0);

                    // --- Buttons ---
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(tr("Cancel")).clicked() {
                                close_dialog = true;
                            }
                            if ui.button(tr("OK")).clicked() {
                                let pages = st.selected_source_pages();
                                let source_res: Result<InsertPagesSource, String> =
                                    if st.source_mode == 1 {
                                        if let Some(doc_opt) = st.open_docs.get(st.selected_open_idx) {
                                            Ok(InsertPagesSource::OpenTab {
                                                tab_id: doc_opt.tab_id,
                                                title: doc_opt.title.clone(),
                                            })
                                        } else {
                                            Err("Chưa chọn tài liệu đang mở.".to_owned())
                                        }
                                    } else {
                                        let trimmed = st.src_path.trim();
                                        let p = PathBuf::from(trimmed);
                                        if trimmed.is_empty() || !p.is_file() || st.file_page_count == 0 {
                                            Err("Vui lòng chọn một tệp PDF nguồn hợp lệ.".to_owned())
                                        } else {
                                            Ok(InsertPagesSource::File(p))
                                        }
                                    };

                                match source_res {
                                    Err(msg) => actions.push(DialogAction::ErrorMessage(msg)),
                                    Ok(source) => {
                                        if pages.is_empty() {
                                            actions.push(DialogAction::ErrorMessage(
                                                "Không có trang hợp lệ nào được chọn để chèn.".to_owned(),
                                            ));
                                        } else {
                                            let insert_at = st.compute_insert_at();
                                            actions.push(DialogAction::InsertPages {
                                                source,
                                                src_pages: pages,
                                                insert_at,
                                            });
                                            close_dialog = true;
                                        }
                                    }
                                }
                            }
                        });
                    });
                });
        }

        ActiveDialog::InsertEmpty(st) => {
            const PAPERS: &[(&str, f32, f32)] = &[
                ("A4 (210 x 297 mm)", 595.28, 841.89),
                ("Letter (8.5 x 11 in)", 612.0, 792.0),
                ("A3 (297 x 420 mm)", 841.89, 1190.55),
                ("Legal (8.5 x 14 in)", 612.0, 1008.0),
                ("A5 (148 x 210 mm)", 419.53, 595.28),
            ];
            Window::new(tr("Insert Empty Pages..."))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Khổ giấy:");
                        ComboBox::from_id_salt("empty_paper_sz")
                            .selected_text(PAPERS[st.paper_idx].0)
                            .show_ui(ui, |ui| {
                                for (i, p) in PAPERS.iter().enumerate() {
                                    ui.selectable_value(&mut st.paper_idx, i, p.0);
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut st.landscape, false, "Khổ dọc (Portrait)");
                        ui.radio_value(&mut st.landscape, true, "Khổ ngang (Landscape)");
                    });
                    ui.horizontal(|ui| {
                        ui.label("Số lượng trang:");
                        ui.add(egui::DragValue::new(&mut st.count).range(1..=200));
                    });
                    ui.separator();
                    ui.radio_value(&mut st.position_mode, 0, format!("Sau trang hiện tại ({})", st.current_page + 1));
                    ui.radio_value(&mut st.position_mode, 1, format!("Trước trang hiện tại ({})", st.current_page + 1));
                    ui.radio_value(&mut st.position_mode, 2, "Đầu tài liệu");
                    ui.radio_value(&mut st.position_mode, 3, "Cuối tài liệu");
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            let (_, mut w, mut h) = PAPERS[st.paper_idx];
                            if st.landscape {
                                std::mem::swap(&mut w, &mut h);
                            }
                            let insert_at = match st.position_mode {
                                0 => (st.current_page + 1).min(st.total_pages),
                                1 => st.current_page.min(st.total_pages),
                                2 => 0,
                                _ => st.total_pages,
                            };
                            actions.push(DialogAction::InsertEmptyPages {
                                width_pt: w,
                                height_pt: h,
                                count: st.count.max(1),
                                insert_at,
                            });
                            close_dialog = true;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::ExtractPages(st) => {
            Window::new(tr("Extract Pages..."))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.radio_value(&mut st.mode, 0, format!("Trang hiện tại ({})", st.current_page + 1));
                    ui.radio_value(&mut st.mode, 1, format!("Tất cả (1 - {})", st.total_pages));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut st.mode, 2, "Dải trang (VD: 1-3, 5):");
                        ui.add_enabled(
                            st.mode == 2,
                            TextEdit::singleline(&mut st.range_str).desired_width(140.0),
                        );
                    });
                    ui.checkbox(&mut st.delete_after, "Xóa các trang này khỏi tài liệu sau khi trích xuất");
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            let pages = match st.mode {
                                0 => vec![st.current_page],
                                1 => (0..st.total_pages).collect(),
                                _ => parse_page_range(&st.range_str, st.total_pages),
                            };
                            actions.push(DialogAction::ExtractPages {
                                pages,
                                delete_after: st.delete_after,
                            });
                            close_dialog = true;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::DeletePages(st) => {
            Window::new(tr("Delete Pages..."))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.radio_value(&mut st.mode, 0, format!("Trang hiện tại ({})", st.current_page + 1));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut st.mode, 1, "Dải trang (VD: 1-3, 5):");
                        ui.add_enabled(
                            st.mode == 1,
                            TextEdit::singleline(&mut st.range_str).desired_width(140.0),
                        );
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            let pages = if st.mode == 0 {
                                vec![st.current_page]
                            } else {
                                parse_page_range(&st.range_str, st.total_pages)
                            };
                            actions.push(DialogAction::DeletePages { pages });
                            close_dialog = true;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::ReorderPages(st) => {
            let total = st.order.len();
            if st.selected_slot >= total && total > 0 {
                st.selected_slot = total - 1;
                st.move_target_1based = st.selected_slot + 1;
            }

            // Ensure large preview texture is rendered for the selected page
            if let Some(&sel_orig) = st.order.get(st.selected_slot)
                && !active_pdf_bytes.is_empty()
            {
                let need_large = st
                    .large_preview
                    .as_ref()
                    .is_none_or(|(orig, _)| *orig != sel_orig);
                if need_large {
                    let (pw, ph) = st
                        .page_sizes
                        .get(sel_orig)
                        .copied()
                        .unwrap_or((595.28, 841.89));
                    let scale = (560.0 / pw.max(ph).max(1.0)).clamp(0.3, 2.2);
                    let rw = ((pw * scale).round() as u32).clamp(140, 640);
                    let rh = ((ph * scale).round() as u32).clamp(140, 640);
                    if let Ok(rendered) =
                        pdf_engine::render_page_rgba(active_pdf_bytes, sel_orig, rw, rh)
                    {
                        let ci = ColorImage::from_rgba_unmultiplied(
                            [rendered.width, rendered.height],
                            &rendered.rgba,
                        );
                        let tex = ctx.load_texture(
                            format!("reorder_large_{sel_orig}"),
                            ci,
                            TextureOptions::LINEAR,
                        );
                        st.large_preview = Some((sel_orig, tex));
                    }
                }
            }

            let screen = ctx.screen_rect();
            let dlg_w = (screen.width() - 48.0).clamp(680.0, 950.0);
            let dlg_h = (screen.height() - 60.0).clamp(480.0, 650.0);
            let left_w = (dlg_w * 0.63).clamp(390.0, 600.0);
            let right_w = (dlg_w - left_w - 28.0).max(230.0);
            let body_h = (dlg_h - 92.0).max(330.0);

            Window::new(tr("Reorder Pages"))
                .collapsible(false)
                .resizable(false)
                .fixed_size(egui::vec2(dlg_w, dlg_h))
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    // --- Top Quick Action Toolbar ---
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        let can_left = total > 1 && st.selected_slot > 0;
                        let can_right = total > 1 && st.selected_slot + 1 < total;

                        if ui
                            .add_enabled(can_left, egui::Button::new("⏮ Lên đầu"))
                            .on_hover_text("Đưa trang đang chọn lên vị trí trang 1")
                            .clicked()
                        {
                            st.move_selected_to(0);
                        }
                        if ui
                            .add_enabled(can_left, egui::Button::new("◀ Lùi 1"))
                            .on_hover_text("Dịch trang đang chọn lùi 1 vị trí")
                            .clicked()
                        {
                            let target = st.selected_slot.saturating_sub(1);
                            st.move_selected_to(target);
                        }
                        if ui
                            .add_enabled(can_right, egui::Button::new("Tiến 1 ▶"))
                            .on_hover_text("Dịch trang đang chọn tiến 1 vị trí")
                            .clicked()
                        {
                            st.move_selected_to(st.selected_slot + 1);
                        }
                        if ui
                            .add_enabled(can_right, egui::Button::new("Xuống cuối ⏭"))
                            .on_hover_text("Đưa trang đang chọn xuống cuối tài liệu")
                            .clicked()
                        {
                            st.move_selected_to(total.saturating_sub(1));
                        }

                        ui.separator();
                        if ui
                            .add_enabled(total > 1, egui::Button::new("⇅ Đảo ngược"))
                            .on_hover_text("Đảo ngược toàn bộ thứ tự các trang")
                            .clicked()
                        {
                            st.reverse_order();
                        }
                        if ui
                            .add_enabled(st.is_modified(), egui::Button::new("↺ Khôi phục gốc"))
                            .on_hover_text("Đặt lại thứ tự trang ban đầu (1..N)")
                            .clicked()
                        {
                            st.reset_order();
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add(
                                egui::Slider::new(&mut st.thumb_width, 88.0..=188.0)
                                    .show_value(false),
                            )
                            .on_hover_text("Điều chỉnh kích thước thẻ xem trước");
                            ui.label(RichText::new("Cỡ thẻ:").size(11.5));
                        });
                    });
                    ui.separator();

                    // --- Main Two-Pane Body: Left Drag-and-Drop Grid + Right Large Preview ---
                    let mut visible_missing: Vec<usize> = Vec::new();
                    let mut drag_ghost_info: Option<(usize, usize, egui::Pos2)> = None;

                    ui.horizontal_top(|ui| {
                        // 1. Left Pane: Scrollable Drag-and-Drop Page Thumbnail Grid
                        ui.allocate_ui_with_layout(
                            egui::vec2(left_w, body_h),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                egui::Frame::NONE
                                    .fill(Color32::from_rgb(0xEB, 0xEE, 0xF3))
                                    .stroke(egui::Stroke::new(
                                        1.0_f32,
                                        Color32::from_rgb(0xC8, 0xCE, 0xD8),
                                    ))
                                    .corner_radius(4.0)
                                    .inner_margin(egui::Margin::same(8))
                                    .show(ui, |ui| {
                                        let grid_avail_w = (left_w - 18.0).max(200.0);
                                        let grid_avail_h = (body_h - 18.0).max(200.0);
                                        ui.set_min_size(egui::vec2(grid_avail_w, grid_avail_h));

                                        ScrollArea::vertical()
                                            .id_salt("reorder_pages_grid_scroll")
                                            .max_height(grid_avail_h)
                                            .auto_shrink([false, false])
                                            .show(ui, |ui| {
                                                let clip_rect = ui.clip_rect();
                                                let inner_w =
                                                    (ui.available_width() - 6.0).max(160.0);
                                                let gap = 10.0_f32;
                                                let card_w = st.thumb_width.clamp(88.0, 188.0);
                                                let thumb_box_h = (card_w * 1.28).round();
                                                let card_h = thumb_box_h + 36.0;
                                                let cols = ((inner_w + gap) / (card_w + gap))
                                                    .floor()
                                                    .max(1.0)
                                                    as usize;
                                                let rows = total.div_ceil(cols).max(1);
                                                let row_used_w = (cols as f32) * card_w
                                                    + (cols.saturating_sub(1) as f32) * gap;
                                                let x_pad =
                                                    ((inner_w - row_used_w) * 0.5).max(0.0);
                                                let total_grid_h = (rows as f32) * card_h
                                                    + (rows.saturating_sub(1) as f32) * gap
                                                    + 4.0;

                                                let (canvas_rect, _) = ui.allocate_exact_size(
                                                    egui::vec2(inner_w, total_grid_h),
                                                    egui::Sense::hover(),
                                                );

                                                let mut card_rects: Vec<(usize, egui::Rect)> =
                                                    Vec::with_capacity(total);
                                                let mut clicked_slot: Option<usize> = None;
                                                let mut started_drag_slot: Option<usize> = None;

                                                for (slot, &orig_pno) in
                                                    st.order.iter().enumerate()
                                                {
                                                    let r_idx = slot / cols;
                                                    let c_idx = slot % cols;
                                                    let x = canvas_rect.left()
                                                        + x_pad
                                                        + (c_idx as f32) * (card_w + gap);
                                                    let y = canvas_rect.top()
                                                        + 2.0
                                                        + (r_idx as f32) * (card_h + gap);
                                                    let card_rect = egui::Rect::from_min_size(
                                                        egui::pos2(x, y),
                                                        egui::vec2(card_w, card_h),
                                                    );
                                                    card_rects.push((slot, card_rect));

                                                    let resp = ui.interact(
                                                        card_rect,
                                                        egui::Id::new(("reorder_slot_card", slot)),
                                                        egui::Sense::click_and_drag(),
                                                    );
                                                    if resp.clicked() {
                                                        clicked_slot = Some(slot);
                                                    }
                                                    if resp.drag_started() && total > 1 {
                                                        started_drag_slot = Some(slot);
                                                    }
                                                    if resp.hovered() && st.dragging_slot.is_none()
                                                    {
                                                        ctx.set_cursor_icon(
                                                            if total > 1 {
                                                                egui::CursorIcon::Grab
                                                            } else {
                                                                egui::CursorIcon::Default
                                                            },
                                                        );
                                                    }

                                                    if !ui.is_rect_visible(card_rect) {
                                                        continue;
                                                    }

                                                    if !st.thumbs.contains_key(&orig_pno) {
                                                        visible_missing.push(orig_pno);
                                                    }

                                                    let is_sel = slot == st.selected_slot;
                                                    let is_dragging =
                                                        st.dragging_slot == Some(slot);
                                                    let is_moved = orig_pno != slot;

                                                    let bg_col = if is_dragging {
                                                        Color32::from_rgba_unmultiplied(
                                                            210, 224, 242, 130,
                                                        )
                                                    } else if is_sel {
                                                        Color32::from_rgb(0xDB, 0xEC, 0xFF)
                                                    } else if resp.hovered() {
                                                        Color32::from_rgb(0xF6, 0xFA, 0xFF)
                                                    } else {
                                                        Color32::from_rgb(0xFA, 0xFB, 0xFD)
                                                    };
                                                    let border_stroke = if is_sel {
                                                        egui::Stroke::new(
                                                            2.0_f32,
                                                            Color32::from_rgb(0x00, 0x78, 0xD7),
                                                        )
                                                    } else if is_moved {
                                                        egui::Stroke::new(
                                                            1.3_f32,
                                                            Color32::from_rgb(0xEF, 0x6C, 0x00),
                                                        )
                                                    } else {
                                                        egui::Stroke::new(
                                                            1.0_f32,
                                                            Color32::from_rgb(0xC5, 0xCC, 0xD6),
                                                        )
                                                    };

                                                    let p = ui.painter();
                                                    p.rect_filled(card_rect, 5.0, bg_col);
                                                    p.rect_stroke(
                                                        card_rect,
                                                        5.0,
                                                        border_stroke,
                                                        egui::StrokeKind::Inside,
                                                    );

                                                    // Thumbnail sheet box preserving true PDF page aspect ratio
                                                    let (pw, ph) = st
                                                        .page_sizes
                                                        .get(orig_pno)
                                                        .copied()
                                                        .unwrap_or((595.28, 841.89));
                                                    let pad = 7.0_f32;
                                                    let max_tw = (card_w - pad * 2.0).max(24.0);
                                                    let max_th =
                                                        (thumb_box_h - pad * 2.0).max(24.0);
                                                    let sc = (max_tw / pw.max(1.0))
                                                        .min(max_th / ph.max(1.0));
                                                    let sheet_sz =
                                                        egui::vec2(pw * sc, ph * sc);
                                                    let box_center = egui::pos2(
                                                        card_rect.center().x,
                                                        card_rect.top() + thumb_box_h * 0.5 + 2.0,
                                                    );
                                                    let sheet_rect = egui::Rect::from_center_size(
                                                        box_center, sheet_sz,
                                                    );

                                                    p.rect_filled(
                                                        sheet_rect
                                                            .translate(egui::vec2(2.0, 2.0)),
                                                        1.0,
                                                        Color32::from_black_alpha(36),
                                                    );
                                                    p.rect_filled(
                                                        sheet_rect,
                                                        1.0,
                                                        Color32::WHITE,
                                                    );

                                                    if let Some(tex) = st.thumbs.get(&orig_pno) {
                                                        let tint = if is_dragging {
                                                            Color32::from_white_alpha(120)
                                                        } else {
                                                            Color32::WHITE
                                                        };
                                                        p.image(
                                                            tex.id(),
                                                            sheet_rect,
                                                            egui::Rect::from_min_max(
                                                                egui::pos2(0.0, 0.0),
                                                                egui::pos2(1.0, 1.0),
                                                            ),
                                                            tint,
                                                        );
                                                    } else {
                                                        p.text(
                                                            sheet_rect.center(),
                                                            egui::Align2::CENTER_CENTER,
                                                            format!("#{}", orig_pno + 1),
                                                            egui::FontId::proportional(13.0),
                                                            Color32::GRAY,
                                                        );
                                                    }
                                                    p.rect_stroke(
                                                        sheet_rect,
                                                        1.0,
                                                        egui::Stroke::new(
                                                            0.8_f32,
                                                            Color32::from_rgb(0xB0, 0xB6, 0xC0),
                                                        ),
                                                        egui::StrokeKind::Inside,
                                                    );

                                                    // Top-left slot number pill badge
                                                    let badge_bg = if is_sel {
                                                        Color32::from_rgb(0x00, 0x78, 0xD7)
                                                    } else if is_moved {
                                                        Color32::from_rgb(0xEF, 0x6C, 0x00)
                                                    } else {
                                                        Color32::from_rgba_unmultiplied(
                                                            45, 52, 64, 210,
                                                        )
                                                    };
                                                    let badge_txt = format!("{}", slot + 1);
                                                    let badge_w =
                                                        (16.0 + badge_txt.len() as f32 * 5.0)
                                                            .max(22.0);
                                                    let badge_rect = egui::Rect::from_min_size(
                                                        egui::pos2(
                                                            card_rect.left() + 5.0,
                                                            card_rect.top() + 5.0,
                                                        ),
                                                        egui::vec2(badge_w, 17.0),
                                                    );
                                                    p.rect_filled(badge_rect, 3.5, badge_bg);
                                                    p.text(
                                                        badge_rect.center(),
                                                        egui::Align2::CENTER_CENTER,
                                                        badge_txt,
                                                        egui::FontId::proportional(11.0),
                                                        Color32::WHITE,
                                                    );

                                                    // Caption lines below thumbnail
                                                    let lbl_y1 =
                                                        card_rect.top() + thumb_box_h + 10.0;
                                                    p.text(
                                                        egui::pos2(card_rect.center().x, lbl_y1),
                                                        egui::Align2::CENTER_CENTER,
                                                        format!("Trang {}", slot + 1),
                                                        egui::FontId::proportional(11.5),
                                                        Color32::from_rgb(25, 30, 38),
                                                    );
                                                    let sub_lbl = if is_moved {
                                                        format!("(gốc: #{})", orig_pno + 1)
                                                    } else {
                                                        format!(
                                                            "{:.0}×{:.0} mm",
                                                            pw * 25.4 / 72.0,
                                                            ph * 25.4 / 72.0
                                                        )
                                                    };
                                                    let sub_col = if is_moved {
                                                        Color32::from_rgb(0xD8, 0x56, 0x00)
                                                    } else {
                                                        Color32::from_rgb(110, 116, 126)
                                                    };
                                                    p.text(
                                                        egui::pos2(
                                                            card_rect.center().x,
                                                            lbl_y1 + 14.0,
                                                        ),
                                                        egui::Align2::CENTER_CENTER,
                                                        sub_lbl,
                                                        egui::FontId::proportional(10.0),
                                                        sub_col,
                                                    );
                                                }

                                                if let Some(s) = clicked_slot {
                                                    st.selected_slot = s;
                                                    st.move_target_1based = s + 1;
                                                }
                                                if let Some(s) = started_drag_slot {
                                                    st.selected_slot = s;
                                                    st.move_target_1based = s + 1;
                                                    st.dragging_slot = Some(s);
                                                }

                                                // Active Drag-and-Drop tracking, auto-scroll, and insertion indicator bar
                                                if let Some(from_slot) = st.dragging_slot {
                                                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                                                    let ptr_pos = ctx.input(|i| {
                                                        i.pointer
                                                            .interact_pos()
                                                            .or_else(|| i.pointer.hover_pos())
                                                    });

                                                    if let Some(ptr) = ptr_pos {
                                                        // Smooth edge auto-scroll when dragging near top/bottom of scroll viewport
                                                        let edge_zone = 34.0_f32;
                                                        if ptr.y < clip_rect.top() + edge_zone
                                                            && ptr.y >= clip_rect.top() - 24.0
                                                        {
                                                            ui.scroll_with_delta(egui::vec2(
                                                                0.0, 9.0,
                                                            ));
                                                            ctx.request_repaint();
                                                        } else if ptr.y
                                                            > clip_rect.bottom() - edge_zone
                                                            && ptr.y <= clip_rect.bottom() + 24.0
                                                        {
                                                            ui.scroll_with_delta(egui::vec2(
                                                                0.0, -9.0,
                                                            ));
                                                            ctx.request_repaint();
                                                        }

                                                        let boundary =
                                                            compute_reorder_drop_boundary(
                                                                ptr,
                                                                &card_rects,
                                                                gap,
                                                            );
                                                        st.drop_boundary = Some(boundary);

                                                        // Draw vivid blue insertion marker bar at target boundary
                                                        if let Some((bar_x, bar_top, bar_bot)) =
                                                            compute_reorder_indicator_line(
                                                                boundary,
                                                                &card_rects,
                                                                gap,
                                                            )
                                                        {
                                                            let p = ui.painter();
                                                            let bar_col = Color32::from_rgb(
                                                                0x00, 0x78, 0xD7,
                                                            );
                                                            p.line_segment(
                                                                [
                                                                    egui::pos2(bar_x, bar_top),
                                                                    egui::pos2(bar_x, bar_bot),
                                                                ],
                                                                egui::Stroke::new(3.5_f32, bar_col),
                                                            );
                                                            p.circle_filled(
                                                                egui::pos2(bar_x, bar_top),
                                                                4.5,
                                                                bar_col,
                                                            );
                                                            p.circle_filled(
                                                                egui::pos2(bar_x, bar_bot),
                                                                4.5,
                                                                bar_col,
                                                            );
                                                        }

                                                        drag_ghost_info =
                                                            Some((from_slot, boundary, ptr));
                                                    }

                                                    // Commit drop when primary mouse button is released
                                                    if !ctx.input(|i| i.pointer.primary_down()) {
                                                        if let Some(boundary) = st.drop_boundary
                                                            && let Some(new_slot) =
                                                                apply_reorder_drop(
                                                                    &mut st.order,
                                                                    from_slot,
                                                                    boundary,
                                                                )
                                                        {
                                                            st.selected_slot = new_slot;
                                                            st.move_target_1based = new_slot + 1;
                                                        }
                                                        st.dragging_slot = None;
                                                        st.drop_boundary = None;
                                                    }
                                                }
                                            });
                                    });
                            },
                        );

                        ui.add_space(8.0);

                        // 2. Right Pane: Large Live Page Preview + Direct Slot Jump
                        ui.allocate_ui_with_layout(
                            egui::vec2(right_w, body_h),
                            egui::Layout::top_down(egui::Align::Center),
                            |ui| {
                                ui.set_width(right_w);
                                let sel_orig = st.order.get(st.selected_slot).copied().unwrap_or(0);
                                let (pw, ph) = st
                                    .page_sizes
                                    .get(sel_orig)
                                    .copied()
                                    .unwrap_or((595.28, 841.89));
                                ui.label(
                                    RichText::new("Xem trước trang đang chọn")
                                        .strong()
                                        .size(13.0),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "Vị trí mới: Trang {} / {}  •  Trang gốc: #{}",
                                        st.selected_slot + 1,
                                        total,
                                        sel_orig + 1
                                    ))
                                    .size(11.5)
                                    .color(Color32::from_rgb(45, 85, 145)),
                                );
                                ui.label(
                                    RichText::new(format!(
                                        "Kích thước: {:.1} × {:.1} cm",
                                        pw * 2.54 / 72.0,
                                        ph * 2.54 / 72.0
                                    ))
                                    .size(11.0)
                                    .color(Color32::from_rgb(100, 105, 115)),
                                );
                                ui.add_space(4.0);

                                let mat_w = (right_w - 6.0).max(180.0);
                                let mat_h = (body_h - 96.0).max(200.0);
                                egui::Frame::NONE
                                    .fill(Color32::from_rgb(0x8A, 0x8A, 0x8A))
                                    .stroke(egui::Stroke::new(
                                        1.0_f32,
                                        Color32::from_rgb(0x6E, 0x6E, 0x6E),
                                    ))
                                    .corner_radius(4.0)
                                    .show(ui, |ui| {
                                        let (mat_rect, _) = ui.allocate_exact_size(
                                            egui::vec2(mat_w, mat_h),
                                            egui::Sense::hover(),
                                        );
                                        let pad = 12.0_f32;
                                        let sc = ((mat_rect.width() - pad * 2.0) / pw.max(1.0))
                                            .min((mat_rect.height() - pad * 2.0) / ph.max(1.0))
                                            .max(0.05);
                                        let sheet_rect = egui::Rect::from_center_size(
                                            mat_rect.center(),
                                            egui::vec2(pw * sc, ph * sc),
                                        );
                                        let p = ui.painter();
                                        p.rect_filled(
                                            sheet_rect.translate(egui::vec2(3.0, 3.0)),
                                            0.0,
                                            Color32::from_black_alpha(65),
                                        );
                                        p.rect_filled(sheet_rect, 0.0, Color32::WHITE);
                                        if let Some((orig, ref tex)) = st.large_preview
                                            && orig == sel_orig
                                        {
                                            p.image(
                                                tex.id(),
                                                sheet_rect,
                                                egui::Rect::from_min_max(
                                                    egui::pos2(0.0, 0.0),
                                                    egui::pos2(1.0, 1.0),
                                                ),
                                                Color32::WHITE,
                                            );
                                        }
                                        p.rect_stroke(
                                            sheet_rect,
                                            0.0,
                                            egui::Stroke::new(1.0_f32, Color32::from_gray(85)),
                                            egui::StrokeKind::Inside,
                                        );
                                    });

                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.label("Chuyển tới trang:");
                                    ui.add_enabled(
                                        total > 1,
                                        egui::DragValue::new(&mut st.move_target_1based)
                                            .range(1..=total.max(1)),
                                    );
                                    if ui
                                        .add_enabled(
                                            total > 1
                                                && st.move_target_1based != st.selected_slot + 1,
                                            egui::Button::new("Di chuyển"),
                                        )
                                        .clicked()
                                    {
                                        let target = st.move_target_1based.saturating_sub(1);
                                        st.move_selected_to(target);
                                    }
                                });
                            },
                        );
                    });

                    // Progressive thumbnail streaming (up to 3 visible pages per frame so UI stays 60fps)
                    if !active_pdf_bytes.is_empty() && !visible_missing.is_empty() {
                        for &orig_pno in visible_missing.iter().take(3) {
                            let (pw, ph) = st
                                .page_sizes
                                .get(orig_pno)
                                .copied()
                                .unwrap_or((595.28, 841.89));
                            let sc = (240.0 / pw.max(ph).max(1.0)).clamp(0.18, 1.2);
                            let rw = ((pw * sc).round() as u32).clamp(64, 260);
                            let rh = ((ph * sc).round() as u32).clamp(64, 260);
                            if let Ok(rendered) =
                                pdf_engine::render_page_rgba(active_pdf_bytes, orig_pno, rw, rh)
                            {
                                let ci = ColorImage::from_rgba_unmultiplied(
                                    [rendered.width, rendered.height],
                                    &rendered.rgba,
                                );
                                let tex = ctx.load_texture(
                                    format!("reorder_thumb_{orig_pno}"),
                                    ci,
                                    TextureOptions::LINEAR,
                                );
                                st.thumbs.insert(orig_pno, tex);
                            }
                        }
                        if visible_missing.len() > 3 {
                            ctx.request_repaint();
                        }
                    }

                    // Floating drag badge following cursor while dragging a page card
                    if let Some((from_slot, boundary, ptr)) = drag_ghost_info
                        && let Some(&orig_pno) = st.order.get(from_slot)
                    {
                        let preview_dest = if boundary > from_slot {
                            boundary - 1
                        } else {
                            boundary
                        }
                        .min(total.saturating_sub(1));
                        egui::Area::new(egui::Id::new("reorder_drag_ghost_overlay"))
                            .order(egui::Order::Tooltip)
                            .interactable(false)
                            .fixed_pos(ptr + egui::vec2(12.0, 12.0))
                            .show(ctx, |ui| {
                                egui::Frame::NONE
                                    .fill(Color32::from_rgba_unmultiplied(15, 95, 185, 232))
                                    .stroke(egui::Stroke::new(1.0_f32, Color32::WHITE))
                                    .corner_radius(5.0)
                                    .inner_margin(egui::Margin::symmetric(10, 5))
                                    .show(ui, |ui| {
                                        ui.label(
                                            RichText::new(format!(
                                                "Trang gốc #{}  ➔  Vị trí mới: Trang {}",
                                                orig_pno + 1,
                                                preview_dest + 1
                                            ))
                                            .color(Color32::WHITE)
                                            .strong()
                                            .size(12.0),
                                        );
                                    });
                            });
                    }

                    // --- Bottom Footer Bar ---
                    ui.separator();
                    ui.horizontal(|ui| {
                        let changed = st.changed_count();
                        let summary = if total <= 1 {
                            "Tài liệu chỉ có 1 trang.".to_owned()
                        } else if changed > 0 {
                            format!(
                                "Tài liệu: {total} trang  •  Đã thay đổi vị trí {changed} trang"
                            )
                        } else {
                            format!(
                                "Tài liệu: {total} trang  •  Kéo thả thẻ trang để đổi thứ tự"
                            )
                        };
                        ui.label(
                            RichText::new(summary)
                                .size(11.5)
                                .color(if changed > 0 {
                                    Color32::from_rgb(0x00, 0x66, 0xB8)
                                } else {
                                    Color32::from_rgb(95, 100, 110)
                                }),
                        );

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Hủy bỏ").clicked() {
                                close_dialog = true;
                            }
                            let ok_btn = egui::Button::new(
                                RichText::new("Áp dụng (OK)").color(Color32::WHITE).strong(),
                            )
                            .fill(if st.is_modified() {
                                Color32::from_rgb(0, 120, 215)
                            } else {
                                Color32::from_rgb(130, 165, 200)
                            });
                            if ui.add_enabled(st.is_modified(), ok_btn).clicked() {
                                actions.push(DialogAction::ReorderPages {
                                    new_order: st.order.clone(),
                                });
                                close_dialog = true;
                            }
                        });
                    });
                });
        }

        ActiveDialog::RotatePages(st) => {
            Window::new(tr("Rotate Pages..."))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label("Hướng xoay:");
                    ui.radio_value(&mut st.angle_idx, 0, "90° cùng chiều kim đồng hồ (CW)");
                    ui.radio_value(&mut st.angle_idx, 1, "90° ngược chiều kim đồng hồ (CCW)");
                    ui.radio_value(&mut st.angle_idx, 2, "180°");
                    ui.separator();
                    ui.label("Phạm vi:");
                    ui.radio_value(&mut st.scope, 0, format!("Trang hiện tại ({})", st.current_page + 1));
                    ui.radio_value(&mut st.scope, 1, format!("Tất cả ({} trang)", st.total_pages));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut st.scope, 2, "Dải trang:");
                        ui.add_enabled(
                            st.scope == 2,
                            TextEdit::singleline(&mut st.range_str).desired_width(140.0),
                        );
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            let delta_deg = match st.angle_idx {
                                0 => 90,
                                1 => -90,
                                _ => 180,
                            };
                            let pages = match st.scope {
                                0 => vec![st.current_page],
                                1 => (0..st.total_pages).collect(),
                                _ => parse_page_range(&st.range_str, st.total_pages),
                            };
                            actions.push(DialogAction::RotatePages { pages, delta_deg });
                            close_dialog = true;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::CropPages(st) => {
            Window::new(tr("Crop Pages..."))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    egui::Grid::new("crop_grid").num_columns(2).show(ui, |ui| {
                        ui.label("Lề trên (Top pt):");
                        ui.add(egui::DragValue::new(&mut st.top).range(0.0..=500.0).speed(1.0));
                        ui.end_row();
                        ui.label("Lề dưới (Bottom pt):");
                        ui.add(egui::DragValue::new(&mut st.bottom).range(0.0..=500.0).speed(1.0));
                        ui.end_row();
                        ui.label("Lề trái (Left pt):");
                        ui.add(egui::DragValue::new(&mut st.left).range(0.0..=500.0).speed(1.0));
                        ui.end_row();
                        ui.label("Lề phải (Right pt):");
                        ui.add(egui::DragValue::new(&mut st.right).range(0.0..=500.0).speed(1.0));
                        ui.end_row();
                    });
                    ui.checkbox(&mut st.all_pages, "Áp dụng cho tất cả các trang");
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            let pages = if st.all_pages {
                                (0..st.total_pages).collect()
                            } else {
                                vec![st.current_page]
                            };
                            actions.push(DialogAction::CropPages {
                                pages,
                                top: st.top,
                                bottom: st.bottom,
                                left: st.left,
                                right: st.right,
                            });
                            close_dialog = true;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::OcrExtract(st) => {
            // Poll background extraction result
            if let Ok(mut guard) = st.shared_result.lock()
                && let Some(res) = guard.take()
            {
                match res {
                    Ok(text) => st.output_text = text,
                    Err(e) => actions.push(DialogAction::ErrorMessage(e)),
                }
            }
            let is_running = *st.running.lock().unwrap_or_else(|e| e.into_inner());
            let (done_p, total_p) = *st.progress.lock().unwrap_or_else(|e| e.into_inner());

            Window::new(tr("OCR Pages... / Extract Text"))
                .collapsible(false)
                .default_width(600.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut st.scope, 0, format!("Trang hiện tại ({})", st.current_page + 1));
                        ui.radio_value(&mut st.scope, 1, format!("Tất cả ({} trang)", st.total_pages));
                        ui.radio_value(&mut st.scope, 2, "Dải trang:");
                        ui.add_enabled(
                            st.scope == 2,
                            TextEdit::singleline(&mut st.range_str).desired_width(100.0),
                        );
                    });

                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!is_running, egui::Button::new("Trích xuất văn bản"))
                            .clicked()
                        {
                            let pages: Vec<usize> = match st.scope {
                                0 => vec![st.current_page],
                                1 => (0..st.total_pages).collect(),
                                _ => parse_page_range(&st.range_str, st.total_pages),
                            };
                            let bytes = active_pdf_bytes.to_vec();
                            let running = Arc::clone(&st.running);
                            let progress = Arc::clone(&st.progress);
                            let result_slot = Arc::clone(&st.shared_result);
                            *running.lock().unwrap() = true;
                            *progress.lock().unwrap() = (0, pages.len());
                            let ctx_clone = ctx.clone();
                            std::thread::spawn(move || {
                                let mut combined = String::new();
                                for (i, pno) in pages.iter().enumerate() {
                                    if !*running.lock().unwrap() {
                                        break;
                                    }
                                    if let Ok(t) = pdf_engine::extract_page_text(&bytes, *pno) {
                                        if !combined.is_empty() {
                                            combined.push_str("\n\n--- Page ");
                                            combined.push_str(&(pno + 1).to_string());
                                            combined.push_str(" ---\n");
                                        }
                                        combined.push_str(&t);
                                    }
                                    *progress.lock().unwrap() = (i + 1, pages.len());
                                    ctx_clone.request_repaint();
                                }
                                *result_slot.lock().unwrap() = Ok(combined).into();
                                *running.lock().unwrap() = false;
                                ctx_clone.request_repaint();
                            });
                        }
                        if is_running {
                            ui.spinner();
                            ui.label(format!("Đang trích xuất {done_p}/{total_p}..."));
                            if ui.button("Dừng").clicked() {
                                *st.running.lock().unwrap() = false;
                            }
                        }
                    });

                    let word_count = st.output_text.split_whitespace().count();
                    let char_count = st.output_text.chars().count();
                    ui.label(format!("Số từ: {word_count}  |  Số ký tự: {char_count}"));

                    ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                        ui.add(
                            TextEdit::multiline(&mut st.output_text)
                                .desired_width(f32::INFINITY)
                                .desired_rows(14),
                        );
                    });

                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Sao chép Clipboard").clicked() {
                            ctx.copy_text(st.output_text.clone());
                            actions.push(DialogAction::StatusMessage("Đã sao chép văn bản trích xuất.".to_owned()));
                        }
                        if ui.button("Lưu ra .txt...").clicked()
                            && let Some(p) = rfd::FileDialog::new()
                                .add_filter("Text", &["txt"])
                                .set_file_name("extracted_text.txt")
                                .save_file()
                        {
                            match std::fs::write(&p, &st.output_text) {
                                Ok(()) => actions.push(DialogAction::StatusMessage(format!(
                                    "Đã lưu văn bản ra {}",
                                    p.display()
                                ))),
                                Err(e) => actions.push(DialogAction::ErrorMessage(e.to_string())),
                            }
                        }
                        if ui.button("Đóng").clicked() {
                            *st.running.lock().unwrap() = false;
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::DocProperties(st) => {
            let mut open = true;
            Window::new(tr("Document Properties"))
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(680.0)
                .min_width(680.0)
                .max_width(680.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .frame(
                    egui::Frame::window(&ctx.style())
                        .fill(Color32::from_rgb(0xF0, 0xF0, 0xF0))
                        .inner_margin(egui::Margin::symmetric(12, 10)),
                )
                .show(ctx, |ui| {
                    let border_col = Color32::from_rgb(0xB8, 0xB8, 0xB8);
                    let group_border = Color32::from_rgb(0xCE, 0xCE, 0xCE);
                    let pane_bg = Color32::from_rgb(0xF5, 0xF5, 0xF5);
                    let tab_yellow = Color32::from_rgb(0xFF, 0xF9, 0xC4);

                    // Qt-style yellow active tab ("Mô tả" / "Description") matching V1.5 Python
                    ui.spacing_mut().item_spacing.y = 0.0;
                    let (tab_rect, _) =
                        ui.allocate_exact_size(egui::vec2(124.0, 26.0), egui::Sense::hover());
                    {
                        let p = ui.painter();
                        let tab_cr = egui::CornerRadius {
                            nw: 3,
                            ne: 3,
                            sw: 0,
                            se: 0,
                        };
                        p.rect_filled(tab_rect, tab_cr, tab_yellow);
                        p.rect_stroke(
                            tab_rect,
                            tab_cr,
                            egui::Stroke::new(1.0_f32, border_col),
                            egui::StrokeKind::Inside,
                        );
                    }
                    ui.put(
                        tab_rect,
                        egui::Label::new(
                            RichText::new(tr("Description"))
                                .strong()
                                .size(13.0)
                                .color(Color32::from_rgb(0x1E, 0x1E, 0x1E)),
                        ),
                    );

                    // Tab pane frame connected cleanly beneath the yellow tab
                    let pane_resp = egui::Frame::NONE
                        .fill(pane_bg)
                        .stroke(egui::Stroke::new(1.0_f32, border_col))
                        .inner_margin(egui::Margin::symmetric(14, 12))
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 6.0;
                            ui.set_width(ui.available_width());

                            let prop_row = |ui: &mut egui::Ui, label: &str, value: &str| {
                                ui.horizontal(|ui| {
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(108.0, 24.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new(label)
                                                    .size(13.0)
                                                    .color(Color32::from_rgb(0x1E, 0x1E, 0x1E)),
                                            );
                                        },
                                    );
                                    ui.scope(|ui| {
                                        let v = ui.visuals_mut();
                                        v.extreme_bg_color = Color32::WHITE;
                                        v.widgets.inactive.bg_stroke = egui::Stroke::new(
                                            1.0_f32,
                                            Color32::from_rgb(0xC8, 0xC8, 0xC8),
                                        );
                                        v.widgets.hovered.bg_stroke = egui::Stroke::new(
                                            1.0_f32,
                                            Color32::from_rgb(0x96, 0xB4, 0xD2),
                                        );
                                        v.widgets.active.bg_stroke = egui::Stroke::new(
                                            1.0_f32,
                                            Color32::from_rgb(0x00, 0x78, 0xD7),
                                        );
                                        v.widgets.inactive.corner_radius =
                                            egui::CornerRadius::same(3);
                                        v.widgets.hovered.corner_radius =
                                            egui::CornerRadius::same(3);
                                        v.widgets.active.corner_radius =
                                            egui::CornerRadius::same(3);
                                        let mut ro_text: &str = value;
                                        ui.add_sized(
                                            egui::vec2(ui.available_width(), 24.0),
                                            TextEdit::singleline(&mut ro_text)
                                                .margin(egui::Margin::symmetric(8, 4))
                                                .text_color(Color32::from_rgb(0x1E, 0x1E, 0x1E)),
                                        );
                                    });
                                });
                            };

                            let group_box = |ui: &mut egui::Ui,
                                             title: &str,
                                             body: &dyn Fn(&mut egui::Ui)| {
                                ui.label(
                                    RichText::new(title)
                                        .size(13.0)
                                        .color(Color32::from_rgb(0x1E, 0x1E, 0x1E)),
                                );
                                egui::Frame::NONE
                                    .fill(Color32::from_rgb(0xF0, 0xF0, 0xF0))
                                    .stroke(egui::Stroke::new(1.0_f32, group_border))
                                    .corner_radius(egui::CornerRadius::same(2))
                                    .inner_margin(egui::Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.spacing_mut().item_spacing.y = 6.0;
                                        body(ui);
                                    });
                            };

                            // GroupBox 1: File Info ("Thông tin tệp")
                            let file_info_title = tr("File Info");
                            group_box(ui, &file_info_title, &|ui| {
                                prop_row(ui, &tr("File name:"), &st.file_name);
                                if st.has_file {
                                    prop_row(ui, &tr("Location:"), &st.location);
                                    prop_row(ui, &tr("Created:"), &st.created);
                                    prop_row(ui, &tr("Modified:"), &st.modified);
                                    prop_row(ui, &tr("File Size:"), &st.file_size);
                                }
                            });

                            ui.add_space(6.0);

                            // GroupBox 2: Document Info ("Thông tin tài liệu")
                            let doc_info_title = tr("Document Info");
                            let pages_str = st.meta.page_count.to_string();
                            group_box(ui, &doc_info_title, &|ui| {
                                prop_row(ui, &tr("Title:"), &st.meta.title);
                                prop_row(ui, &tr("Author:"), &st.meta.author);
                                prop_row(ui, &tr("Subject:"), &st.meta.subject);
                                prop_row(ui, &tr("Keywords:"), &st.meta.keywords);
                                prop_row(ui, &tr("PDF Producer:"), &st.meta.producer);
                                prop_row(ui, &tr("Application:"), &st.meta.creator);
                                prop_row(ui, &tr("PDF Version:"), &st.meta.pdf_version);
                                prop_row(ui, &tr("Pages Count:"), &pages_str);
                            });
                        });

                    // Blend the active yellow tab's bottom edge into the pane top border
                    ui.painter().line_segment(
                        [
                            egui::pos2(tab_rect.left() + 1.0, pane_resp.response.rect.top()),
                            egui::pos2(tab_rect.right() - 1.0, pane_resp.response.rect.top()),
                        ],
                        egui::Stroke::new(2.0_f32, tab_yellow),
                    );

                    ui.add_space(10.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let ok_btn = egui::Button::new(
                            RichText::new(tr("OK"))
                                .size(13.0)
                                .color(Color32::from_rgb(0x1E, 0x1E, 0x1E)),
                        )
                        .fill(Color32::from_rgb(0xFD, 0xFD, 0xFD))
                        .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(0xB8, 0xB8, 0xB8)))
                        .corner_radius(egui::CornerRadius::same(3))
                        .min_size(egui::vec2(76.0, 26.0));
                        if ui.add(ok_btn).clicked() {
                            close_dialog = true;
                        }
                    });
                });

            if !open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                close_dialog = true;
            }
        }

        ActiveDialog::Print(st) => {
            let resolved_pages = printing::resolve_print_pages(
                &st.opts,
                st.current_page,
                st.total_pages,
            );
            if resolved_pages.is_empty() {
                st.preview_page = 0;
            } else if st.preview_page >= resolved_pages.len() {
                st.preview_page = resolved_pages.len() - 1;
            }
            let active_preview_pno = resolved_pages.get(st.preview_page).copied();

            // Render crisp aspect-ratio-preserving preview thumbnail lazily (keyed by page & grayscale)
            if let Some(pno) = active_preview_pno {
                let need_preview = st
                    .preview_tex
                    .as_ref()
                    .is_none_or(|(p, gray, _, _, _)| *p != pno || *gray != st.opts.grayscale);
                if need_preview {
                    let (pw, ph) = pdf_engine::get_page_infos(active_pdf_bytes)
                        .ok()
                        .and_then(|infos| infos.get(pno).map(|p| (p.width_pt, p.height_pt)))
                        .unwrap_or((595.28, 841.89));
                    let scale = (480.0 / pw.max(ph).max(1.0)).clamp(0.25, 2.0);
                    let rw = ((pw * scale).round() as u32).clamp(120, 560);
                    let rh = ((ph * scale).round() as u32).clamp(120, 560);
                    if let Ok(mut rendered) =
                        pdf_engine::render_page_rgba(active_pdf_bytes, pno, rw, rh)
                    {
                        if st.opts.grayscale {
                            for px in rendered.rgba.chunks_exact_mut(4) {
                                let g = ((0.299 * px[0] as f32)
                                    + (0.587 * px[1] as f32)
                                    + (0.114 * px[2] as f32))
                                    .round()
                                    .clamp(0.0, 255.0) as u8;
                                px[0] = g;
                                px[1] = g;
                                px[2] = g;
                            }
                        }
                        let ci = ColorImage::from_rgba_unmultiplied(
                            [rendered.width, rendered.height],
                            &rendered.rgba,
                        );
                        let tex = ctx.load_texture("print_preview", ci, TextureOptions::LINEAR);
                        st.preview_tex = Some((pno, st.opts.grayscale, pw, ph, tex));
                    }
                }
            }

            let screen = ctx.screen_rect();
            let dlg_w = (screen.width() - 40.0).clamp(640.0, 880.0);
            let dlg_h = (screen.height() - 60.0).clamp(470.0, 610.0);
            let left_w = (dlg_w * 0.55).clamp(365.0, 470.0);
            let right_w = (dlg_w - left_w - 30.0).max(230.0);
            let content_h = (dlg_h - 54.0).max(360.0);

            Window::new(tr("Print..."))
                .collapsible(false)
                .resizable(false)
                .fixed_size(egui::vec2(dlg_w, dlg_h))
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    let card_frame = || {
                        egui::Frame::NONE
                            .fill(Color32::from_rgb(0xFA, 0xFB, 0xFD))
                            .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(0xD5, 0xDA, 0xE2)))
                            .corner_radius(4.0)
                            .inner_margin(egui::Margin::symmetric(8, 6))
                    };

                    ui.horizontal_top(|ui| {
                        // ---- Left Column: Bounded scrollable print options ----
                        ui.allocate_ui_with_layout(
                            egui::vec2(left_w, content_h),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(left_w);
                                ScrollArea::vertical()
                                    .id_salt("print_opts_scroll")
                                    .max_height(content_h)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        let card_w = (left_w - 16.0).max(300.0);

                                        // 1. Printer Group
                                        card_frame().show(ui, |ui| {
                                            ui.set_width(card_w);
                                            ui.label(RichText::new("Máy in").strong());
                                            ui.add_space(2.0);
                                            ui.horizontal(|ui| {
                                                let prev_printer = st.opts.printer_name.clone();
                                                ComboBox::from_id_salt("printer_combo")
                                                    .width((card_w - 42.0).max(180.0))
                                                    .selected_text(if st.opts.printer_name.is_empty() {
                                                        "(Chưa có máy in)"
                                                    } else {
                                                        st.opts.printer_name.as_str()
                                                    })
                                                    .show_ui(ui, |ui| {
                                                        for p in &st.printers {
                                                            ui.selectable_value(
                                                                &mut st.opts.printer_name,
                                                                p.clone(),
                                                                p,
                                                            );
                                                        }
                                                    });
                                                if st.opts.printer_name != prev_printer {
                                                    st.opts.driver_devmode = None;
                                                    printing::sync_printer_defaults(&mut st.opts);
                                                    st.preview_tex = None;
                                                }
                                                if ui
                                                    .button("↻")
                                                    .on_hover_text("Làm mới danh sách máy in")
                                                    .clicked()
                                                {
                                                    let (pr, def) = printing::list_printers();
                                                    st.printers = pr;
                                                    if st.opts.printer_name.is_empty()
                                                        && let Some(d) = def
                                                    {
                                                        st.opts.printer_name = d;
                                                        st.opts.driver_devmode = None;
                                                        printing::sync_printer_defaults(&mut st.opts);
                                                    }
                                                }
                                            });
                                            ui.add_space(3.0);
                                            ui.horizontal(|ui| {
                                                if ui
                                                    .add_enabled(
                                                        !st.opts.printer_name.is_empty(),
                                                        egui::Button::new(tr("Thuộc tính...")),
                                                    )
                                                    .on_hover_text(
                                                        "Mở hộp thoại cài đặt riêng của trình điều khiển máy in",
                                                    )
                                                    .clicked()
                                                {
                                                    if printing::open_printer_properties(&mut st.opts) {
                                                        st.preview_tex = None;
                                                    }
                                                }
                                                ui.label(
                                                    RichText::new(format!(
                                                        "({} máy in khả dụng)",
                                                        st.printers.len()
                                                    ))
                                                    .size(11.0)
                                                    .color(Color32::GRAY),
                                                );
                                            });
                                        });
                                        ui.add_space(6.0);

                                        // 2. Page Range Group
                                        card_frame().show(ui, |ui| {
                                            ui.set_width(card_w);
                                            ui.label(RichText::new(tr("Page Range")).strong());
                                            ui.add_space(2.0);
                                            ui.horizontal(|ui| {
                                                ui.radio_value(
                                                    &mut st.opts.range_mode,
                                                    PageRangeMode::All,
                                                    format!("{} (1 - {})", tr("Tất cả"), st.total_pages),
                                                );
                                                ui.add_space(8.0);
                                                ui.radio_value(
                                                    &mut st.opts.range_mode,
                                                    PageRangeMode::Current,
                                                    format!("{} ({})", tr("Trang hiện tại"), st.current_page + 1),
                                                );
                                            });
                                            ui.horizontal(|ui| {
                                                ui.radio_value(
                                                    &mut st.opts.range_mode,
                                                    PageRangeMode::Custom,
                                                    "Các trang:",
                                                );
                                                ui.add_enabled(
                                                    st.opts.range_mode == PageRangeMode::Custom,
                                                    TextEdit::singleline(&mut st.opts.custom_range)
                                                        .desired_width((card_w - 110.0).max(120.0))
                                                        .hint_text(tr("ví dụ: 1-3, 5, 8")),
                                                );
                                            });
                                            ui.horizontal(|ui| {
                                                ui.label("Tập con:");
                                                ComboBox::from_id_salt("print_subset")
                                                    .width(120.0)
                                                    .selected_text(match st.opts.subset {
                                                        PageSubset::All => "Tất cả",
                                                        PageSubset::OddOnly => "Chỉ trang lẻ",
                                                        PageSubset::EvenOnly => "Chỉ trang chẵn",
                                                    })
                                                    .show_ui(ui, |ui| {
                                                        ui.selectable_value(
                                                            &mut st.opts.subset,
                                                            PageSubset::All,
                                                            "Tất cả",
                                                        );
                                                        ui.selectable_value(
                                                            &mut st.opts.subset,
                                                            PageSubset::OddOnly,
                                                            "Chỉ trang lẻ",
                                                        );
                                                        ui.selectable_value(
                                                            &mut st.opts.subset,
                                                            PageSubset::EvenOnly,
                                                            "Chỉ trang chẵn",
                                                        );
                                                    });
                                                ui.checkbox(&mut st.opts.reverse_order, "In ngược");
                                            });
                                        });
                                        ui.add_space(6.0);

                                        // 3. Copies Group
                                        card_frame().show(ui, |ui| {
                                            ui.set_width(card_w);
                                            ui.label(RichText::new(tr("Số bản sao")).strong());
                                            ui.add_space(2.0);
                                            ui.horizontal(|ui| {
                                                ui.label(tr("Số lượng bản sao:"));
                                                ui.add(
                                                    egui::DragValue::new(&mut st.opts.copies)
                                                        .range(1..=999),
                                                );
                                                ui.add_space(8.0);
                                                ui.checkbox(
                                                    &mut st.opts.collate,
                                                    "Phân trang theo bộ (Collate)",
                                                );
                                            });
                                        });
                                        ui.add_space(6.0);

                                        // 4. Scaling, Orientation, Paper Size & Duplex Group
                                        card_frame().show(ui, |ui| {
                                            ui.set_width(card_w);
                                            ui.label(RichText::new(tr("Tỷ lệ & Hướng trang")).strong());
                                            ui.add_space(2.0);
                                            egui::Grid::new("print_scale_grid")
                                                .num_columns(2)
                                                .spacing(egui::vec2(10.0, 5.0))
                                                .show(ui, |ui| {
                                                    ui.label(tr("Tỷ lệ:"));
                                                    ui.horizontal(|ui| {
                                                        ComboBox::from_id_salt("print_scaling")
                                                            .width(170.0)
                                                            .selected_text(match st.opts.scaling {
                                                                PrintScaling::FitToMargins => tr("Vừa lề máy in"),
                                                                PrintScaling::ActualSize => "Kích thước thực (100%)".to_owned(),
                                                                PrintScaling::ShrinkOversized => "Thu nhỏ trang quá khổ".to_owned(),
                                                                PrintScaling::CustomPercent => tr("Tỷ lệ tùy chỉnh"),
                                                            })
                                                            .show_ui(ui, |ui| {
                                                                ui.selectable_value(
                                                                    &mut st.opts.scaling,
                                                                    PrintScaling::FitToMargins,
                                                                    tr("Vừa lề máy in"),
                                                                );
                                                                ui.selectable_value(
                                                                    &mut st.opts.scaling,
                                                                    PrintScaling::ActualSize,
                                                                    "Kích thước thực (100%)",
                                                                );
                                                                ui.selectable_value(
                                                                    &mut st.opts.scaling,
                                                                    PrintScaling::ShrinkOversized,
                                                                    "Thu nhỏ trang quá khổ",
                                                                );
                                                                ui.selectable_value(
                                                                    &mut st.opts.scaling,
                                                                    PrintScaling::CustomPercent,
                                                                    tr("Tỷ lệ tùy chỉnh"),
                                                                );
                                                            });
                                                        if st.opts.scaling == PrintScaling::CustomPercent {
                                                            ui.add(
                                                                egui::DragValue::new(
                                                                    &mut st.opts.custom_scale_pct,
                                                                )
                                                                .range(10..=400)
                                                                .suffix("%"),
                                                            );
                                                        }
                                                    });
                                                    ui.end_row();

                                                    ui.label("Hướng trang:");
                                                    ComboBox::from_id_salt("print_orient")
                                                        .width(170.0)
                                                        .selected_text(match st.opts.orientation {
                                                            PrintOrientation::Auto => tr("Tự động"),
                                                            PrintOrientation::Portrait => "Dọc (Portrait)".to_owned(),
                                                            PrintOrientation::Landscape => "Ngang (Landscape)".to_owned(),
                                                        })
                                                        .show_ui(ui, |ui| {
                                                            ui.selectable_value(
                                                                &mut st.opts.orientation,
                                                                PrintOrientation::Auto,
                                                                tr("Tự động"),
                                                            );
                                                            ui.selectable_value(
                                                                &mut st.opts.orientation,
                                                                PrintOrientation::Portrait,
                                                                "Dọc (Portrait)",
                                                            );
                                                            ui.selectable_value(
                                                                &mut st.opts.orientation,
                                                                PrintOrientation::Landscape,
                                                                "Ngang (Landscape)",
                                                            );
                                                        });
                                                    ui.end_row();

                                                    ui.label("Khổ giấy:");
                                                    let cur_paper_lbl = if st.opts.paper_size.eq_ignore_ascii_case("auto") {
                                                        tr("Tự động / Mặc định")
                                                    } else {
                                                        st.opts.paper_size.clone()
                                                    };
                                                    ComboBox::from_id_salt("print_paper")
                                                        .width(170.0)
                                                        .selected_text(cur_paper_lbl)
                                                        .show_ui(ui, |ui| {
                                                            for (val, lbl) in [
                                                                ("auto", tr("Tự động / Mặc định")),
                                                                ("A4", "A4".to_owned()),
                                                                ("Letter", "Letter".to_owned()),
                                                                ("Legal", "Legal".to_owned()),
                                                                ("A3", "A3".to_owned()),
                                                                ("A5", "A5".to_owned()),
                                                            ] {
                                                                if ui
                                                                    .selectable_label(
                                                                        st.opts.paper_size.eq_ignore_ascii_case(val),
                                                                        lbl,
                                                                    )
                                                                    .clicked()
                                                                {
                                                                    st.opts.paper_size = val.to_owned();
                                                                }
                                                            }
                                                        });
                                                    ui.end_row();

                                                    ui.label("In 2 mặt:");
                                                    ComboBox::from_id_salt("print_duplex")
                                                        .width(170.0)
                                                        .selected_text(match st.opts.duplex {
                                                            PrintDuplex::Auto => "Mặc định máy in",
                                                            PrintDuplex::None => "1 mặt (Không)",
                                                            PrintDuplex::LongEdge => "2 mặt (Cạnh dài)",
                                                            PrintDuplex::ShortEdge => "2 mặt (Cạnh ngắn)",
                                                        })
                                                        .show_ui(ui, |ui| {
                                                            ui.selectable_value(
                                                                &mut st.opts.duplex,
                                                                PrintDuplex::Auto,
                                                                "Mặc định máy in",
                                                            );
                                                            ui.selectable_value(
                                                                &mut st.opts.duplex,
                                                                PrintDuplex::None,
                                                                "1 mặt (Không)",
                                                            );
                                                            ui.selectable_value(
                                                                &mut st.opts.duplex,
                                                                PrintDuplex::LongEdge,
                                                                "2 mặt (Cạnh dài)",
                                                            );
                                                            ui.selectable_value(
                                                                &mut st.opts.duplex,
                                                                PrintDuplex::ShortEdge,
                                                                "2 mặt (Cạnh ngắn)",
                                                            );
                                                        });
                                                    ui.end_row();
                                                });
                                        });
                                        ui.add_space(6.0);

                                        // 5. Page Handling Group
                                        card_frame().show(ui, |ui| {
                                            ui.set_width(card_w);
                                            ui.label(RichText::new(tr("Xử lý trang")).strong());
                                            ui.add_space(2.0);
                                            ui.horizontal(|ui| {
                                                if ui
                                                    .checkbox(
                                                        &mut st.opts.auto_center,
                                                        tr("Tự động xoay và căn giữa"),
                                                    )
                                                    .changed()
                                                {
                                                    st.opts.auto_rotate = st.opts.auto_center;
                                                }
                                                ui.add_space(8.0);
                                                if ui
                                                    .checkbox(&mut st.opts.grayscale, "In thang xám")
                                                    .changed()
                                                {
                                                    st.preview_tex = None;
                                                }
                                            });
                                        });
                                    });
                            },
                        );

                        ui.add_space(8.0);

                        // ---- Right Column: Bounded Live Preview Panel ----
                        ui.allocate_ui_with_layout(
                            egui::vec2(right_w, content_h),
                            egui::Layout::top_down(egui::Align::Center),
                            |ui| {
                                ui.set_width(right_w);
                                ui.label(RichText::new(tr("Xem trước")).strong().size(13.0));
                                let (cur_pw, cur_ph) = st
                                    .preview_tex
                                    .as_ref()
                                    .map(|(_, _, pw, ph, _)| (*pw, *ph))
                                    .unwrap_or((595.28, 841.89));
                                let preview_is_land = match st.opts.orientation {
                                    PrintOrientation::Portrait => false,
                                    PrintOrientation::Landscape => true,
                                    PrintOrientation::Auto => st.opts.auto_center && cur_pw > cur_ph,
                                };
                                let orient_txt = if preview_is_land { "Ngang" } else { "Dọc" };
                                let scale_txt = match st.opts.scaling {
                                    PrintScaling::FitToMargins => "Vừa lề".to_owned(),
                                    PrintScaling::ActualSize => "100%".to_owned(),
                                    PrintScaling::ShrinkOversized => "Thu nhỏ".to_owned(),
                                    PrintScaling::CustomPercent => {
                                        format!("{}%", st.opts.custom_scale_pct.clamp(10, 400))
                                    }
                                };
                                ui.label(
                                    RichText::new(format!(
                                        "Sẽ in {} trang • {} {} • {}",
                                        resolved_pages.len(),
                                        if st.opts.paper_size.eq_ignore_ascii_case("auto") {
                                            "Mặc định"
                                        } else {
                                            st.opts.paper_size.as_str()
                                        },
                                        orient_txt,
                                        scale_txt,
                                    ))
                                    .size(11.0)
                                    .color(Color32::from_rgb(90, 95, 105)),
                                );
                                ui.add_space(4.0);

                                let mat_w = (right_w - 8.0).max(180.0);
                                let mat_h = (content_h - 78.0).max(240.0);
                                egui::Frame::NONE
                                    .fill(Color32::from_rgb(0x8A, 0x8A, 0x8A))
                                    .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(0x6E, 0x6E, 0x6E)))
                                    .corner_radius(3.0)
                                    .show(ui, |ui| {
                                        let (mat_rect, _) = ui.allocate_exact_size(
                                            egui::vec2(mat_w, mat_h),
                                            egui::Sense::hover(),
                                        );
                                        if resolved_pages.is_empty() {
                                            ui.painter().text(
                                                mat_rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                "Không có trang nào khớp điều kiện in",
                                                egui::FontId::proportional(12.0),
                                                Color32::WHITE,
                                            );
                                        } else if let Some((_, _, pw, ph, ref tex)) = st.preview_tex {
                                            let layout = compute_print_preview_layout(
                                                pw,
                                                ph,
                                                &st.opts,
                                                mat_rect,
                                            );
                                            let p = ui.painter();
                                            // Paper drop shadow + crisp white sheet shaped like the selected paper & orientation
                                            p.rect_filled(
                                                layout.sheet_rect.translate(egui::vec2(3.0, 3.0)),
                                                0.0,
                                                Color32::from_black_alpha(70),
                                            );
                                            p.rect_filled(layout.sheet_rect, 0.0, Color32::WHITE);
                                            // Clip rendered PDF content cleanly to the physical paper sheet edges
                                            p.with_clip_rect(layout.sheet_rect).image(
                                                tex.id(),
                                                layout.content_rect,
                                                egui::Rect::from_min_max(
                                                    egui::pos2(0.0, 0.0),
                                                    egui::pos2(1.0, 1.0),
                                                ),
                                                Color32::WHITE,
                                            );
                                            p.rect_stroke(
                                                layout.sheet_rect,
                                                0.0,
                                                egui::Stroke::new(1.0_f32, Color32::from_rgb(0x66, 0x66, 0x66)),
                                                egui::StrokeKind::Inside,
                                            );
                                        } else {
                                            ui.painter().text(
                                                mat_rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                tr("Đang tải xem trước..."),
                                                egui::FontId::proportional(12.0),
                                                Color32::WHITE,
                                            );
                                        }
                                    });

                                ui.add_space(6.0);
                                let total_to_print = resolved_pages.len();
                                let nav_lbl = if let Some(actual_pno) = active_preview_pno {
                                    if actual_pno != st.preview_page || total_to_print != st.total_pages {
                                        format!(
                                            "{} {} / {} (gốc #{})",
                                            tr("Page"),
                                            st.preview_page + 1,
                                            total_to_print,
                                            actual_pno + 1
                                        )
                                    } else {
                                        format!(
                                            "{} {} / {}",
                                            tr("Page"),
                                            st.preview_page + 1,
                                            total_to_print
                                        )
                                    }
                                } else {
                                    format!("{} 0 / 0", tr("Page"))
                                };
                                ui.horizontal(|ui| {
                                    let nav_w = if nav_lbl.len() > 14 { 185.0_f32 } else { 130.0_f32 };
                                    let pad = ((right_w - nav_w) * 0.5).max(0.0);
                                    ui.add_space(pad);
                                    if ui
                                        .add_enabled(st.preview_page > 0, egui::Button::new("◀"))
                                        .clicked()
                                    {
                                        st.preview_page -= 1;
                                    }
                                    ui.label(nav_lbl);
                                    if ui
                                        .add_enabled(
                                            st.preview_page + 1 < total_to_print,
                                            egui::Button::new("▶"),
                                        )
                                        .clicked()
                                    {
                                        st.preview_page += 1;
                                    }
                                });
                            },
                        );
                    });

                    ui.add_space(4.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Tài liệu: {} trang | Trang hiện tại: {}",
                                st.total_pages,
                                st.current_page + 1
                            ))
                            .size(11.5)
                            .color(Color32::from_rgb(80, 85, 95)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(tr("Cancel")).clicked() {
                                close_dialog = true;
                            }
                            let print_btn = egui::Button::new(
                                RichText::new("In ngay (Print)").strong().color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x00, 0x78, 0xD7));
                            if ui.add(print_btn).clicked() {
                                actions.push(DialogAction::PrintNow(st.opts.clone()));
                                close_dialog = true;
                            }
                        });
                    });
                });
        }

        ActiveDialog::SignaturesList(sigs) => {
            Window::new(tr("Digital Signatures"))
                .collapsible(false)
                .default_width(540.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    if sigs.is_empty() {
                        ui.label(tr("No digital signatures found in this document."));
                    } else {
                        ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                            for sig in sigs.iter() {
                                let (icon, col) = match sig.status_overall.as_str() {
                                    "VALID" => ("✔", Color32::from_rgb(46, 125, 50)),
                                    "INVALID" => ("✖", Color32::from_rgb(198, 40, 40)),
                                    _ => ("⚠", Color32::from_rgb(230, 145, 0)),
                                };
                                let badge = format!("{icon} {}", tr(&sig.status_overall));
                                ui.group(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(badge).color(col).strong());
                                        ui.label(RichText::new(tr(&sig.signer_display)).strong());
                                        ui.label(format!("({} {})", tr("Page"), sig.page_num + 1));
                                    });
                                    ui.label(format!(
                                        "{} {}",
                                        tr("Signing Time:"),
                                        if sig.date_str.is_empty() { "-" } else { &sig.date_str }
                                    ));
                                    if !sig.integrity_message.is_empty() {
                                        ui.label(tr(&sig.integrity_message));
                                    }
                                    ui.horizontal(|ui| {
                                        if ui.button(tr("Signature Properties")).clicked() {
                                            next_dialog = Some(ActiveDialog::SignatureProps(sig.clone()));
                                        }
                                        if let Some(ref cert) = sig.cert_details
                                            && ui.button(tr("Certificate Viewer")).clicked()
                                        {
                                            next_dialog = Some(ActiveDialog::CertViewer(cert.clone()));
                                        }
                                    });
                                });
                            }
                        });
                    }
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button(tr("Revalidate Signatures")).clicked() {
                            actions.push(DialogAction::RevalidateSignatures);
                            close_dialog = true;
                        }
                        if ui.button(tr("Close")).clicked() {
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::SignatureProps(sig) => {
            Window::new(tr("Signature Properties"))
                .collapsible(false)
                .default_width(500.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    let (badge, col) = match sig.status_overall.as_str() {
                        "VALID" => (
                            format!("✔ {}", tr("Signature is VALID.")),
                            Color32::from_rgb(46, 125, 50),
                        ),
                        "INVALID" => (
                            format!("✖ {}", tr("Signature is INVALID.")),
                            Color32::from_rgb(198, 40, 40),
                        ),
                        _ => (
                            format!("⚠ {}", tr("Signature validity is UNKNOWN.")),
                            Color32::from_rgb(230, 145, 0),
                        ),
                    };
                    ui.heading(RichText::new(badge).color(col));
                    if !sig.integrity_message.is_empty() {
                        ui.label(tr(&sig.integrity_message));
                    }
                    if !sig.cert_message.is_empty() {
                        ui.label(tr(&sig.cert_message));
                    }
                    ui.separator();
                    let signer_txt = tr(&sig.signer_display);
                    let field_lbl = format!("{}:", tr("Field Name"));
                    let signed_by_lbl = tr("Signed by:");
                    let time_lbl = tr("Signing Time:");
                    let reason_lbl = tr("Reason:");
                    let loc_lbl = tr("Location:");
                    let filter_lbl = tr("Filter:");
                    let subfilter_lbl = tr("SubFilter:");
                    egui::Grid::new("sig_prop_grid").num_columns(2).striped(true).show(ui, |ui| {
                        let pairs = [
                            (field_lbl.as_str(), sig.field_name.as_str()),
                            (signed_by_lbl.as_str(), signer_txt.as_str()),
                            (time_lbl.as_str(), sig.date_str.as_str()),
                            (reason_lbl.as_str(), sig.reason.as_str()),
                            (loc_lbl.as_str(), sig.location.as_str()),
                            (filter_lbl.as_str(), sig.filter.as_str()),
                            (subfilter_lbl.as_str(), sig.subfilter.as_str()),
                        ];
                        for (k, v) in pairs {
                            ui.label(RichText::new(k).strong());
                            ui.label(if v.is_empty() { "-" } else { v });
                            ui.end_row();
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if let Some(ref cert) = sig.cert_details
                            && ui.button(tr("View Certificate...")).clicked()
                        {
                            next_dialog = Some(ActiveDialog::CertViewer(cert.clone()));
                        }
                        if ui.button(tr("Close")).clicked() {
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::CertViewer(cert) => {
            Window::new(tr("Certificate Viewer"))
                .collapsible(false)
                .default_width(560.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        let subj_lbl = format!("{}:", tr("Subject"));
                        let cn_lbl = tr("Common Name (CN):");
                        let o_lbl = tr("Organization (O):");
                        let ou_lbl = tr("Organizational Unit (OU):");
                        let issuer_lbl = format!("{}:", tr("Issuer"));
                        let from_lbl = format!("{}:", tr("Valid From"));
                        let to_lbl = format!("{}:", tr("Valid To"));
                        let serial_lbl = format!("{}:", tr("Serial Number"));
                        let algo_lbl = format!("{}:", tr("Signature Algorithm"));
                        let pk_lbl = format!("{}:", tr("Public Key"));
                        let ku_lbl = format!("{}:", tr("Key Usage"));
                        let sha1_lbl = format!("{}:", tr("SHA-1 Fingerprint"));
                        let sha256_lbl = format!("{}:", tr("SHA-256 Fingerprint"));
                        egui::Grid::new("cert_view_grid").num_columns(2).striped(true).show(ui, |ui| {
                            let rows = [
                                (subj_lbl.as_str(), cert.subject_str.as_str()),
                                (cn_lbl.as_str(), cert.subject_cn.as_str()),
                                (o_lbl.as_str(), cert.subject_o.as_str()),
                                (ou_lbl.as_str(), cert.subject_ou.as_str()),
                                (issuer_lbl.as_str(), cert.issuer_str.as_str()),
                                (from_lbl.as_str(), cert.valid_from_str.as_str()),
                                (to_lbl.as_str(), cert.valid_to_str.as_str()),
                                (serial_lbl.as_str(), cert.serial_number.as_str()),
                                (algo_lbl.as_str(), cert.sig_algo.as_str()),
                                (pk_lbl.as_str(), cert.public_key_info.as_str()),
                                (ku_lbl.as_str(), cert.key_usage.as_str()),
                                (sha1_lbl.as_str(), cert.sha1_fingerprint.as_str()),
                                (sha256_lbl.as_str(), cert.sha256_fingerprint.as_str()),
                            ];
                            for (k, v) in rows {
                                ui.label(RichText::new(k).strong());
                                ui.label(if v.is_empty() { "-" } else { v });
                                ui.end_row();
                            }
                        });
                    });
                    ui.separator();
                    if ui.button(tr("Close")).clicked() {
                        close_dialog = true;
                    }
                });
        }

        ActiveDialog::UsbTokenSign(st) => {
            Window::new(tr("Sign with USB Token..."))
                .collapsible(false)
                .default_width(600.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    // 1. Target scope (current PDF vs batch folder)
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut st.mode_batch, false, "Ký PDF đang mở");
                        ui.radio_value(&mut st.mode_batch, true, "Ký hàng loạt thư mục (Signed_PDFs/)");
                    });
                    if st.mode_batch {
                        ui.horizontal(|ui| {
                            ui.label("Thư mục PDF:");
                            ui.add(TextEdit::singleline(&mut st.batch_folder).desired_width(340.0));
                            if ui.button("Chọn thư mục...").clicked()
                                && let Some(dir) = rfd::FileDialog::new().pick_folder()
                            {
                                st.batch_folder = dir.display().to_string();
                            }
                        });
                    }

                    ui.separator();
                    // 2. PKCS#11 DLL / SO provider
                    ui.horizontal(|ui| {
                        ui.label("Thư viện PKCS#11:");
                        if !st.discovered_libs.is_empty() {
                            ComboBox::from_id_salt("pkcs11_preset")
                                .selected_text("Chọn nhanh nhà cung cấp")
                                .show_ui(ui, |ui| {
                                    for (prov, path) in &st.discovered_libs {
                                        if ui.selectable_label(st.lib_path == *path, format!("{prov} — {path}")).clicked() {
                                            st.lib_path = path.clone();
                                        }
                                    }
                                });
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.add(TextEdit::singleline(&mut st.lib_path).desired_width(370.0));
                        if ui.button("Duyệt DLL/.so...").clicked()
                            && let Some(p) = rfd::FileDialog::new()
                                .add_filter("PKCS#11", &["dll", "so"])
                                .pick_file()
                        {
                            st.lib_path = p.display().to_string();
                        }
                        if ui.button("Quét Token").clicked() {
                            st.error_msg.clear();
                            match digital_signing::list_token_devices(&st.lib_path) {
                                Ok(toks) => {
                                    st.status_msg = format!("Tìm thấy {} USB Token.", toks.len());
                                    st.tokens = toks;
                                    st.selected_token_idx = 0;
                                }
                                Err(e) => st.error_msg = e.to_string(),
                            }
                        }
                    });

                    // 3. Token & PIN & Certs
                    if !st.tokens.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label("USB Token:");
                            ComboBox::from_id_salt("usb_token_sel")
                                .width(360.0)
                                .selected_text(
                                    st.tokens
                                        .get(st.selected_token_idx)
                                        .map(|t| t.display_name())
                                        .unwrap_or_default(),
                                )
                                .show_ui(ui, |ui| {
                                    for (i, t) in st.tokens.iter().enumerate() {
                                        ui.selectable_value(&mut st.selected_token_idx, i, t.display_name());
                                    }
                                });
                        });
                    }

                    ui.horizontal(|ui| {
                        ui.label("Mã PIN:");
                        ui.add(TextEdit::singleline(&mut st.user_pin).password(true).desired_width(180.0));
                        if ui.button("Nạp chứng thư số").clicked() {
                            st.error_msg.clear();
                            let tok = st.tokens.get(st.selected_token_idx);
                            match digital_signing::list_token_certificates(&st.lib_path, &st.user_pin, tok) {
                                Ok(cs) => {
                                    st.status_msg = format!("Đã nạp {} chứng thư số từ Token.", cs.len());
                                    st.certs = cs;
                                    st.selected_cert_idx = 0;
                                }
                                Err(e) => st.error_msg = e.to_string(),
                            }
                        }
                    });

                    if !st.certs.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label("Chứng thư:");
                            ComboBox::from_id_salt("usb_cert_sel")
                                .width(430.0)
                                .selected_text(
                                    st.certs
                                        .get(st.selected_cert_idx)
                                        .map(|c| c.display_name.as_str())
                                        .unwrap_or(""),
                                )
                                .show_ui(ui, |ui| {
                                    for (i, c) in st.certs.iter().enumerate() {
                                        ui.selectable_value(&mut st.selected_cert_idx, i, &c.display_name);
                                    }
                                });
                        });
                    }

                    ui.separator();
                    // 4. Signature image + Reason/Location
                    ui.horizontal(|ui| {
                        ui.label("Ảnh chữ ký (PNG/JPG):");
                        ui.add(TextEdit::singleline(&mut st.sig_image_path).desired_width(310.0));
                        if ui.button("Chọn ảnh...").clicked()
                            && let Some(p) = rfd::FileDialog::new()
                                .add_filter("Image", &["png", "jpg", "jpeg"])
                                .pick_file()
                        {
                            st.sig_image_path = p.display().to_string();
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Lý do:");
                        ui.add(TextEdit::singleline(&mut st.reason).desired_width(180.0));
                        ui.label("Địa điểm:");
                        ui.add(TextEdit::singleline(&mut st.location).desired_width(180.0));
                    });

                    ui.separator();
                    // 5. Placement mode
                    if !st.mode_batch {
                        ui.horizontal(|ui| {
                            ui.radio_value(&mut st.placement_text_search, false, "Kéo chọn khung chữ ký trực tiếp trên trang");
                            ui.radio_value(&mut st.placement_text_search, true, "Tìm theo văn bản mốc");
                        });
                    } else {
                        st.placement_text_search = true;
                    }

                    if st.placement_text_search {
                        ui.horizontal(|ui| {
                            ui.label("Văn bản mốc:");
                            ui.add(TextEdit::singleline(&mut st.search_text).desired_width(220.0));
                            ComboBox::from_id_salt("sign_match_mode")
                                .selected_text(match st.match_mode {
                                    TextMatchMode::First => "Vị trí đầu tiên",
                                    TextMatchMode::Last => "Vị trí cuối cùng",
                                    TextMatchMode::All => "Tất cả vị trí khớp",
                                })
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(&mut st.match_mode, TextMatchMode::First, "Vị trí đầu tiên");
                                    ui.selectable_value(&mut st.match_mode, TextMatchMode::Last, "Vị trí cuối cùng");
                                    ui.selectable_value(&mut st.match_mode, TextMatchMode::All, "Tất cả vị trí khớp");
                                });
                        });
                    }

                    if !st.status_msg.is_empty() {
                        ui.label(RichText::new(&st.status_msg).color(Color32::from_rgb(0, 110, 40)));
                    }
                    if !st.error_msg.is_empty() {
                        ui.label(RichText::new(&st.error_msg).color(Color32::from_rgb(200, 30, 30)));
                    }

                    ui.separator();
                    ui.horizontal(|ui| {
                        let btn_label = if st.placement_text_search {
                            "Tiến hành ký số"
                        } else {
                            "Kéo khung trên trang để ký"
                        };
                        if ui.button(btn_label).clicked() {
                            if st.lib_path.trim().is_empty() {
                                st.error_msg = "Vui lòng chọn thư viện PKCS#11.".to_owned();
                            } else if st.user_pin.is_empty() {
                                st.error_msg = "Vui lòng nhập mã PIN USB Token.".to_owned();
                            } else if st.certs.is_empty() {
                                st.error_msg = "Vui lòng bấm 'Nạp chứng thư số' trước.".to_owned();
                            } else if st.sig_image_path.trim().is_empty() {
                                st.error_msg = "Vui lòng chọn ảnh chữ ký PNG/JPG.".to_owned();
                            } else {
                                let cert = &st.certs[st.selected_cert_idx];
                                let cfg = UsbSignConfig {
                                    lib_path: st.lib_path.clone(),
                                    token_info: st.tokens.get(st.selected_token_idx).cloned(),
                                    user_pin: st.user_pin.clone(),
                                    cert_id: cert.cert_id.clone(),
                                    signature_image_path: PathBuf::from(&st.sig_image_path),
                                    reason: st.reason.clone(),
                                    location: st.location.clone(),
                                };
                                if st.placement_text_search {
                                    actions.push(DialogAction::RunUsbSignTextSearch {
                                        config: cfg,
                                        search_text: st.search_text.clone(),
                                        match_mode: st.match_mode,
                                        batch_folder: if st.mode_batch {
                                            Some(PathBuf::from(&st.batch_folder))
                                        } else {
                                            None
                                        },
                                    });
                                } else {
                                    actions.push(DialogAction::StartUsbSignDrag { config: cfg });
                                }
                                close_dialog = true;
                            }
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::ConfirmSaveSigned {
            allow_save_as,
            is_save_as,
        } => {
            Window::new(tr("Digital Signature"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(tr("Saving this PDF from the editor can invalidate its digital signatures."));
                    ui.add_space(6.0);
                    ui.label(tr("Do you want to continue saving your changes?"));
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button(tr("Save Anyway")).clicked() {
                            actions.push(DialogAction::ConfirmSignedSave {
                                choice: SignedSaveChoice::SaveAnyway,
                                is_save_as: *is_save_as,
                            });
                            close_dialog = true;
                        }
                        if *allow_save_as && ui.button(tr("Save As...")).clicked() {
                            actions.push(DialogAction::ConfirmSignedSave {
                                choice: SignedSaveChoice::SaveAs,
                                is_save_as: *is_save_as,
                            });
                            close_dialog = true;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            actions.push(DialogAction::ConfirmSignedSave {
                                choice: SignedSaveChoice::Cancel,
                                is_save_as: *is_save_as,
                            });
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::ConfirmUnsavedClose {
            tab_id,
            doc_title,
            is_new_unsaved,
            is_app_exit,
        } => {
            let enter_hit = ctx.input(|i| i.key_pressed(egui::Key::Enter));
            Window::new(tr("Save changes?"))
                .collapsible(false)
                .resizable(false)
                .min_width(400.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.add_space(2.0);
                    let line1 = if *is_new_unsaved {
                        format!("Tài liệu mới '{doc_title}' chưa được lưu.")
                    } else {
                        format!(
                            "{} '{doc_title}' {}",
                            tr("Tài liệu"),
                            tr("có các thay đổi chưa được lưu.")
                        )
                    };
                    let line2 = if *is_app_exit {
                        tr("Bạn có muốn lưu các thay đổi trước khi đóng chương trình?")
                    } else {
                        tr("Bạn có muốn lưu các thay đổi trước khi đóng?")
                    };
                    ui.label(RichText::new(line1).strong());
                    ui.add_space(4.0);
                    ui.label(line2);
                    ui.add_space(8.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(tr("Cancel")).clicked() {
                                actions.push(DialogAction::ConfirmUnsavedClose {
                                    tab_id: *tab_id,
                                    choice: UnsavedChoice::Cancel,
                                });
                                close_dialog = true;
                            }
                            if ui.button(tr("Discard")).clicked() {
                                actions.push(DialogAction::ConfirmUnsavedClose {
                                    tab_id: *tab_id,
                                    choice: UnsavedChoice::Discard,
                                });
                                close_dialog = true;
                            }
                            let save_btn = egui::Button::new(
                                RichText::new(tr("Save")).strong().color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x00, 0x78, 0xD7));
                            if ui.add(save_btn).clicked() || enter_hit {
                                actions.push(DialogAction::ConfirmUnsavedClose {
                                    tab_id: *tab_id,
                                    choice: UnsavedChoice::Save,
                                });
                                close_dialog = true;
                            }
                        });
                    });
                });
        }

        ActiveDialog::ConfirmCloseMultipleTabs {
            count,
            is_app_exit,
            dont_ask_again,
        } => {
            let enter_hit = ctx.input(|i| i.key_pressed(egui::Key::Enter));
            Window::new("Xác nhận đóng nhiều thẻ")
                .collapsible(false)
                .resizable(false)
                .min_width(410.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(format!("Hiện đang có {count} thẻ tài liệu đang mở."))
                            .strong(),
                    );
                    ui.add_space(4.0);
                    ui.label(if *is_app_exit {
                        "Bạn có chắc chắn muốn đóng tất cả các thẻ và thoát chương trình không?"
                    } else {
                        "Bạn có chắc chắn muốn đóng tất cả các thẻ tài liệu này không?"
                    });
                    ui.add_space(8.0);
                    ui.checkbox(dont_ask_again, "Không hỏi lại lần sau");
                    ui.add_space(4.0);
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button(tr("Cancel")).clicked() {
                                actions.push(DialogAction::ConfirmCloseMultipleTabs {
                                    confirmed: false,
                                    dont_ask_again: *dont_ask_again,
                                    is_app_exit: *is_app_exit,
                                });
                                close_dialog = true;
                            }
                            let close_all_btn = egui::Button::new(
                                RichText::new("Đóng tất cả").strong().color(Color32::WHITE),
                            )
                            .fill(Color32::from_rgb(0x00, 0x78, 0xD7));
                            if ui.add(close_all_btn).clicked() || enter_hit {
                                actions.push(DialogAction::ConfirmCloseMultipleTabs {
                                    confirmed: true,
                                    dont_ask_again: *dont_ask_again,
                                    is_app_exit: *is_app_exit,
                                });
                                close_dialog = true;
                            }
                        });
                    });
                });
        }

        ActiveDialog::StampPicker { current, custom } => {
            const PRESETS: &[&str] = &[
                "DRAFT",
                "APPROVED",
                "CONFIDENTIAL",
                "FINAL",
                "REVIEWED",
                "PAID",
                "VOID",
                "ĐÃ DUYỆT",
                "BẢN NHÁP",
                "MẬT",
            ];
            Window::new(tr("Stamp Tool"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label("Chọn mẫu con dấu:");
                    ui.horizontal_wrapped(|ui| {
                        for &p in PRESETS {
                            if ui.selectable_label(*current == p, p).clicked() {
                                *current = p.to_owned();
                                *custom = p.to_owned();
                            }
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.label("Hoặc tự nhập:");
                        ui.text_edit_singleline(custom);
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("Áp dụng").clicked() {
                            let val = if custom.trim().is_empty() {
                                current.clone()
                            } else {
                                custom.trim().to_owned()
                            };
                            actions.push(DialogAction::SelectStamp(val));
                            close_dialog = true;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::AnnotProperties(st) => {
            let supports_fill = !st.is_leader
                && matches!(st.subtype.as_str(), "FreeText" | "Square" | "Circle");
            let supports_line_width = !matches!(st.subtype.as_str(), "Highlight" | "Text");
            let title_kind = if st.is_leader {
                "Leader"
            } else {
                st.subtype.as_str()
            };
            Window::new(format!("Thuộc tính chú thích ({title_kind})"))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    if st.subtype == "FreeText" && !st.is_leader {
                        ui.checkbox(&mut st.has_border, "Hiển thị khung viền (Viền)");
                    }
                    ui.horizontal(|ui| {
                        ui.label(if st.is_leader {
                            "Màu mũi tên & chữ:"
                        } else {
                            match st.subtype.as_str() {
                                "FreeText" => "Màu viền:",
                                "Highlight" => "Màu tô sáng:",
                                "Underline" | "StrikeOut" => "Màu nét:",
                                _ => "Màu viền / nét:",
                            }
                        });
                        let mut sc = crate::utils::hex_to_color32(&st.stroke_hex);
                        if ui.color_edit_button_srgba(&mut sc).changed() {
                            st.stroke_hex = crate::utils::color32_to_hex(sc);
                        }
                    });
                    if supports_fill {
                        ui.horizontal(|ui| {
                            ui.checkbox(&mut st.transparent_fill, "Nền trong suốt");
                            if !st.transparent_fill {
                                let mut fc = crate::utils::hex_to_color32(&st.fill_hex);
                                if fc == Color32::TRANSPARENT {
                                    fc = Color32::WHITE;
                                }
                                if ui.color_edit_button_srgba(&mut fc).changed() {
                                    st.fill_hex = crate::utils::color32_to_hex(fc);
                                }
                            }
                        });
                    }
                    if supports_line_width {
                        ui.horizontal(|ui| {
                            ui.label("Độ dày nét:");
                            let min_w = if st.subtype == "FreeText" && !st.is_leader && !st.has_border {
                                0.0
                            } else {
                                0.5
                            };
                            ui.add_enabled(
                                st.subtype != "FreeText" || st.is_leader || st.has_border,
                                egui::DragValue::new(&mut st.line_width)
                                    .range(min_w..=20.0)
                                    .speed(0.5)
                                    .suffix(" pt"),
                            );
                        });
                    }
                    ui.label("Nội dung / Ghi chú (hiển thị trong tooltip):");
                    ui.add(
                        TextEdit::multiline(&mut st.contents)
                            .desired_width(300.0)
                            .desired_rows(3),
                    );
                    ui.separator();
                    ui.horizontal(|ui| {
                        if ui.button("OK").clicked() {
                            let (final_stroke, final_lw) =
                                if st.subtype == "FreeText" && !st.is_leader && !st.has_border {
                                    (Some("transparent".to_owned()), 0.0)
                                } else {
                                    (Some(st.stroke_hex.clone()), st.line_width.max(0.5))
                                };
                            let final_fill = if supports_fill {
                                Some(if st.transparent_fill {
                                    "transparent".to_owned()
                                } else {
                                    st.fill_hex.clone()
                                })
                            } else {
                                None
                            };
                            actions.push(DialogAction::UpdateAnnotProperties {
                                page_index: st.page_index,
                                annot_index: st.annot_index,
                                stroke_hex: final_stroke,
                                fill_hex: final_fill,
                                line_width: final_lw,
                                contents: st.contents.clone(),
                            });
                            close_dialog = true;
                        }
                        if ui.button(tr("Cancel")).clicked() {
                            close_dialog = true;
                        }
                    });
                });
        }

        ActiveDialog::About => {
            Window::new("Giới thiệu — Tron PDF Viewer v1.5")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.heading("Tron PDF Viewer & Editor v1.5 (Pure Rust)");
                    ui.label("Phiên bản thuần Rust 100% — chuyển đổi từ kiến trúc V1.4/V1.5.");
                    ui.add_space(4.0);
                    ui.label("• GUI: egui / eframe (đa nền tảng Windows & Linux)");
                    ui.label("• Render PDF & Văn bản: pdfium-render");
                    ui.label("• Chỉnh sửa PDF & Font tiếng Việt: lopdf + ttf-parser");
                    ui.label("• Ký số USB Token & Xác thực CMS: cryptoki + cms + x509-cert");
                    ui.separator();
                    if ui.button("OK").clicked() {
                        close_dialog = true;
                    }
                });
        }
    }

    if let Some(nd) = next_dialog {
        *dialog = Some(nd);
    } else if close_dialog {
        *dialog = None;
    }

    actions
}

fn format_fs_timestamp(time: std::time::SystemTime) -> String {
    let dt: chrono::DateTime<chrono::Local> = time.into();
    dt.format("%m/%d/%y %H:%M:%S").to_string()
}

pub fn build_doc_properties_state(
    file_path: Option<&PathBuf>,
    pdf_bytes: &[u8],
) -> DocPropertiesState {
    let meta = pdf_engine::get_document_metadata(pdf_bytes).unwrap_or_default();
    if let Some(path) = file_path {
        let full_path = std::path::absolute(path).unwrap_or_else(|_| path.clone());
        let file_name = full_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| path.display().to_string());
        let location = full_path
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let unavailable = tr("Unavailable");
        let (created, modified, file_size) = match std::fs::metadata(&full_path) {
            Ok(fs_meta) => {
                let c = fs_meta
                    .created()
                    .ok()
                    .map(format_fs_timestamp)
                    .unwrap_or_else(|| unavailable.clone());
                let m = fs_meta
                    .modified()
                    .ok()
                    .map(format_fs_timestamp)
                    .unwrap_or_else(|| unavailable.clone());
                let s = format_file_size(fs_meta.len());
                (c, m, s)
            }
            Err(_) => (unavailable.clone(), unavailable.clone(), unavailable),
        };
        DocPropertiesState {
            has_file: true,
            file_name,
            location,
            created,
            modified,
            file_size,
            meta,
        }
    } else {
        DocPropertiesState {
            has_file: false,
            file_name: tr("Unsaved document"),
            location: String::new(),
            created: String::new(),
            modified: String::new(),
            file_size: String::new(),
            meta,
        }
    }
}

pub fn build_ocr_state(current_page: usize, total_pages: usize) -> OcrExtractState {
    OcrExtractState {
        scope: 0,
        range_str: String::new(),
        current_page,
        total_pages,
        output_text: String::new(),
        running: Arc::new(Mutex::new(false)),
        progress: Arc::new(Mutex::new((0, 0))),
        shared_result: Arc::new(Mutex::new(None)),
    }
}

/// Compute the 0..=total insertion boundary for dragging a page card at `ptr` over `card_rects`.
pub fn compute_reorder_drop_boundary(
    ptr: egui::Pos2,
    card_rects: &[(usize, egui::Rect)],
    gap: f32,
) -> usize {
    if card_rects.is_empty() {
        return 0;
    }
    let first_top = card_rects[0].1.top();
    let last_bot = card_rects[card_rects.len() - 1].1.bottom();
    if ptr.y < first_top - gap * 0.6 {
        return 0;
    }
    if ptr.y > last_bot + gap * 0.6 {
        return card_rects.len();
    }

    // Pick cards belonging to the row closest in Y to `ptr.y`, then pick closest in X
    let best_row_cy = card_rects
        .iter()
        .map(|(_, r)| r.center().y)
        .min_by(|a, b| (ptr.y - *a).abs().total_cmp(&(ptr.y - *b).abs()))
        .unwrap_or(first_top);

    let mut best: Option<(usize, egui::Rect)> = None;
    for &(slot, r) in card_rects {
        if (r.center().y - best_row_cy).abs() <= r.height() * 0.55 {
            let replace = best
                .is_none_or(|(_, br)| (ptr.x - r.center().x).abs() < (ptr.x - br.center().x).abs());
            if replace {
                best = Some((slot, r));
            }
        }
    }

    if let Some((slot, r)) = best {
        if ptr.x < r.center().x {
            slot
        } else {
            slot + 1
        }
    } else {
        card_rects.len()
    }
}

fn compute_reorder_indicator_line(
    boundary: usize,
    card_rects: &[(usize, egui::Rect)],
    gap: f32,
) -> Option<(f32, f32, f32)> {
    if card_rects.is_empty() {
        return None;
    }
    if boundary < card_rects.len() {
        let r = card_rects[boundary].1;
        Some((r.left() - gap * 0.5, r.top() + 2.0, r.bottom() - 2.0))
    } else {
        let r = card_rects[card_rects.len() - 1].1;
        Some((r.right() + gap * 0.5, r.top() + 2.0, r.bottom() - 2.0))
    }
}

#[cfg(test)]
mod tests {
    use super::{InsertPagesState, OpenDocOption};

    #[test]
    fn insert_pages_from_open_doc_range_subset_and_destination() {
        let open_docs = vec![
            OpenDocOption {
                tab_id: 1,
                title: "PI20260626.pdf".to_owned(),
                page_count: 6,
            },
            OpenDocOption {
                tab_id: 2,
                title: "current.pdf".to_owned(),
                page_count: 3,
            },
        ];
        // Current page is last page (index 2 of 3) -> defaults to Last Page (anchor=1) + After
        let mut st = InsertPagesState::new(2, 3, open_docs);
        assert_eq!(st.dest_anchor, 1);
        assert!(!st.loc_before);
        assert_eq!(st.compute_insert_at(), 3);

        // Switch to From Already Opened Document ("PI20260626.pdf", 6 pages)
        st.source_mode = 1;
        st.selected_open_idx = 0;
        assert_eq!(st.active_src_page_count(), 6);
        assert_eq!(st.selected_source_pages(), vec![0, 1, 2, 3, 4, 5]);

        // Odd pages only from range "1, 2-5" -> pages 1,3,5 (0-based: 0, 2, 4)
        st.use_range = true;
        st.range_str = "1, 2-5".to_owned();
        st.subset_mode = 1;
        assert_eq!(st.selected_source_pages(), vec![0, 2, 4]);

        // Even pages only -> pages 2,4 (0-based: 1, 3)
        st.subset_mode = 2;
        assert_eq!(st.selected_source_pages(), vec![1, 3]);

        // Destination: Before First Page -> index 0; After First Page -> index 1
        st.dest_anchor = 0;
        st.loc_before = true;
        assert_eq!(st.compute_insert_at(), 0);
        st.loc_before = false;
        assert_eq!(st.compute_insert_at(), 1);

        // Destination: Before Page 2 -> index 1; After Page 2 -> index 2
        st.dest_anchor = 2;
        st.target_page_1based = 2;
        st.loc_before = true;
        assert_eq!(st.compute_insert_at(), 1);
        st.loc_before = false;
        assert_eq!(st.compute_insert_at(), 2);
    }

    #[test]
    fn insert_pages_dialog_stays_compact_without_vertical_bloat() {
        let ctx = egui::Context::default();
        let open_docs = vec![
            OpenDocOption {
                tab_id: 1,
                title: "1ZJ45A630404002299.pdf".to_owned(),
                page_count: 1,
            },
            OpenDocOption {
                tab_id: 2,
                title: "IPCTECH20260626MHY.pdf".to_owned(),
                page_count: 2,
            },
        ];
        let mut dlg = Some(super::ActiveDialog::InsertPages(InsertPagesState::new(
            0, 2, open_docs,
        )));

        // Run 3 frames so egui Window settles its auto-size
        let mut win_rect = egui::Rect::NOTHING;
        for _ in 0..3 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(1280.0, 840.0),
            ));
            let _ = ctx.run(raw, |ctx| {
                let _ = super::show_active_dialog(ctx, &mut dlg, &[]);
                if let Some(r) = ctx.memory(|m| m.area_rect(egui::Id::new(crate::translations::tr("Insert Pages")))) {
                    win_rect = r;
                }
            });
        }
        assert!(
            win_rect.height() > 200.0 && win_rect.height() < 520.0,
            "InsertPages dialog height should be compact (~350-450px), got {:?}",
            win_rect
        );
        assert!(
            win_rect.width() >= 480.0 && win_rect.width() <= 540.0,
            "InsertPages dialog width should be ~500px, got {:?}",
            win_rect
        );
    }

    #[test]
    fn print_preview_layout_responds_to_all_settings() {
        use super::compute_print_preview_layout;
        use crate::printing::{PrintOptions, PrintOrientation, PrintScaling};

        let mat = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(320.0, 420.0));
        let mut opts = PrintOptions::default();

        // 1. Portrait vs Landscape orientation flips sheet_rect aspect ratio immediately
        opts.paper_size = "A4".to_owned();
        opts.orientation = PrintOrientation::Portrait;
        let lay_p = compute_print_preview_layout(595.28, 841.89, &opts, mat);
        assert!(!lay_p.is_landscape);
        assert!(lay_p.sheet_rect.height() > lay_p.sheet_rect.width());

        opts.orientation = PrintOrientation::Landscape;
        let lay_l = compute_print_preview_layout(595.28, 841.89, &opts, mat);
        assert!(lay_l.is_landscape);
        assert!(lay_l.sheet_rect.width() > lay_l.sheet_rect.height());

        // 2. Auto orientation adapts to landscape PDF page when auto_center/auto_rotate is on
        opts.orientation = PrintOrientation::Auto;
        opts.auto_center = true;
        let lay_auto_land = compute_print_preview_layout(841.89, 595.28, &opts, mat);
        assert!(lay_auto_land.is_landscape);

        // 3. Paper size (A3 vs A5) under ActualSize visibly changes content fraction on sheet
        opts.orientation = PrintOrientation::Portrait;
        opts.scaling = PrintScaling::ActualSize;
        opts.paper_size = "A3".to_owned();
        let lay_a3 = compute_print_preview_layout(595.28, 841.89, &opts, mat);
        assert!(lay_a3.content_rect.width() < lay_a3.sheet_rect.width() * 0.75);

        opts.paper_size = "A5".to_owned();
        let lay_a5 = compute_print_preview_layout(595.28, 841.89, &opts, mat);
        assert!(lay_a5.content_rect.width() > lay_a5.sheet_rect.width() * 1.2);

        // 4. CustomPercent 50% vs 150% scales content proportionally
        opts.paper_size = "A4".to_owned();
        opts.scaling = PrintScaling::CustomPercent;
        opts.custom_scale_pct = 50;
        let lay_50 = compute_print_preview_layout(595.28, 841.89, &opts, mat);
        opts.custom_scale_pct = 150;
        let lay_150 = compute_print_preview_layout(595.28, 841.89, &opts, mat);
        assert!((lay_150.content_rect.width() / lay_50.content_rect.width() - 3.0).abs() < 0.01);

        // 5. Unchecking auto_center aligns content to top-left margin instead of sheet center
        opts.custom_scale_pct = 50;
        opts.auto_center = true;
        let lay_centered = compute_print_preview_layout(595.28, 841.89, &opts, mat);
        assert!((lay_centered.content_rect.center().x - lay_centered.sheet_rect.center().x).abs() < 0.5);
        opts.auto_center = false;
        let lay_tl = compute_print_preview_layout(595.28, 841.89, &opts, mat);
        assert!(lay_tl.content_rect.left() < lay_centered.content_rect.left() - 10.0);
        assert!(lay_tl.content_rect.top() < lay_centered.content_rect.top() - 10.0);
    }

    #[test]
    fn reorder_pages_drag_drop_and_helpers_work_cleanly() {
        use super::{ReorderPagesState, apply_reorder_drop, compute_reorder_drop_boundary};

        let mut order = vec![0, 1, 2, 3];
        // Drag slot 0 (page 1) after slot 2 (boundary 3) -> [1, 2, 0, 3], lands at slot 2
        assert_eq!(apply_reorder_drop(&mut order, 0, 3), Some(2));
        assert_eq!(order, vec![1, 2, 0, 3]);

        // Drag slot 3 (page 4) to very beginning (boundary 0) -> [3, 1, 2, 0], lands at slot 0
        assert_eq!(apply_reorder_drop(&mut order, 3, 0), Some(0));
        assert_eq!(order, vec![3, 1, 2, 0]);

        // Dropping adjacent to own slot (boundary == from_slot or from_slot + 1) is a no-op
        assert_eq!(apply_reorder_drop(&mut order, 1, 1), Some(1));
        assert_eq!(order, vec![3, 1, 2, 0]);
        assert_eq!(apply_reorder_drop(&mut order, 1, 2), Some(1));
        assert_eq!(order, vec![3, 1, 2, 0]);

        // Test ReorderPagesState helpers & drop boundary hit-testing
        let mut st = ReorderPagesState::new(1, vec![(595.0, 842.0); 4]);
        assert!(!st.is_modified());
        st.move_selected_to(3);
        assert_eq!(st.order, vec![0, 2, 3, 1]);
        assert_eq!(st.selected_slot, 3);
        assert!(st.is_modified());
        assert_eq!(st.changed_count(), 3);

        st.reverse_order();
        assert_eq!(st.order, vec![1, 3, 2, 0]);
        assert_eq!(st.selected_slot, 0); // tracks selected page (orig #2) across reverse!

        st.reset_order();
        assert!(!st.is_modified());
        assert_eq!(st.order, vec![0, 1, 2, 3]);
        assert_eq!(st.selected_slot, 1);

        let r0 = egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(100.0, 150.0));
        let r1 = egui::Rect::from_min_size(egui::pos2(120.0, 10.0), egui::vec2(100.0, 150.0));
        let cards = vec![(0, r0), (1, r1)];
        assert_eq!(compute_reorder_drop_boundary(egui::pos2(30.0, 80.0), &cards, 10.0), 0);
        assert_eq!(compute_reorder_drop_boundary(egui::pos2(95.0, 80.0), &cards, 10.0), 1);
        assert_eq!(compute_reorder_drop_boundary(egui::pos2(195.0, 80.0), &cards, 10.0), 2);
    }
}
