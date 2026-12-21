//! Modal dialog states and builders for Tron PDF Viewer (GPUI edition):
//! - Document Properties summary
//! - Page Operations (Rotate, Delete, Extract, Insert Empty, Insert from PDF, Crop)
//! - Print Dialog (native Windows GDI / printer selection / scaling / duplex / grayscale)
//! - USB Token PKCS#11 Digital Signing Dialog (single file & batch folder signing)
//! - Inline Text / Sticky Note Annotation Dialog
//! - Unsaved Changes Confirmation Dialog

use std::path::PathBuf;

use gpui_kit::component::input::InputState;
use gpui_kit::*;

use crate::digital_signing::{
    TextMatchMode, TokenCertificate, TokenInfo, discover_pkcs11_libraries,
};
use crate::pdf_engine::{DocumentMetadata, PdfRect};
use crate::printing::{
    PageRangeMode, PrintDuplex, PrintOptions, PrintOrientation, PrintScaling, list_printers,
};

#[derive(Debug, Clone)]
pub struct DocPropertiesSummary {
    pub file_name: String,
    pub file_path: String,
    pub file_size_bytes: usize,
    pub page_count: usize,
    pub metadata: DocumentMetadata,
}

pub fn build_doc_properties_summary(
    path: Option<&PathBuf>,
    pdf_bytes: &[u8],
    page_count: usize,
) -> DocPropertiesSummary {
    let metadata = crate::pdf_engine::get_document_metadata(pdf_bytes).unwrap_or_default();
    let file_name = path
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("Untitled.pdf")
        .to_owned();
    let file_path = path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(Chưa lưu)".to_owned());

    DocPropertiesSummary {
        file_name,
        file_path,
        file_size_bytes: pdf_bytes.len(),
        page_count,
        metadata,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageOpKind {
    Rotate,
    Delete,
    Extract,
    InsertEmpty,
    InsertFromPdf,
    Crop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertPosition {
    BeforeCurrent,
    AfterCurrent,
    AtEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaperPreset {
    A4,
    Letter,
    A3,
}

impl PaperPreset {
    pub fn size_pt(self) -> (f32, f32) {
        match self {
            PaperPreset::A4 => (595.28, 841.89),
            PaperPreset::Letter => (612.0, 792.0),
            PaperPreset::A3 => (841.89, 1190.55),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            PaperPreset::A4 => "A4 (210×297 mm)",
            PaperPreset::Letter => "Letter",
            PaperPreset::A3 => "A3 (297×420 mm)",
        }
    }
}

pub struct PageOpDialogState {
    pub kind: PageOpKind,
    pub range_input: Entity<InputState>,
    pub rotate_deg: i32,
    pub insert_count: usize,
    pub insert_pos: InsertPosition,
    pub paper_preset: PaperPreset,
    pub source_pdf_path: Option<PathBuf>,
    pub crop_top_mm: Entity<InputState>,
    pub crop_bottom_mm: Entity<InputState>,
    pub crop_left_mm: Entity<InputState>,
    pub crop_right_mm: Entity<InputState>,
}

impl PageOpDialogState {
    pub fn new(
        kind: PageOpKind,
        current_page_1based: usize,
        total_pages: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let default_range = match kind {
            PageOpKind::Rotate | PageOpKind::Delete | PageOpKind::Extract | PageOpKind::Crop => {
                format!("{current_page_1based}")
            }
            PageOpKind::InsertFromPdf => "1".to_owned(),
            PageOpKind::InsertEmpty => format!("1-{total_pages}"),
        };

        let range_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("VD: 1-3, 5");
            s.set_value(default_range, window, cx);
            s
        });
        let crop_top_mm = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("0");
            s.set_value("10", window, cx);
            s
        });
        let crop_bottom_mm = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("0");
            s.set_value("10", window, cx);
            s
        });
        let crop_left_mm = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("0");
            s.set_value("10", window, cx);
            s
        });
        let crop_right_mm = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("0");
            s.set_value("10", window, cx);
            s
        });

        Self {
            kind,
            range_input,
            rotate_deg: 90,
            insert_count: 1,
            insert_pos: InsertPosition::AfterCurrent,
            paper_preset: PaperPreset::A4,
            source_pdf_path: None,
            crop_top_mm,
            crop_bottom_mm,
            crop_left_mm,
            crop_right_mm,
        }
    }
}

pub struct PrintDialogState {
    pub printers: Vec<String>,
    pub selected_printer_idx: usize,
    pub opts: PrintOptions,
    pub custom_range_input: Entity<InputState>,
    pub status: String,
    pub is_printing: bool,
}

impl PrintDialogState {
    pub fn new(current_page_1based: usize, window: &mut Window, cx: &mut App) -> Self {
        let (printers, default_printer) = list_printers();
        let selected_printer_idx = default_printer
            .as_ref()
            .and_then(|def| printers.iter().position(|p| p == def))
            .unwrap_or(0);
        let mut opts = PrintOptions::default();
        if let Some(p) = printers.get(selected_printer_idx) {
            opts.printer_name = p.clone();
        }
        let custom_range_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("VD: 1-3, 5");
            s.set_value(format!("{current_page_1based}"), window, cx);
            s
        });

        Self {
            printers,
            selected_printer_idx,
            opts,
            custom_range_input,
            status: String::new(),
            is_printing: false,
        }
    }

    pub fn sync_options(&mut self, cx: &App) {
        if let Some(p) = self.printers.get(self.selected_printer_idx) {
            self.opts.printer_name = p.clone();
        }
        self.opts.custom_range = self.custom_range_input.read(cx).value().to_string();
    }

    pub fn range_label(mode: PageRangeMode) -> &'static str {
        match mode {
            PageRangeMode::All => "Tất cả trang",
            PageRangeMode::Current => "Trang hiện tại",
            PageRangeMode::Custom => "Phạm vi tùy chỉnh",
        }
    }

    pub fn scaling_label(s: PrintScaling) -> &'static str {
        match s {
            PrintScaling::FitToMargins => "Vừa lề giấy",
            PrintScaling::ActualSize => "Kích thước thật (100%)",
            PrintScaling::ShrinkOversized => "Thu nhỏ trang quá khổ",
            _ => "Tùy chỉnh",
        }
    }

    pub fn orientation_label(o: PrintOrientation) -> &'static str {
        match o {
            PrintOrientation::Auto => "Tự động",
            PrintOrientation::Portrait => "Dọc (Portrait)",
            PrintOrientation::Landscape => "Ngang (Landscape)",
        }
    }

    pub fn duplex_label(d: PrintDuplex) -> &'static str {
        match d {
            PrintDuplex::Auto => "Mặc định máy in",
            PrintDuplex::None => "In 1 mặt",
            PrintDuplex::LongEdge => "In 2 mặt (Lật cạnh dài)",
            PrintDuplex::ShortEdge => "In 2 mặt (Lật cạnh ngắn)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignPlacementMode {
    ManualClick,
    Keyword,
    BottomRightLastPage,
}

pub struct UsbSignDialogState {
    pub detected_libs: Vec<(String, String)>,
    pub lib_path: String,
    pub tokens: Vec<TokenInfo>,
    pub selected_token_idx: usize,
    pub pin_input: Entity<InputState>,
    pub certs: Vec<TokenCertificate>,
    pub selected_cert_idx: usize,
    pub sig_image_path: String,
    pub placement_mode: SignPlacementMode,
    pub manual_location: Option<(usize, PdfRect)>,
    pub keyword_input: Entity<InputState>,
    pub match_mode: TextMatchMode,
    pub reason_input: Entity<InputState>,
    pub location_input: Entity<InputState>,
    pub status: String,
    pub is_busy: bool,
}

impl UsbSignDialogState {
    pub fn new(
        last_pkcs11_lib: &str,
        last_sig_image: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let detected_libs = discover_pkcs11_libraries();
        let lib_path = if !last_pkcs11_lib.is_empty() {
            last_pkcs11_lib.to_owned()
        } else {
            detected_libs
                .first()
                .map(|(_, p)| p.clone())
                .unwrap_or_default()
        };

        let pin_input = cx.new(|cx| InputState::new(window, cx).placeholder("Nhập mã PIN USB Token").masked(true));
        let keyword_input = cx.new(|cx| InputState::new(window, cx).placeholder("VD: GIÁM ĐỐC / Người ký"));
        let reason_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Lý do ký");
            s.set_value("Ký số văn bản", window, cx);
            s
        });
        let location_input = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Địa điểm");
            s.set_value("Việt Nam", window, cx);
            s
        });

        Self {
            detected_libs,
            lib_path,
            tokens: Vec::new(),
            selected_token_idx: 0,
            pin_input,
            certs: Vec::new(),
            selected_cert_idx: 0,
            sig_image_path: last_sig_image.to_owned(),
            placement_mode: SignPlacementMode::ManualClick,
            manual_location: None,
            keyword_input,
            match_mode: TextMatchMode::Last,
            reason_input,
            location_input,
            status: "Chọn thư viện PKCS#11, nhập PIN và bấm Nạp chứng thư.".to_owned(),
            is_busy: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAnnotKind {
    Typewriter,
    TextBox,
    StickyNote,
}

pub struct TextAnnotDialogState {
    pub kind: TextAnnotKind,
    pub page_index: usize,
    pub pt: (f32, f32),
    pub text_input: Entity<InputState>,
}

impl TextAnnotDialogState {
    pub fn new(
        kind: TextAnnotKind,
        page_index: usize,
        pt: (f32, f32),
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let placeholder = match kind {
            TextAnnotKind::Typewriter => "Nhập nội dung văn bản (hỗ trợ tiếng Việt)...",
            TextAnnotKind::TextBox => "Nhập nội dung hộp văn bản...",
            TextAnnotKind::StickyNote => "Nhập nội dung ghi chú...",
        };
        let text_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        text_input.update(cx, |s, cx| s.focus(window, cx));
        Self {
            kind,
            page_index,
            pt,
            text_input,
        }
    }
}

pub struct UnsavedCloseState {
    pub tab_idx: usize,
    pub title: String,
}

pub enum ActiveDialog {
    PageOp(PageOpDialogState),
    Print(PrintDialogState),
    UsbSign(UsbSignDialogState),
    TextAnnot(TextAnnotDialogState),
    UnsavedClose(UnsavedCloseState),
}
