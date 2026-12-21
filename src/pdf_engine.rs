//! Dual-layer pure-Rust PDF engine:
//! - `pdfium-render` for crisp HiDPI rendering, word/text extraction, links, and search
//! - `lopdf` + `ttf-parser` for pure-Rust page operations, annotations, Vietnamese Unicode
//!   Type0/CIDFont TrueType embedding, image XObjects with alpha masks, and file attachments.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result, anyhow, bail};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use image::GenericImageView;
use lopdf::{Document, Object, ObjectId, Stream, StringFormat, dictionary};
use pdfium_render::prelude::*;

use crate::utils::{
    format_pdf_date, get_pdf_base14_fontname, get_system_font_path, hex_to_rgb_f,
    normalize_plain_url,
};

// ============================================================================
// Common Geometry & Data Types (Top-Left PDF Point Coordinates for UI)
// ============================================================================

/// Rectangle in page visual top-left PDF points `(x0, y0, x1, y1)`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PdfRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl PdfRect {
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self {
            x0: x0.min(x1),
            y0: y0.min(y1),
            x1: x0.max(x1),
            y1: y0.max(y1),
        }
    }

    pub fn width(&self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn height(&self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }

    pub fn intersects(&self, other: &PdfRect) -> bool {
        self.x0 <= other.x1 && self.x1 >= other.x0 && self.y0 <= other.y1 && self.y1 >= other.y0
    }
}

#[derive(Debug, Clone)]
pub struct PageInfo {
    pub width_pt: f32,
    pub height_pt: f32,
    pub rotation_deg: i32,
}

#[derive(Debug, Clone)]
pub struct WordBox {
    pub text: String,
    pub rect: PdfRect,
    pub line_id: usize,
}

#[derive(Debug, Clone)]
pub enum LinkTarget {
    Uri(String),
    InternalPage { page: usize, top_pt: Option<f32> },
    RemoteFile { path: String },
}

#[derive(Debug, Clone)]
pub struct PdfLink {
    pub rect: PdfRect,
    pub target: LinkTarget,
}

#[derive(Debug, Clone)]
pub struct SearchMatch {
    pub page_index: usize,
    pub rects: Vec<PdfRect>,
    pub snippet: String,
}

#[derive(Debug, Clone, Default)]
pub struct DocumentMetadata {
    pub title: String,
    pub author: String,
    pub subject: String,
    pub keywords: String,
    pub creator: String,
    pub producer: String,
    pub created: String,
    pub modified: String,
    pub pdf_version: String,
    pub page_count: usize,
}

#[derive(Debug, Clone)]
pub struct RenderedPage {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkupKind {
    Highlight,
    Underline,
    Strikeout,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TableSpec {
    pub cols: usize,
    pub cells: Vec<Vec<String>>,
    pub aligns: Vec<Vec<u8>>,
    pub col_spacing_pt: f32,
    pub table_mode: bool,
    pub show_grid_border: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LeaderSpec {
    /// Arrowhead target point (point 1: "điểm chọn leader") in UI top-left PDF points.
    pub tip: (f32, f32),
    /// Bend / elbow vertex (point 2) in UI top-left PDF points.
    pub knee: (f32, f32),
    /// Horizontal landing end point (point 3, beside text) in UI top-left PDF points.
    pub end: (f32, f32),
    /// Stroke width of the leader arrow & line in PDF points.
    pub line_width: f32,
}

#[derive(Debug, Clone)]
pub struct FreeTextSpec {
    pub rect: PdfRect,
    pub text: String,
    pub font_family: String,
    pub font_size: f32,
    pub is_bold: bool,
    pub is_italic: bool,
    pub is_underline: bool,
    pub is_strikeout: bool,
    pub align: u8, // 0=left, 1=center, 2=right
    pub text_color_hex: String,
    pub border_color_hex: Option<String>,
    pub fill_color_hex: Option<String>,
    pub border_width: f32,
    pub table: Option<TableSpec>,
    pub leader: Option<LeaderSpec>,
}

#[derive(Debug, Clone)]
pub enum ShapeKind {
    Line { start: (f32, f32), end: (f32, f32), arrow: bool },
    Rect { rect: PdfRect },
    Oval { rect: PdfRect },
    Ink { points: Vec<(f32, f32)> },
}

#[derive(Debug, Clone)]
pub struct ShapeAnnotSpec {
    pub kind: ShapeKind,
    pub stroke_color_hex: String,
    pub fill_color_hex: Option<String>,
    pub line_width: f32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FreeTextStyleMeta {
    pub font_family: String,
    pub font_size: f32,
    pub is_bold: bool,
    pub is_italic: bool,
    pub is_underline: bool,
    pub is_strikeout: bool,
    pub align: u8,
    pub text_color_hex: String,
    pub border_color_hex: Option<String>,
    pub fill_color_hex: Option<String>,
    pub border_width: f32,
    #[serde(default)]
    pub table: Option<TableSpec>,
    #[serde(default)]
    pub leader: Option<LeaderSpec>,
}

/// Interactive metadata for an editable annotation on a PDF page.
#[derive(Debug, Clone)]
pub struct PageAnnotInfo {
    pub annot_index: usize,
    pub subtype: String,
    pub ui_rect: PdfRect,
    pub stroke_color: Option<String>,
    pub fill_color: Option<String>,
    pub line_width: f32,
    pub contents: String,
    pub freetext_style: Option<FreeTextStyleMeta>,
}

// ============================================================================
// PDFium Global Synchronized Runtime
// ============================================================================

struct PdfiumRuntime {
    pdfium: Pdfium,
}

// SAFETY: All access to PdfiumRuntime is serialized through a global Mutex,
// ensuring only one thread calls into PDFium C FFI at any time.
unsafe impl Send for PdfiumRuntime {}

static PDFIUM_RT: OnceLock<Mutex<Result<PdfiumRuntime, String>>> = OnceLock::new();

fn candidate_pdfium_paths() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(env_path) = std::env::var("PDFIUM_DYNAMIC_LIB_PATH")
        && !env_path.trim().is_empty()
    {
        dirs.push(PathBuf::from(env_path));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        dirs.push(dir.to_path_buf());
        dirs.push(dir.join("libs"));
        dirs.push(dir.join("bin"));
        if let Some(parent) = dir.parent() {
            dirs.push(parent.to_path_buf());
            dirs.push(parent.join("libs"));
            if let Some(grand) = parent.parent() {
                dirs.push(grand.to_path_buf());
                dirs.push(grand.join("libs"));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.clone());
        dirs.push(cwd.join("libs"));
        dirs.push(cwd.join("bin"));
    }
    dirs
}

#[cfg(embedded_pdfium)]
static EMBEDDED_PDFIUM_ZLIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pdfium.zlib"));

#[cfg(embedded_pdfium)]
fn extract_embedded_pdfium() -> Result<PathBuf, String> {
    use std::io::Read;

    let expected_len: u64 = env!("EMBEDDED_PDFIUM_LEN").parse().unwrap_or(0);
    let hash = env!("EMBEDDED_PDFIUM_HASH");
    let short_hash = &hash[..hash.len().min(12)];
    let file_name = if cfg!(windows) {
        format!("pdfium-{short_hash}.dll")
    } else {
        format!("libpdfium-{short_hash}.so")
    };

    let mut candidate_dirs = Vec::new();
    if let Some(proj) = directories::ProjectDirs::from("com", "Tron", "TronPDFViewer") {
        candidate_dirs.push(proj.cache_dir().to_path_buf());
    }
    candidate_dirs.push(std::env::temp_dir().join("TronPDFViewer"));

    // Fast path: already extracted in any cache dir with matching byte length (instant startup!)
    for dir in &candidate_dirs {
        let target = dir.join(&file_name);
        if let Ok(meta) = std::fs::metadata(&target)
            && meta.is_file()
            && expected_len > 0
            && meta.len() == expected_len
        {
            return Ok(target);
        }
    }

    let mut decoder = flate2::read::ZlibDecoder::new(EMBEDDED_PDFIUM_ZLIB);
    let mut raw = Vec::with_capacity(expected_len as usize);
    decoder
        .read_to_end(&mut raw)
        .map_err(|e| format!("Giải nén PDFium nhúng thất bại: {e}"))?;

    let mut last_err = String::new();
    for dir in &candidate_dirs {
        if let Err(e) = std::fs::create_dir_all(dir) {
            last_err = e.to_string();
            continue;
        }
        let target = dir.join(&file_name);
        let tmp = dir.join(format!("{file_name}.tmp.{}", std::process::id()));
        if let Err(e) = std::fs::write(&tmp, &raw) {
            last_err = e.to_string();
            continue;
        }
        if std::fs::rename(&tmp, &target).is_err() {
            let _ = std::fs::remove_file(&tmp);
            if !target.is_file()
                && let Err(e) = std::fs::write(&target, &raw)
            {
                last_err = e.to_string();
                continue;
            }
        }
        return Ok(target);
    }
    Err(format!("Không thể giải nén tệp cache PDFium: {last_err}"))
}

fn init_pdfium() -> Result<PdfiumRuntime, String> {
    let lib_name = Pdfium::pdfium_platform_library_name();
    for dir in candidate_pdfium_paths() {
        let candidate = if dir.is_file() {
            dir
        } else {
            dir.join(&lib_name)
        };
        if candidate.is_file()
            && let Ok(bindings) = Pdfium::bind_to_library(&candidate)
        {
            return Ok(PdfiumRuntime {
                pdfium: Pdfium::new(bindings),
            });
        }
    }

    // Embedded compressed PDFium fallback (for standalone single-file .exe!)
    #[cfg(embedded_pdfium)]
    {
        if let Ok(cached_lib) = extract_embedded_pdfium()
            && let Ok(bindings) = Pdfium::bind_to_library(&cached_lib)
        {
            return Ok(PdfiumRuntime {
                pdfium: Pdfium::new(bindings),
            });
        }
    }

    if let Ok(bindings) = Pdfium::bind_to_system_library() {
        return Ok(PdfiumRuntime {
            pdfium: Pdfium::new(bindings),
        });
    }

    Err(format!(
        "Không tìm thấy thư viện PDFium ({}). Hãy đặt {} cùng thư mục với chương trình hoặc trong thư mục libs/.",
        lib_name.to_string_lossy(),
        lib_name.to_string_lossy()
    ))
}

fn with_pdfium<T, F>(f: F) -> Result<T>
where
    F: FnOnce(&Pdfium) -> Result<T>,
{
    let lock = PDFIUM_RT.get_or_init(|| Mutex::new(init_pdfium()));
    let guard = lock
        .lock()
        .map_err(|_| anyhow!("PDFium runtime lock poisoned"))?;
    match &*guard {
        Ok(rt) => f(&rt.pdfium),
        Err(msg) => Err(anyhow!("{msg}")),
    }
}

/// Check if PDFium native library is loaded and ready.
pub fn is_pdfium_available() -> Result<()> {
    with_pdfium(|_| Ok(()))
}

// ============================================================================
// PDFium Queries & High-DPI Rendering
// ============================================================================

/// Read page dimensions & rotations (uses PDFium if available, falls back to lopdf).
pub fn get_page_infos(pdf_bytes: &[u8]) -> Result<Vec<PageInfo>> {
    if let Ok(infos) = with_pdfium(|pdfium| {
        let doc = pdfium
            .load_pdf_from_byte_slice(pdf_bytes, None)
            .map_err(|e| anyhow!("PDFium load error: {e:?}"))?;
        let mut out = Vec::with_capacity(doc.pages().len() as usize);
        for page in doc.pages().iter() {
            let rot = match page.rotation() {
                Ok(PdfPageRenderRotation::Degrees90) => 90,
                Ok(PdfPageRenderRotation::Degrees180) => 180,
                Ok(PdfPageRenderRotation::Degrees270) => 270,
                _ => 0,
            };
            out.push(PageInfo {
                width_pt: page.width().value,
                height_pt: page.height().value,
                rotation_deg: rot,
            });
        }
        Ok(out)
    }) {
        return Ok(infos);
    }

    // Pure-Rust lopdf fallback when pdfium.dll is not yet present
    let doc = load_lopdf_resilient(pdf_bytes).context("lopdf failed to load PDF")?;
    let pages = doc.get_pages();
    let mut out = Vec::with_capacity(pages.len());
    for (_, page_id) in pages {
        let (w, h, rot) = lopdf_page_visual_size(&doc, page_id);
        out.push(PageInfo {
            width_pt: w,
            height_pt: h,
            rotation_deg: rot,
        });
    }
    Ok(out)
}

/// Render a page to RGBA8 pixels at the specified target pixel width & height.
pub fn render_page_rgba(
    pdf_bytes: &[u8],
    page_index: usize,
    target_width: u32,
    target_height: u32,
) -> Result<RenderedPage> {
    let w = target_width.clamp(16, 4096) as i32;
    let h = target_height.clamp(16, 4096) as i32;

    with_pdfium(|pdfium| {
        let doc = pdfium
            .load_pdf_from_byte_slice(pdf_bytes, None)
            .map_err(|e| anyhow!("PDFium load error: {e:?}"))?;
        let page = doc
            .pages()
            .get(page_index as u16)
            .map_err(|e| anyhow!("Page {page_index} out of range: {e:?}"))?;
        let config = PdfRenderConfig::new()
            .set_target_width(w)
            .set_target_height(h)
            .render_form_data(true)
            .render_annotations(true)
            .use_lcd_text_rendering(true);
        let bitmap = page
            .render_with_config(&config)
            .map_err(|e| anyhow!("PDFium render error: {e:?}"))?;
        let img = bitmap.as_image().into_rgba8();
        Ok(RenderedPage {
            width: img.width() as usize,
            height: img.height() as usize,
            rgba: img.into_raw(),
        })
    })
}

/// Convert a PDFium bottom-left rect `(left, bottom, right, top)` into UI top-left coordinates.
fn pdfium_rect_to_top_left(r: &pdfium_render::prelude::PdfRect, page_h: f32) -> PdfRect {
    let x0 = r.left().value;
    let x1 = r.right().value;
    let y0 = page_h - r.top().value;
    let y1 = page_h - r.bottom().value;
    PdfRect::new(x0, y0, x1, y1)
}

/// Extract full UTF-8 text of a page.
pub fn extract_page_text(pdf_bytes: &[u8], page_index: usize) -> Result<String> {
    if let Ok(text) = with_pdfium(|pdfium| {
        let doc = pdfium
            .load_pdf_from_byte_slice(pdf_bytes, None)
            .map_err(|e| anyhow!("{e:?}"))?;
        let page = doc
            .pages()
            .get(page_index as u16)
            .map_err(|e| anyhow!("{e:?}"))?;
        let text_obj = page.text().map_err(|e| anyhow!("{e:?}"))?;
        Ok(text_obj.all())
    }) {
        return Ok(text);
    }

    // Fallback to lopdf text extraction
    let doc = load_lopdf_resilient(pdf_bytes)?;
    let page_num = (page_index + 1) as u32;
    Ok(doc.extract_text(&[page_num]).unwrap_or_default())
}

/// Extract word-level bounding boxes in top-left PDF points for text selection,
/// highlight/underline/strikeout snapping, and V1.5 plain URL detection.
pub fn extract_page_words(pdf_bytes: &[u8], page_index: usize) -> Result<Vec<WordBox>> {
    with_pdfium(|pdfium| {
        let doc = pdfium
            .load_pdf_from_byte_slice(pdf_bytes, None)
            .map_err(|e| anyhow!("{e:?}"))?;
        let page = doc
            .pages()
            .get(page_index as u16)
            .map_err(|e| anyhow!("{e:?}"))?;
        let page_h = page.height().value;
        let text = page.text().map_err(|e| anyhow!("{e:?}"))?;
        let chars = text.chars();

        let mut words = Vec::new();
        let mut cur_text = String::new();
        let mut cur_rect: Option<PdfRect> = None;
        let mut cur_line_id: usize = 0;
        let mut last_word_rect: Option<PdfRect> = None;

        let flush_word = |words: &mut Vec<WordBox>,
                          cur_text: &mut String,
                          cur_rect: &mut Option<PdfRect>,
                          cur_line_id: &mut usize,
                          last_word_rect: &mut Option<PdfRect>| {
            if !cur_text.is_empty()
                && let Some(r) = cur_rect.take()
            {
                if let Some(prev) = *last_word_rect {
                    let prev_cy = (prev.y0 + prev.y1) * 0.5;
                    let r_cy = (r.y0 + r.y1) * 0.5;
                    let line_h = prev.height().max(r.height()).max(6.0);
                    let same_y = (r_cy - prev_cy).abs() <= line_h * 0.65;
                    let forward_x = r.x0 >= prev.x0 - line_h * 0.5;
                    let not_far_col = r.x0 <= prev.x1 + line_h * 3.5;
                    if !(same_y && forward_x && not_far_col) {
                        *cur_line_id += 1;
                    }
                }
                words.push(WordBox {
                    text: std::mem::take(cur_text),
                    rect: r,
                    line_id: *cur_line_id,
                });
                *last_word_rect = Some(r);
            } else {
                cur_text.clear();
                *cur_rect = None;
            }
        };

        for ch in chars.iter() {
            let Some(c) = ch.unicode_char() else {
                flush_word(
                    &mut words,
                    &mut cur_text,
                    &mut cur_rect,
                    &mut cur_line_id,
                    &mut last_word_rect,
                );
                continue;
            };
            if c == '\n' || c == '\r' {
                flush_word(
                    &mut words,
                    &mut cur_text,
                    &mut cur_rect,
                    &mut cur_line_id,
                    &mut last_word_rect,
                );
                if last_word_rect.is_some() {
                    cur_line_id += 1;
                    last_word_rect = None;
                }
                continue;
            }
            if c.is_whitespace() || c.is_control() {
                flush_word(
                    &mut words,
                    &mut cur_text,
                    &mut cur_rect,
                    &mut cur_line_id,
                    &mut last_word_rect,
                );
                continue;
            }
            if let Ok(bounds) = ch.loose_bounds() {
                let r = pdfium_rect_to_top_left(&bounds, page_h);
                if let Some(acc) = &mut cur_rect {
                    // Break word if character jumps far horizontally or to a new line
                    let acc_cy = (acc.y0 + acc.y1) * 0.5;
                    let r_cy = (r.y0 + r.y1) * 0.5;
                    let ref_h = acc.height().max(r.height()).max(6.0);
                    let same_line = (r_cy - acc_cy).abs() <= ref_h * 0.65;
                    let close_x = r.x0 >= acc.x0 - ref_h * 0.5 && r.x0 <= acc.x1 + ref_h * 0.45;
                    if !same_line || !close_x {
                        flush_word(
                            &mut words,
                            &mut cur_text,
                            &mut cur_rect,
                            &mut cur_line_id,
                            &mut last_word_rect,
                        );
                        cur_rect = Some(r);
                    } else {
                        acc.x0 = acc.x0.min(r.x0);
                        acc.y0 = acc.y0.min(r.y0);
                        acc.x1 = acc.x1.max(r.x1);
                        acc.y1 = acc.y1.max(r.y1);
                    }
                } else {
                    cur_rect = Some(r);
                }
                cur_text.push(c);
            }
        }
        flush_word(
            &mut words,
            &mut cur_text,
            &mut cur_rect,
            &mut cur_line_id,
            &mut last_word_rect,
        );
        Ok(words)
    })
}

/// Extract PDF links (native link annotations + V1.5 plain URL detection inside text words).
pub fn extract_page_links(pdf_bytes: &[u8], page_index: usize) -> Result<Vec<PdfLink>> {
    let mut links = Vec::new();
    let mut native_rects: Vec<PdfRect> = Vec::new();

    if let Ok(native) = with_pdfium(|pdfium| {
        let doc = pdfium
            .load_pdf_from_byte_slice(pdf_bytes, None)
            .map_err(|e| anyhow!("{e:?}"))?;
        let page = doc
            .pages()
            .get(page_index as u16)
            .map_err(|e| anyhow!("{e:?}"))?;
        let page_h = page.height().value;
        let mut out = Vec::new();
        for link in page.links().iter() {
            let Ok(rect) = link.rect() else {
                continue;
            };
            let ui_rect = pdfium_rect_to_top_left(&rect, page_h);
            if let Some(action) = link.action() {
                match action {
                    PdfAction::Uri(uri_action) => {
                        if let Ok(uri) = uri_action.uri()
                            && !uri.is_empty()
                        {
                            out.push(PdfLink {
                                rect: ui_rect,
                                target: LinkTarget::Uri(uri),
                            });
                            continue;
                        }
                    }
                    PdfAction::LocalDestination(local_action) => {
                        if let Ok(dest) = local_action.destination()
                            && let Ok(target_p) = dest.page_index()
                        {
                            out.push(PdfLink {
                                rect: ui_rect,
                                target: LinkTarget::InternalPage {
                                    page: target_p as usize,
                                    top_pt: None,
                                },
                            });
                            continue;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(dest) = link.destination()
                && let Ok(target_p) = dest.page_index()
            {
                out.push(PdfLink {
                    rect: ui_rect,
                    target: LinkTarget::InternalPage {
                        page: target_p as usize,
                        top_pt: None,
                    },
                });
            }
        }
        Ok(out)
    }) {
        for l in native {
            native_rects.push(l.rect);
            links.push(l);
        }
    }

    // Also inspect lopdf /Subtype /Link annotations for /Launch and /GoToR external file links
    if let Ok(doc) = load_lopdf_resilient(pdf_bytes)
        && let Ok(page_id) = get_page_id(&doc, page_index)
        && let Ok(pdict) = doc.get_dictionary(page_id)
        && let Ok(annots_obj) = pdict.get(b"Annots")
        && let Ok((_, Object::Array(annots))) = doc.dereference(annots_obj)
    {
        for item in annots {
            let Ok((_, Object::Dictionary(adict))) = doc.dereference(item) else {
                continue;
            };
            if adict.get(b"Subtype").ok().and_then(|o| o.as_name_str().ok()) != Some("Link") {
                continue;
            }
            let Ok(rect_arr) = adict.get(b"Rect").and_then(Object::as_array) else {
                continue;
            };
            if rect_arr.len() != 4 {
                continue;
            }
            let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                obj_as_f32(&rect_arr[0]),
                obj_as_f32(&rect_arr[1]),
                obj_as_f32(&rect_arr[2]),
                obj_as_f32(&rect_arr[3]),
            ) else {
                continue;
            };
            let ui_rect = pdf_rect_to_ui_rect(&doc, page_id, [x0, y0, x1, y1]);
            if let Ok(action_obj) = adict.get(b"A")
                && let Ok((_, Object::Dictionary(act))) = doc.dereference(action_obj)
            {
                let s = act.get(b"S").ok().and_then(|o| o.as_name_str().ok()).unwrap_or("");
                if (s == "Launch" || s == "GoToR")
                    && let Ok(f_obj) = act.get(b"F")
                {
                    let fpath = match doc.dereference(f_obj) {
                        Ok((_, Object::Dictionary(fd))) => fd
                            .get(b"UF")
                            .or_else(|_| fd.get(b"F"))
                            .ok()
                            .map(decode_pdf_string_obj)
                            .unwrap_or_default(),
                        Ok((_, other)) => decode_pdf_string_obj(other),
                        Err(_) => decode_pdf_string_obj(f_obj),
                    };
                    if !fpath.is_empty() && !native_rects.iter().any(|r| r.intersects(&ui_rect)) {
                        native_rects.push(ui_rect);
                        links.push(PdfLink {
                            rect: ui_rect,
                            target: LinkTarget::RemoteFile { path: fpath },
                        });
                    }
                }
            }
        }
    }

    // V1.5 plain URL detection from page words (avoiding duplicates with native links)
    if let Ok(words) = extract_page_words(pdf_bytes, page_index) {
        for w in words {
            if let Some(url) = normalize_plain_url(&w.text) {
                let overlaps_native = native_rects.iter().any(|r| r.intersects(&w.rect));
                if !overlaps_native {
                    links.push(PdfLink {
                        rect: w.rect,
                        target: LinkTarget::Uri(url),
                    });
                }
            }
        }
    }

    Ok(links)
}

/// Case-insensitive full-document search returning exact page rects for highlighting.
pub fn search_document(pdf_bytes: &[u8], query: &str) -> Result<Vec<SearchMatch>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let q_lower = q.to_lowercase();

    with_pdfium(|pdfium| {
        let doc = pdfium
            .load_pdf_from_byte_slice(pdf_bytes, None)
            .map_err(|e| anyhow!("{e:?}"))?;
        let mut results = Vec::new();
        let search_opts = PdfSearchOptions::new();

        for (pno, page) in doc.pages().iter().enumerate() {
            let page_h = page.height().value;
            let Ok(text) = page.text() else {
                continue;
            };
            if let Ok(search) = text.search(q, &search_opts) {
                for segments in search.iter(PdfSearchDirection::SearchForward) {
                    let mut rects = Vec::new();
                    let mut snippet = String::new();
                    for seg in segments.iter() {
                        rects.push(pdfium_rect_to_top_left(&seg.bounds(), page_h));
                        if !snippet.is_empty() {
                            snippet.push(' ');
                        }
                        snippet.push_str(&seg.text());
                    }
                    if !rects.is_empty() {
                        results.push(SearchMatch {
                            page_index: pno,
                            rects,
                            snippet,
                        });
                    }
                }
            } else {
                // Fallback plain text check
                let all = text.all();
                if all.to_lowercase().contains(&q_lower) {
                    results.push(SearchMatch {
                        page_index: pno,
                        rects: vec![PdfRect::new(20.0, 20.0, 200.0, 40.0)],
                        snippet: q.to_owned(),
                    });
                }
            }
        }
        Ok(results)
    })
}

/// Search for text markers on pages for USB Token digital signing placement (KySoPDF / V1.5 style).
pub fn find_text_rects_on_pages(pdf_bytes: &[u8], query: &str) -> Result<Vec<(usize, PdfRect)>> {
    let matches = search_document(pdf_bytes, query)?;
    let mut out = Vec::new();
    for m in matches {
        if let Some(first) = m.rects.first() {
            let mut union = *first;
            for r in &m.rects[1..] {
                union.x0 = union.x0.min(r.x0);
                union.y0 = union.y0.min(r.y0);
                union.x1 = union.x1.max(r.x1);
                union.y1 = union.y1.max(r.y1);
            }
            out.push((m.page_index, union));
        }
    }
    Ok(out)
}

// ============================================================================
// Pure-Rust PDF Structural Operations (`lopdf`)
// ============================================================================

/// Create a minimal valid blank A4 PDF document (595.28 x 841.89 pt).
pub fn create_empty_a4_pdf() -> Vec<u8> {
    create_empty_pdf_with_size(595.28, 841.89)
}

pub fn create_empty_pdf_with_size(width_pt: f32, height_pt: f32) -> Vec<u8> {
    let mut doc = Document::with_version("1.7");
    let pages_id = doc.new_object_id();
    let resources_id = doc.add_object(dictionary! {});
    let content_id = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), width_pt.into(), height_pt.into()],
        "Resources" => resources_id,
        "Contents" => content_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let mut buf = Vec::new();
    let _ = doc.save_to(&mut buf);
    buf
}

fn save_lopdf_doc(doc: &mut Document) -> Result<Vec<u8>> {
    doc.compress();
    let mut buf = Vec::new();
    doc.save_to(&mut buf)
        .context("Failed to serialize PDF document")?;
    Ok(buf)
}

/// Resilient `lopdf` loader that handles real-world PDFs with trailing bytes after `%%EOF`,
/// hybrid XRef tables, or non-standard trailers by falling back to trimming and PDFium
/// clean re-serialization (`save_to_bytes`).
pub fn load_lopdf_resilient(pdf_bytes: &[u8]) -> Result<Document> {
    if let Ok(doc) = Document::load_mem(pdf_bytes) {
        return Ok(doc);
    }

    // Attempt 1: Trim any trailing garbage bytes after the last `%%EOF` marker
    if let Some(eof_pos) = pdf_bytes
        .windows(5)
        .rposition(|w| w == b"%%EOF")
    {
        let trimmed = &pdf_bytes[..eof_pos + 5];
        if let Ok(doc) = Document::load_mem(trimmed) {
            return Ok(doc);
        }
    }

    // Attempt 2: Normalize malformed trailer / XRef stream via PDFium's own PDF writer
    if let Ok(repaired) = with_pdfium(|pdfium| {
        let doc = pdfium
            .load_pdf_from_byte_slice(pdf_bytes, None)
            .map_err(|e| anyhow!("PDFium load error: {e:?}"))?;
        doc.save_to_bytes()
            .map_err(|e| anyhow!("PDFium save_to_bytes error: {e:?}"))
    })
        && let Ok(doc) = Document::load_mem(&repaired)
    {
        return Ok(doc);
    }

    // Final error with original lopdf diagnostic
    Document::load_mem(pdf_bytes).context("Không thể phân tích cấu trúc PDF")
}

fn decode_pdf_string_obj(obj: &Object) -> String {
    match obj {
        Object::String(bytes, _) => {
            if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
                let u16s: Vec<u16> = bytes[2..]
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&u16s)
            } else {
                String::from_utf8_lossy(bytes).into_owned()
            }
        }
        Object::Name(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        _ => String::new(),
    }
}

/// Encode UTF-8 string as PDF UTF-16BE string with BOM so Vietnamese displays in every PDF viewer.
pub fn encode_pdf_utf16_string(text: &str) -> Object {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.push(0xFE);
    bytes.push(0xFF);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_be_bytes());
    }
    Object::String(bytes, StringFormat::Hexadecimal)
}

/// Extract PDF metadata dictionary (`/Info`) and version/page count.
pub fn get_document_metadata(pdf_bytes: &[u8]) -> Result<DocumentMetadata> {
    let doc = load_lopdf_resilient(pdf_bytes).context("Failed to read PDF metadata")?;
    let mut meta = DocumentMetadata {
        pdf_version: format!("PDF {}", doc.version),
        page_count: doc.get_pages().len(),
        ..Default::default()
    };

    if let Ok(info_ref) = doc.trailer.get(b"Info")
        && let Ok(info_id) = info_ref.as_reference()
        && let Ok(info_dict) = doc.get_dictionary(info_id)
    {
        let get_s = |k: &[u8]| -> String {
            info_dict
                .get(k)
                .ok()
                .map(decode_pdf_string_obj)
                .unwrap_or_default()
        };
        meta.title = get_s(b"Title");
        meta.author = get_s(b"Author");
        meta.subject = get_s(b"Subject");
        meta.keywords = get_s(b"Keywords");
        meta.creator = get_s(b"Creator");
        meta.producer = get_s(b"Producer");
        meta.created = format_pdf_date(&get_s(b"CreationDate"));
        meta.modified = format_pdf_date(&get_s(b"ModDate"));
    }

    Ok(meta)
}

fn obj_as_f32(o: &Object) -> Option<f32> {
    match o {
        Object::Real(v) => Some(*v),
        Object::Integer(v) => Some(*v as f32),
        _ => None,
    }
}

/// Get raw `[x0, y0, x1, y1]` MediaBox/CropBox and rotation for a `lopdf` page.
pub fn lopdf_page_box_and_rotation(doc: &Document, page_id: ObjectId) -> ([f32; 4], i32) {
    let mut media_box = [0.0f32, 0.0, 595.28, 841.89];
    let mut crop_box: Option<[f32; 4]> = None;
    let mut rotation: i32 = 0;

    // Walk up /Parent chain for inherited MediaBox / CropBox / Rotate
    let mut cur = Some(page_id);
    let mut depth = 0;
    while let Some(id) = cur
        && depth < 16
    {
        depth += 1;
        let Ok(dict) = doc.get_dictionary(id) else {
            break;
        };
        if crop_box.is_none()
            && let Ok(arr) = dict.get(b"CropBox").and_then(|o| doc.dereference(o)).and_then(|(_, o)| o.as_array())
            && arr.len() == 4
            && let (Some(a), Some(b), Some(c), Some(d)) = (
                obj_as_f32(&arr[0]),
                obj_as_f32(&arr[1]),
                obj_as_f32(&arr[2]),
                obj_as_f32(&arr[3]),
            )
        {
            crop_box = Some([a, b, c, d]);
        }
        if let Ok(arr) = dict.get(b"MediaBox").and_then(|o| doc.dereference(o)).and_then(|(_, o)| o.as_array())
            && arr.len() == 4
            && let (Some(a), Some(b), Some(c), Some(d)) = (
                obj_as_f32(&arr[0]),
                obj_as_f32(&arr[1]),
                obj_as_f32(&arr[2]),
                obj_as_f32(&arr[3]),
            )
        {
            media_box = [a, b, c, d];
        }
        if rotation == 0
            && let Ok(rot) = dict.get(b"Rotate").and_then(Object::as_i64)
        {
            rotation = ((rot % 360) + 360) as i32 % 360;
        }
        cur = dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
    }

    (crop_box.unwrap_or(media_box), rotation)
}

fn lopdf_page_visual_size(doc: &Document, page_id: ObjectId) -> (f32, f32, i32) {
    let (b, rot) = lopdf_page_box_and_rotation(doc, page_id);
    let w = (b[2] - b[0]).abs();
    let h = (b[3] - b[1]).abs();
    if rot == 90 || rot == 270 {
        (h, w, rot)
    } else {
        (w, h, rot)
    }
}

/// Convert UI top-left visual point `(vx, vy)` into native unrotated PDF bottom-left `(px, py)`.
pub fn ui_point_to_pdf_point(doc: &Document, page_id: ObjectId, vx: f32, vy: f32) -> (f32, f32) {
    let (b, rot) = lopdf_page_box_and_rotation(doc, page_id);
    let raw_w = b[2] - b[0];
    let raw_h = b[3] - b[1];
    match rot {
        90 => (b[0] + vy, b[1] + vx),
        180 => (b[2] - vx, b[1] + vy),
        270 => (b[2] - vy, b[3] - vx),
        _ => (b[0] + vx, b[1] + (raw_h - vy)).tap_clamp_noop(raw_w),
    }
}

trait TapClampNoop {
    fn tap_clamp_noop(self, _w: f32) -> Self;
}
impl TapClampNoop for (f32, f32) {
    fn tap_clamp_noop(self, _w: f32) -> Self {
        self
    }
}

/// Convert UI top-left visual `PdfRect` into native PDF bottom-left `[llx, lly, urx, ury]`.
pub fn ui_rect_to_pdf_rect(doc: &Document, page_id: ObjectId, r: PdfRect) -> [f32; 4] {
    let (x0, y0) = ui_point_to_pdf_point(doc, page_id, r.x0, r.y0);
    let (x1, y1) = ui_point_to_pdf_point(doc, page_id, r.x1, r.y1);
    [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
}

/// Convert native PDF bottom-left `[llx, lly, urx, ury]` into UI top-left visual `PdfRect`.
pub fn pdf_rect_to_ui_rect(doc: &Document, page_id: ObjectId, b_rect: [f32; 4]) -> PdfRect {
    let (box_arr, rot) = lopdf_page_box_and_rotation(doc, page_id);
    let raw_h = box_arr[3] - box_arr[1];
    let map_pt = |px: f32, py: f32| -> (f32, f32) {
        match rot {
            90 => (py - box_arr[1], px - box_arr[0]),
            180 => (box_arr[2] - px, py - box_arr[1]),
            270 => (box_arr[3] - py, box_arr[2] - px),
            _ => (px - box_arr[0], raw_h - (py - box_arr[1])),
        }
    };
    let (vx0, vy0) = map_pt(b_rect[0], b_rect[1]);
    let (vx1, vy1) = map_pt(b_rect[2], b_rect[3]);
    PdfRect::new(vx0, vy0, vx1, vy1)
}

fn get_page_id(doc: &Document, page_index: usize) -> Result<ObjectId> {
    let pages = doc.get_pages();
    let page_num = (page_index + 1) as u32;
    pages
        .get(&page_num)
        .copied()
        .ok_or_else(|| anyhow!("Page {} out of range (total {})", page_index + 1, pages.len()))
}

fn get_pages_root_id(doc: &Document) -> Result<ObjectId> {
    let catalog = doc.catalog().context("Missing PDF Catalog")?;
    catalog
        .get(b"Pages")
        .and_then(Object::as_reference)
        .context("Missing Catalog /Pages reference")
}

/// Rebuild a flat `/Pages` tree from an ordered list of page `ObjectId`s.
fn set_ordered_pages(doc: &mut Document, ordered_pages: Vec<ObjectId>) -> Result<()> {
    let pages_root = get_pages_root_id(doc)?;
    for &pid in &ordered_pages {
        if let Ok(dict) = doc.get_object_mut(pid).and_then(Object::as_dict_mut) {
            dict.set("Parent", pages_root);
        }
    }
    let kids: Vec<Object> = ordered_pages.iter().copied().map(Object::Reference).collect();
    let count = ordered_pages.len() as i64;
    if let Ok(root_dict) = doc.get_object_mut(pages_root).and_then(Object::as_dict_mut) {
        root_dict.set("Kids", Object::Array(kids));
        root_dict.set("Count", Object::Integer(count));
    }
    Ok(())
}

/// Insert `count` blank pages of `(width_pt, height_pt)` at 0-based `insert_at`.
pub fn insert_empty_pages(
    pdf_bytes: &[u8],
    width_pt: f32,
    height_pt: f32,
    count: usize,
    insert_at: usize,
) -> Result<Vec<u8>> {
    if count == 0 {
        return Ok(pdf_bytes.to_vec());
    }
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let pages_root = get_pages_root_id(&doc)?;
    let mut ordered: Vec<ObjectId> = doc.get_pages().into_values().collect();
    let pos = insert_at.min(ordered.len());

    let mut new_ids = Vec::with_capacity(count);
    for _ in 0..count {
        let res_id = doc.add_object(dictionary! {});
        let content_id = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
        let pid = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_root,
            "MediaBox" => vec![0.into(), 0.into(), width_pt.into(), height_pt.into()],
            "Resources" => res_id,
            "Contents" => content_id,
        });
        new_ids.push(pid);
    }

    ordered.splice(pos..pos, new_ids);
    set_ordered_pages(&mut doc, ordered)?;
    save_lopdf_doc(&mut doc)
}

fn collect_referenced_ids(obj: &Object, out: &mut Vec<ObjectId>) {
    match obj {
        Object::Reference(id) => out.push(*id),
        Object::Array(arr) => {
            for item in arr {
                collect_referenced_ids(item, out);
            }
        }
        Object::Dictionary(dict) => {
            for (k, v) in dict.iter() {
                if k == b"Parent" {
                    continue;
                }
                collect_referenced_ids(v, out);
            }
        }
        Object::Stream(stream) => {
            for (k, v) in stream.dict.iter() {
                if k == b"Parent" {
                    continue;
                }
                collect_referenced_ids(v, out);
            }
        }
        _ => {}
    }
}

fn remap_object_refs(obj: &mut Object, map: &HashMap<ObjectId, ObjectId>) {
    match obj {
        Object::Reference(id) => {
            if let Some(&new_id) = map.get(id) {
                *id = new_id;
            }
        }
        Object::Array(arr) => {
            for item in arr {
                remap_object_refs(item, map);
            }
        }
        Object::Dictionary(dict) => {
            for (_, v) in dict.iter_mut() {
                remap_object_refs(v, map);
            }
        }
        Object::Stream(stream) => {
            for (_, v) in stream.dict.iter_mut() {
                remap_object_refs(v, map);
            }
        }
        _ => {}
    }
}

/// Insert selected 0-based pages from `src_bytes` into `dest_bytes` at 0-based `insert_at`.
pub fn insert_pages_from_pdf(
    dest_bytes: &[u8],
    src_bytes: &[u8],
    src_page_indices: &[usize],
    insert_at: usize,
) -> Result<Vec<u8>> {
    if src_page_indices.is_empty() {
        return Ok(dest_bytes.to_vec());
    }
    let mut dest = load_lopdf_resilient(dest_bytes).context("Failed to load destination PDF")?;
    let src = load_lopdf_resilient(src_bytes).context("Failed to load source PDF")?;
    let src_pages_map = src.get_pages();
    let pages_root = get_pages_root_id(&dest)?;

    // Gather all objects transitively reachable from the requested source pages
    let mut selected_src_page_ids = Vec::new();
    for &idx in src_page_indices {
        let pnum = (idx + 1) as u32;
        if let Some(&pid) = src_pages_map.get(&pnum) {
            selected_src_page_ids.push(pid);
        }
    }
    if selected_src_page_ids.is_empty() {
        bail!("Không có trang hợp lệ nào được chọn để chèn.");
    }

    // Resolve any inherited /Resources or /Rotate from ancestor /Pages nodes before object traversal
    let mut inherited_resources: HashMap<ObjectId, Object> = HashMap::new();
    let mut inherited_rotate: HashMap<ObjectId, Object> = HashMap::new();
    for &pid in &selected_src_page_ids {
        let has_res = src
            .get_dictionary(pid)
            .ok()
            .is_some_and(|d| d.get(b"Resources").is_ok());
        let has_rot = src
            .get_dictionary(pid)
            .ok()
            .is_some_and(|d| d.get(b"Rotate").is_ok());
        if !has_res || !has_rot {
            let mut cur = pid;
            let mut guard = 0;
            while guard < 16 {
                guard += 1;
                let Ok(dict) = src.get_dictionary(cur) else {
                    break;
                };
                if !has_res
                    && !inherited_resources.contains_key(&pid)
                    && let Ok(res_obj) = dict.get(b"Resources")
                {
                    inherited_resources.insert(pid, res_obj.clone());
                }
                if !has_rot
                    && !inherited_rotate.contains_key(&pid)
                    && let Ok(rot_obj) = dict.get(b"Rotate")
                {
                    inherited_rotate.insert(pid, rot_obj.clone());
                }
                match dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok()) {
                    Some(parent_id) => cur = parent_id,
                    None => break,
                }
            }
        }
    }

    let mut visited: BTreeSet<ObjectId> = BTreeSet::new();
    let mut stack: Vec<ObjectId> = selected_src_page_ids.clone();
    for res_obj in inherited_resources.values() {
        collect_referenced_ids(res_obj, &mut stack);
    }
    while let Some(id) = stack.pop() {
        if !visited.insert(id) {
            continue;
        }
        if let Ok(obj) = src.get_object(id) {
            let mut refs = Vec::new();
            collect_referenced_ids(obj, &mut refs);
            for r in refs {
                if !visited.contains(&r) {
                    stack.push(r);
                }
            }
        }
    }

    // Allocate new ObjectIds in destination document
    let mut id_map: HashMap<ObjectId, ObjectId> = HashMap::with_capacity(visited.len());
    for &old_id in &visited {
        let new_id = dest.new_object_id();
        id_map.insert(old_id, new_id);
    }

    // Copy and remap objects; materialize inherited MediaBox/Resources/Rotate onto copied pages
    let src_page_set: BTreeSet<ObjectId> = selected_src_page_ids.iter().copied().collect();
    for &old_id in &visited {
        if let Ok(orig) = src.get_object(old_id) {
            let mut cloned = orig.clone();
            let is_copied_page = src_page_set.contains(&old_id);
            if is_copied_page
                && let Object::Dictionary(ref mut d) = cloned
            {
                if d.get(b"MediaBox").is_err() {
                    let (b, _) = lopdf_page_box_and_rotation(&src, old_id);
                    d.set(
                        "MediaBox",
                        vec![b[0].into(), b[1].into(), b[2].into(), b[3].into()],
                    );
                }
                if d.get(b"Resources").is_err()
                    && let Some(res_obj) = inherited_resources.get(&old_id)
                {
                    d.set("Resources", res_obj.clone());
                }
                if d.get(b"Rotate").is_err()
                    && let Some(rot_obj) = inherited_rotate.get(&old_id)
                {
                    d.set("Rotate", rot_obj.clone());
                }
            }
            remap_object_refs(&mut cloned, &id_map);
            // Set destination /Parent AFTER remapping so an overlapping ObjectId in `src`
            // can never remap `pages_root` to a copied source object!
            if is_copied_page
                && let Object::Dictionary(ref mut d) = cloned
            {
                d.set("Parent", Object::Reference(pages_root));
            }
            let new_id = id_map[&old_id];
            dest.objects.insert(new_id, cloned);
        }
    }

    let mut ordered: Vec<ObjectId> = dest.get_pages().into_values().collect();
    let pos = insert_at.min(ordered.len());
    let inserted: Vec<ObjectId> = selected_src_page_ids
        .into_iter()
        .filter_map(|id| id_map.get(&id).copied())
        .collect();
    ordered.splice(pos..pos, inserted);
    set_ordered_pages(&mut dest, ordered)?;
    save_lopdf_doc(&mut dest)
}

/// Extract selected 0-based pages into a brand new standalone PDF document.
pub fn extract_pages(pdf_bytes: &[u8], page_indices: &[usize]) -> Result<Vec<u8>> {
    if page_indices.is_empty() {
        bail!("Vui lòng chọn ít nhất một trang để trích xuất.");
    }
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let all_pages = doc.get_pages();
    let keep: BTreeSet<u32> = page_indices.iter().map(|&i| (i + 1) as u32).collect();
    let mut to_delete: Vec<u32> = all_pages
        .keys()
        .copied()
        .filter(|p| !keep.contains(p))
        .collect();
    to_delete.sort_unstable();
    if !to_delete.is_empty() {
        doc.delete_pages(&to_delete);
    }
    doc.prune_objects();
    save_lopdf_doc(&mut doc)
}

/// Delete selected 0-based pages (cannot delete all pages).
pub fn delete_pages(pdf_bytes: &[u8], page_indices: &[usize]) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let total = doc.get_pages().len();
    let unique: BTreeSet<u32> = page_indices
        .iter()
        .filter(|&&i| i < total)
        .map(|&i| (i + 1) as u32)
        .collect();
    if unique.is_empty() {
        return Ok(pdf_bytes.to_vec());
    }
    if unique.len() >= total {
        bail!("Không thể xóa toàn bộ các trang của tài liệu.");
    }
    let del_vec: Vec<u32> = unique.into_iter().collect();
    doc.delete_pages(&del_vec);
    doc.prune_objects();
    save_lopdf_doc(&mut doc)
}

/// Reorder pages of a PDF document according to `new_order` (a permutation of `0..total_pages`).
///
/// Materializes any inherited `/MediaBox`, `/CropBox`, `/Resources`, and `/Rotate` attributes from
/// intermediate `/Pages` nodes before rebuilding `/Kids` so page appearance, annotations, fonts,
/// bookmarks, and internal destinations stay 100% lossless.
pub fn reorder_pages(pdf_bytes: &[u8], new_order: &[usize]) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let pages_map = doc.get_pages();
    let total = pages_map.len();
    if total == 0 {
        bail!("Tài liệu không có trang nào để sắp xếp.");
    }
    if new_order.len() != total {
        bail!(
            "Số lượng trang sắp xếp ({}) không khớp tổng số trang của tài liệu ({}).",
            new_order.len(),
            total
        );
    }

    let mut seen = vec![false; total];
    for &idx in new_order {
        if idx >= total {
            bail!("Chỉ số trang {} vượt quá phạm vi tài liệu ({} trang).", idx + 1, total);
        }
        if seen[idx] {
            bail!("Trang {} bị lặp lại trong danh sách sắp xếp.", idx + 1);
        }
        seen[idx] = true;
    }

    if new_order.iter().enumerate().all(|(i, &p)| i == p) {
        return Ok(pdf_bytes.to_vec());
    }

    // Materialize inherited attributes from intermediate /Pages nodes before flattening under root /Pages
    let all_pids: Vec<ObjectId> = pages_map.values().copied().collect();
    for pid in all_pids {
        let (has_media, has_crop, has_res, has_rot) = doc
            .get_dictionary(pid)
            .map(|d| {
                (
                    d.get(b"MediaBox").is_ok(),
                    d.get(b"CropBox").is_ok(),
                    d.get(b"Resources").is_ok(),
                    d.get(b"Rotate").is_ok(),
                )
            })
            .unwrap_or((true, true, true, true));

        if !has_media || !has_crop || !has_res || !has_rot {
            let mut inh_media: Option<Object> = None;
            let mut inh_crop: Option<Object> = None;
            let mut inh_res: Option<Object> = None;
            let mut inh_rot: Option<Object> = None;
            let mut cur = doc
                .get_dictionary(pid)
                .ok()
                .and_then(|d| d.get(b"Parent").ok())
                .and_then(|o| o.as_reference().ok());
            let mut guard = 0;
            while let Some(anc_id) = cur
                && guard < 16
            {
                guard += 1;
                let Ok(anc) = doc.get_dictionary(anc_id) else {
                    break;
                };
                if !has_media && inh_media.is_none() && let Ok(v) = anc.get(b"MediaBox") {
                    inh_media = Some(v.clone());
                }
                if !has_crop && inh_crop.is_none() && let Ok(v) = anc.get(b"CropBox") {
                    inh_crop = Some(v.clone());
                }
                if !has_res && inh_res.is_none() && let Ok(v) = anc.get(b"Resources") {
                    inh_res = Some(v.clone());
                }
                if !has_rot && inh_rot.is_none() && let Ok(v) = anc.get(b"Rotate") {
                    inh_rot = Some(v.clone());
                }
                cur = anc.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
            }
            if let Ok(pdict) = doc.get_object_mut(pid).and_then(Object::as_dict_mut) {
                if let Some(v) = inh_media {
                    pdict.set("MediaBox", v);
                }
                if let Some(v) = inh_crop {
                    pdict.set("CropBox", v);
                }
                if let Some(v) = inh_res {
                    pdict.set("Resources", v);
                }
                if let Some(v) = inh_rot {
                    pdict.set("Rotate", v);
                }
            }
        }
    }

    let mut ordered_ids = Vec::with_capacity(total);
    for &orig_idx in new_order {
        let pnum = (orig_idx + 1) as u32;
        let pid = pages_map
            .get(&pnum)
            .copied()
            .ok_or_else(|| anyhow!("Không tìm thấy đối tượng trang {}.", orig_idx + 1))?;
        ordered_ids.push(pid);
    }

    set_ordered_pages(&mut doc, ordered_ids)?;
    save_lopdf_doc(&mut doc)
}

/// Rotate selected 0-based pages by `delta_deg` (90, -90, 180, 270).
pub fn rotate_pages(pdf_bytes: &[u8], page_indices: &[usize], delta_deg: i32) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let pages = doc.get_pages();
    for &idx in page_indices {
        let pnum = (idx + 1) as u32;
        if let Some(&pid) = pages.get(&pnum) {
            let (_, cur_rot) = lopdf_page_box_and_rotation(&doc, pid);
            let next_rot = ((cur_rot + delta_deg) % 360 + 360) % 360;
            if let Ok(dict) = doc.get_object_mut(pid).and_then(Object::as_dict_mut) {
                dict.set("Rotate", Object::Integer(next_rot as i64));
            }
        }
    }
    save_lopdf_doc(&mut doc)
}

/// Crop selected 0-based pages by margin amounts in PDF points `(top, bottom, left, right)`.
pub fn crop_pages(
    pdf_bytes: &[u8],
    page_indices: &[usize],
    top: f32,
    bottom: f32,
    left: f32,
    right: f32,
) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let pages = doc.get_pages();
    for &idx in page_indices {
        let pnum = (idx + 1) as u32;
        if let Some(&pid) = pages.get(&pnum) {
            let (cur, _) = lopdf_page_box_and_rotation(&doc, pid);
            let x0 = cur[0] + left;
            let y0 = cur[1] + bottom;
            let x1 = cur[2] - right;
            let y1 = cur[3] - top;
            if x1 - x0 < 20.0 || y1 - y0 < 20.0 {
                bail!("Lề cắt quá lớn trên trang {}.", idx + 1);
            }
            if let Ok(dict) = doc.get_object_mut(pid).and_then(Object::as_dict_mut) {
                dict.set(
                    "CropBox",
                    vec![x0.into(), y0.into(), x1.into(), y1.into()],
                );
            }
        }
    }
    save_lopdf_doc(&mut doc)
}

/// Embed an attached file into the PDF Catalog `/Names -> /EmbeddedFiles`.
pub fn attach_file(pdf_bytes: &[u8], filename: &str, data: &[u8]) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data)?;
    let compressed = encoder.finish()?;

    let ef_stream_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "EmbeddedFile",
            "Filter" => "FlateDecode",
            "Params" => dictionary! { "Size" => data.len() as i64 },
        },
        compressed,
    ));

    let filespec_id = doc.add_object(dictionary! {
        "Type" => "Filespec",
        "F" => Object::string_literal(filename),
        "UF" => encode_pdf_utf16_string(filename),
        "EF" => dictionary! { "F" => ef_stream_id, "UF" => ef_stream_id },
    });

    let catalog_id = doc.trailer.get(b"Root")?.as_reference()?;
    let mut names_arr: Vec<Object> = Vec::new();
    if let Ok(cat) = doc.get_dictionary(catalog_id)
        && let Ok(names_obj) = cat.get(b"Names")
        && let Ok((_, Object::Dictionary(names_dict))) = doc.dereference(names_obj)
        && let Ok(ef_obj) = names_dict.get(b"EmbeddedFiles")
        && let Ok((_, Object::Dictionary(ef_dict))) = doc.dereference(ef_obj)
        && let Ok(existing) = ef_dict.get(b"Names").and_then(Object::as_array)
    {
        names_arr.extend(existing.iter().cloned());
    }
    names_arr.push(encode_pdf_utf16_string(filename));
    names_arr.push(Object::Reference(filespec_id));

    let ef_tree_id = doc.add_object(dictionary! {
        "Names" => Object::Array(names_arr),
    });
    let names_dict_id = doc.add_object(dictionary! {
        "EmbeddedFiles" => ef_tree_id,
    });
    if let Ok(cat) = doc.get_object_mut(catalog_id).and_then(Object::as_dict_mut) {
        cat.set("Names", names_dict_id);
    }

    save_lopdf_doc(&mut doc)
}

// ============================================================================
// Pure-Rust Annotations & Vietnamese Unicode TrueType Embedding (`lopdf`)
// ============================================================================

fn append_page_annot(doc: &mut Document, page_id: ObjectId, annot_id: ObjectId) -> Result<()> {
    let existing = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Annots").ok())
        .cloned();

    match existing {
        Some(Object::Reference(arr_id)) => {
            if let Ok(arr) = doc.get_object_mut(arr_id).and_then(Object::as_array_mut) {
                arr.push(Object::Reference(annot_id));
                return Ok(());
            }
        }
        Some(Object::Array(mut arr)) => {
            arr.push(Object::Reference(annot_id));
            if let Ok(dict) = doc.get_object_mut(page_id).and_then(Object::as_dict_mut) {
                dict.set("Annots", Object::Array(arr));
            }
            return Ok(());
        }
        _ => {}
    }

    if let Ok(dict) = doc.get_object_mut(page_id).and_then(Object::as_dict_mut) {
        dict.set("Annots", Object::Array(vec![Object::Reference(annot_id)]));
    }
    Ok(())
}

/// Build an embedded Type0 CIDFont (`Identity-H`) from a system TrueType font file
/// so Vietnamese Unicode text renders crisply AND remains copyable in all PDF viewers.
struct EmbeddedTtfFont {
    font_id: ObjectId,
    /// Map Unicode char -> (GlyphId, advance width in 1/1000 em)
    glyph_map: BTreeMap<char, (u16, f32)>,
}

fn embed_system_ttf_font(
    doc: &mut Document,
    ttf_bytes: &[u8],
    used_chars: &BTreeSet<char>,
    base_name: &str,
    is_italic: bool,
) -> Result<EmbeddedTtfFont> {
    let face = ttf_parser::Face::parse(ttf_bytes, 0)
        .map_err(|e| anyhow!("Failed to parse TrueType font: {e:?}"))?;
    if face.tables().glyf.is_none() {
        bail!("Font does not contain TrueType glyf outlines (CFF OTF unsupported for /FontFile2)");
    }
    let units_per_em = face.units_per_em().max(1) as f32;
    let scale = 1000.0 / units_per_em;

    let mut glyph_map = BTreeMap::new();
    let mut gid_widths: BTreeMap<u16, i64> = BTreeMap::new();
    let mut gid_to_unicode: BTreeMap<u16, char> = BTreeMap::new();

    for &ch in used_chars {
        let gid = face.glyph_index(ch).map(|g| g.0).unwrap_or(0);
        let adv = face
            .glyph_hor_advance(ttf_parser::GlyphId(gid))
            .map(|a| (a as f32) * scale)
            .unwrap_or(500.0);
        glyph_map.insert(ch, (gid, adv));
        gid_widths.insert(gid, adv.round() as i64);
        gid_to_unicode.entry(gid).or_insert(ch);
    }

    // Compress TTF into /FontFile2
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(ttf_bytes)?;
    let ttf_compressed = enc.finish()?;
    let font_file_id = doc.add_object(Stream::new(
        dictionary! {
            "Length1" => ttf_bytes.len() as i64,
            "Filter" => "FlateDecode",
        },
        ttf_compressed,
    ));

    let bbox = face.global_bounding_box();
    let flags: i64 = if is_italic { 32 | 64 } else { 32 };
    let italic_angle: i64 = if is_italic { -12 } else { 0 };
    let font_desc_id = doc.add_object(dictionary! {
        "Type" => "FontDescriptor",
        "FontName" => Object::Name(base_name.as_bytes().to_vec()),
        "Flags" => flags,
        "FontBBox" => vec![
            ((bbox.x_min as f32 * scale).round() as i64).into(),
            ((bbox.y_min as f32 * scale).round() as i64).into(),
            ((bbox.x_max as f32 * scale).round() as i64).into(),
            ((bbox.y_max as f32 * scale).round() as i64).into(),
        ],
        "ItalicAngle" => italic_angle,
        "Ascent" => (face.ascender() as f32 * scale).round() as i64,
        "Descent" => (face.descender() as f32 * scale).round() as i64,
        "CapHeight" => (face.capital_height().unwrap_or(face.ascender()) as f32 * scale).round() as i64,
        "StemV" => 80_i64,
        "FontFile2" => font_file_id,
    });

    // Build /W array: [ gid [w] ... ]
    let mut w_array: Vec<Object> = Vec::with_capacity(gid_widths.len() * 2);
    for (gid, w) in &gid_widths {
        w_array.push(Object::Integer(*gid as i64));
        w_array.push(Object::Array(vec![Object::Integer(*w)]));
    }

    // Build /ToUnicode CMap for UTF-8 copy/search support
    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n\
         <0000> <FFFF>\n\
         endcodespacerange\n",
    );
    let entries: Vec<(u16, char)> = gid_to_unicode.into_iter().collect();
    for chunk in entries.chunks(100) {
        cmap.push_str(&format!("{} beginbfchar\n", chunk.len()));
        for &(gid, ch) in chunk {
            let mut u16_buf = [0u16; 2];
            let units = ch.encode_utf16(&mut u16_buf);
            let hex_u: String = units.iter().map(|u| format!("{u:04X}")).collect();
            cmap.push_str(&format!("<{gid:04X}> <{hex_u}>\n"));
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str(
        "endcmap\n\
         CMapName currentdict /CMap defineresource pop\n\
         end\n\
         end\n",
    );
    let to_unicode_id = doc.add_object(Stream::new(dictionary! {}, cmap.into_bytes()));

    let cid_font_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "CIDFontType2",
        "BaseFont" => Object::Name(base_name.as_bytes().to_vec()),
        "CIDSystemInfo" => dictionary! {
            "Registry" => Object::string_literal("Adobe"),
            "Ordering" => Object::string_literal("Identity"),
            "Supplement" => 0_i64,
        },
        "FontDescriptor" => font_desc_id,
        "DW" => 500_i64,
        "W" => Object::Array(w_array),
        "CIDToGIDMap" => "Identity",
    });

    let type0_id = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "Type0",
        "BaseFont" => Object::Name(base_name.as_bytes().to_vec()),
        "Encoding" => "Identity-H",
        "DescendantFonts" => vec![Object::Reference(cid_font_id)],
        "ToUnicode" => to_unicode_id,
    });

    Ok(EmbeddedTtfFont {
        font_id: type0_id,
        glyph_map,
    })
}

fn build_freetext_dict(
    doc: &mut Document,
    page_id: ObjectId,
    spec: &FreeTextSpec,
    auto_expand: bool,
) -> Result<lopdf::Dictionary> {
    let line_height = spec.font_size * 1.25;
    let pad = 4.0_f32;

    // Collect characters for embedded TTF (from plain text AND every table/column cell)
    let mut used_chars: BTreeSet<char> = BTreeSet::new();
    for ch in spec.text.chars() {
        if !ch.is_control() {
            used_chars.insert(ch);
        }
    }
    if let Some(ref tbl) = spec.table {
        for row in &tbl.cells {
            for cell in row {
                for ch in cell.chars() {
                    if !ch.is_control() {
                        used_chars.insert(ch);
                    }
                }
            }
        }
    }
    used_chars.insert(' ');

    let font_path = get_system_font_path(&spec.font_family, spec.is_bold, spec.is_italic);
    let embedded = font_path
        .as_deref()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|bytes| {
            let style_suffix = match (spec.is_bold, spec.is_italic) {
                (true, true) => "_BI",
                (true, false) => "_B",
                (false, true) => "_I",
                (false, false) => "",
            };
            let tag = format!(
                "TronFont_{}{style_suffix}",
                spec.font_family
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect::<String>()
            );
            embed_system_ttf_font(doc, &bytes, &used_chars, &tag, spec.is_italic).ok()
        });

    let font_id = if let Some(ref emb) = embedded {
        emb.font_id
    } else {
        let base14 = get_pdf_base14_fontname(&spec.font_family, spec.is_bold, spec.is_italic);
        doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "Type1",
            "BaseFont" => base14,
            "Encoding" => "WinAnsiEncoding",
        })
    };

    let measure_line = |line: &str| -> f32 {
        if let Some(ref emb) = embedded {
            line.chars()
                .map(|c| {
                    emb.glyph_map
                        .get(&c)
                        .map(|(_, w)| (*w / 1000.0) * spec.font_size)
                        .unwrap_or(spec.font_size * 0.5)
                })
                .sum()
        } else {
            line.chars().count() as f32 * spec.font_size * 0.55
        }
    };

    let (tr, tg, tb) = hex_to_rgb_f(&spec.text_color_hex);

    let emit_text_line = |ap: &mut String, line: &str, tx: f32, baseline_y: f32, lw: f32| {
        if line.is_empty() {
            return;
        }
        ap.push_str(&format!(
            "BT /F1 {:.2} Tf 1 0 0 1 {tx:.2} {baseline_y:.2} Tm ",
            spec.font_size
        ));
        if let Some(ref emb) = embedded {
            ap.push('<');
            for ch in line.chars() {
                let gid = emb.glyph_map.get(&ch).map(|(g, _)| *g).unwrap_or(0);
                ap.push_str(&format!("{gid:04X}"));
            }
            ap.push_str("> Tj ET\n");
        } else {
            let escaped = line
                .replace('\\', "\\\\")
                .replace('(', "\\(")
                .replace(')', "\\)");
            ap.push_str(&format!("({escaped}) Tj ET\n"));
        }
        if spec.is_underline && lw > 0.5 {
            let uy = baseline_y - spec.font_size * 0.14;
            let uw = (spec.font_size * 0.07).max(0.6);
            ap.push_str(&format!(
                "{uw:.2} w {tx:.2} {uy:.2} m {:.2} {uy:.2} l S\n",
                tx + lw
            ));
        }
        if spec.is_strikeout && lw > 0.5 {
            let sy = baseline_y + spec.font_size * 0.30;
            let sw = (spec.font_size * 0.07).max(0.6);
            ap.push_str(&format!(
                "{sw:.2} w {tx:.2} {sy:.2} m {:.2} {sy:.2} l S\n",
                tx + lw
            ));
        }
    };

    let (final_ui_rect, ap_stream_bytes, box_w, box_h) = if let Some(ref ldr) = spec.leader {
        // Leader Callout mode: sharp filled arrowhead at `ldr.tip` + bent polyline `tip -> knee -> end`
        // + Vietnamese Unicode text aligned right beside `ldr.end` (matching CAD / V1.5 Leader style).
        let lines: Vec<&str> = if spec.text.trim().is_empty() {
            Vec::new()
        } else {
            spec.text.split('\n').collect()
        };
        let max_line_w = lines
            .iter()
            .map(|l| measure_line(l))
            .fold(0.0_f32, f32::max);
        let text_gap = 6.0_f32;
        let points_right = if (ldr.end.0 - ldr.knee.0).abs() > 0.5 {
            ldr.end.0 >= ldr.knee.0
        } else {
            ldr.end.0 >= ldr.tip.0
        };
        let text_w = if lines.is_empty() {
            0.0
        } else {
            (max_line_w + 4.0).max(12.0)
        };
        let text_h = if lines.is_empty() {
            0.0
        } else {
            (lines.len() as f32) * line_height + 4.0
        };
        let text_top_y = ldr.end.1 - spec.font_size * 0.72;
        let text_bot_y = text_top_y + text_h.max(spec.font_size * 1.15);
        let (text_left_x, text_right_x) = if points_right {
            (ldr.end.0 + text_gap, ldr.end.0 + text_gap + text_w)
        } else {
            (ldr.end.0 - text_gap - text_w, ldr.end.0 - text_gap)
        };

        let lw = ldr.line_width.clamp(0.5, 12.0);
        let head_len = (lw * 5.2).clamp(8.5, 22.0);
        let head_half_w = head_len * 0.38;
        let geom_pad = head_half_w + lw * 2.0 + 3.0;

        let mut min_ux = ldr.tip.0.min(ldr.knee.0).min(ldr.end.0) - geom_pad;
        let mut max_ux = ldr.tip.0.max(ldr.knee.0).max(ldr.end.0) + geom_pad;
        let mut min_uy = ldr.tip.1.min(ldr.knee.1).min(ldr.end.1) - geom_pad;
        let mut max_uy = ldr.tip.1.max(ldr.knee.1).max(ldr.end.1) + geom_pad;
        if !lines.is_empty() {
            min_ux = min_ux.min(text_left_x - 3.0);
            max_ux = max_ux.max(text_right_x + 4.0);
            min_uy = min_uy.min(text_top_y - 3.0);
            max_uy = max_uy.max(text_bot_y + 3.0);
        }
        let ui_r = PdfRect::new(min_ux, min_uy, max_ux, max_uy);
        let pdf_rect = ui_rect_to_pdf_rect(doc, page_id, ui_r);
        let bw = (pdf_rect[2] - pdf_rect[0]).max(1.0);
        let bh = (pdf_rect[3] - pdf_rect[1]).max(1.0);

        let to_local = |ux: f32, uy: f32| -> (f32, f32) {
            let (px, py) = ui_point_to_pdf_point(doc, page_id, ux, uy);
            (px - pdf_rect[0], py - pdf_rect[1])
        };

        let p0 = to_local(ldr.tip.0, ldr.tip.1);
        let p1 = to_local(ldr.knee.0, ldr.knee.1);
        let p2 = to_local(ldr.end.0, ldr.end.1);

        let mut ap = String::from("q\n");
        ap.push_str(&format!("{tr:.4} {tg:.4} {tb:.4} RG\n"));
        ap.push_str(&format!("{tr:.4} {tg:.4} {tb:.4} rg\n"));

        let dx = p0.0 - p1.0;
        let dy = p0.1 - p1.1;
        let seg1_len = (dx * dx + dy * dy).sqrt();
        if seg1_len > 0.5 {
            let ux = dx / seg1_len;
            let uy = dy / seg1_len;
            let hl = head_len.min(seg1_len * 0.85);
            let hw = hl * 0.38;
            let stem_start = (p0.0 - ux * (hl * 0.72), p0.1 - uy * (hl * 0.72));
            let base = (p0.0 - ux * hl, p0.1 - uy * hl);
            let w_left = (base.0 - uy * hw, base.1 + ux * hw);
            let w_right = (base.0 + uy * hw, base.1 - ux * hw);

            if (p2.0 - p1.0).hypot(p2.1 - p1.1) > 0.3 {
                ap.push_str(&format!(
                    "{lw:.2} w 0 J 0 j {:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l S\n",
                    stem_start.0, stem_start.1, p1.0, p1.1, p2.0, p2.1
                ));
            } else {
                ap.push_str(&format!(
                    "{lw:.2} w 0 J {:.2} {:.2} m {:.2} {:.2} l S\n",
                    stem_start.0, stem_start.1, p1.0, p1.1
                ));
            }
            ap.push_str(&format!(
                "{:.2} {:.2} m {:.2} {:.2} l {:.2} {:.2} l h f\n",
                p0.0, p0.1, w_left.0, w_left.1, w_right.0, w_right.1
            ));
        } else if (p2.0 - p1.0).hypot(p2.1 - p1.1) > 0.3 {
            ap.push_str(&format!(
                "{lw:.2} w 0 J {:.2} {:.2} m {:.2} {:.2} l S\n",
                p1.0, p1.1, p2.0, p2.1
            ));
        }

        // Optional frame around the text portion only when user explicitly turns on border
        if !lines.is_empty()
            && let Some(ref border_hex) = spec.border_color_hex
            && !border_hex.eq_ignore_ascii_case("transparent")
            && spec.border_width > 0.0
        {
            let (sr, sg, sb) = hex_to_rgb_f(border_hex);
            let tl_loc = to_local(text_left_x - 2.0, text_top_y - 1.0);
            let br_loc = to_local(text_right_x + 2.0, text_bot_y + 1.0);
            let rx = tl_loc.0.min(br_loc.0);
            let ry = tl_loc.1.min(br_loc.1);
            let rw = (tl_loc.0 - br_loc.0).abs().max(1.0);
            let rh = (tl_loc.1 - br_loc.1).abs().max(1.0);
            ap.push_str(&format!(
                "{:.2} w {sr:.4} {sg:.4} {sb:.4} RG {rx:.2} {ry:.2} {rw:.2} {rh:.2} re S\n",
                spec.border_width
            ));
            ap.push_str(&format!("{tr:.4} {tg:.4} {tb:.4} RG\n"));
        }

        for (i, line) in lines.iter().enumerate() {
            let line_w = measure_line(line);
            let ui_tx = if points_right {
                match spec.align {
                    1 => text_left_x + ((max_line_w - line_w) * 0.5).max(0.0),
                    2 => text_left_x + (max_line_w - line_w).max(0.0),
                    _ => text_left_x,
                }
            } else {
                match spec.align {
                    0 => (text_right_x - line_w).max(text_left_x),
                    1 => text_left_x + ((max_line_w - line_w) * 0.5).max(0.0),
                    _ => (text_right_x - line_w).max(text_left_x),
                }
            };
            let ui_baseline_y = ldr.end.1 + spec.font_size * 0.32 + (i as f32) * line_height;
            let (loc_tx, loc_by) = to_local(ui_tx, ui_baseline_y);
            emit_text_line(&mut ap, line, loc_tx, loc_by, line_w);
        }

        ap.push_str("Q\n");
        (ui_r, ap.into_bytes(), bw, bh)
    } else if let Some(ref tbl) = spec.table
        && tbl.cols >= 2
        && !tbl.cells.is_empty()
    {
        let ncols = tbl.cols;
        let cell_pad = 4.0_f32;
        let extra_w = tbl.col_spacing_pt.max(0.0);

        // Compute width of each column (content-driven + extra spacing, matching V1.5 Python & canvas.rs)
        let mut col_widths = vec![(spec.font_size * 4.5).max(52.0) + extra_w; ncols];
        for row in &tbl.cells {
            for (c, cell) in row.iter().take(ncols).enumerate() {
                let max_lw = cell
                    .split('\n')
                    .map(&measure_line)
                    .fold(0.0_f32, f32::max);
                let needed = max_lw + cell_pad * 2.0 + extra_w;
                if needed > col_widths[c] {
                    col_widths[c] = needed;
                }
            }
        }
        let natural_w: f32 = col_widths.iter().sum();

        // Compute height of each row
        let mut row_heights = Vec::with_capacity(tbl.cells.len());
        for row in &tbl.cells {
            let max_lines = row
                .iter()
                .map(|cell| cell.split('\n').count().max(1))
                .max()
                .unwrap_or(1);
            row_heights.push((max_lines as f32) * line_height + cell_pad * 2.0);
        }
        let natural_h: f32 = row_heights.iter().sum::<f32>().max(line_height + cell_pad * 2.0);

        let ui_r = if auto_expand {
            PdfRect::new(
                spec.rect.x0,
                spec.rect.y0,
                spec.rect.x0 + natural_w,
                spec.rect.y0 + natural_h,
            )
        } else {
            // Scale columns proportionally if user manually resized the table box
            let scale_x = (spec.rect.width() / natural_w.max(1.0)).max(0.2);
            if (scale_x - 1.0).abs() > 0.02 {
                for cw in &mut col_widths {
                    *cw *= scale_x;
                }
            }
            spec.rect
        };

        let pdf_rect = ui_rect_to_pdf_rect(doc, page_id, ui_r);
        let bw = (pdf_rect[2] - pdf_rect[0]).max(1.0);
        let bh = (pdf_rect[3] - pdf_rect[1]).max(1.0);
        let total_cw: f32 = col_widths.iter().sum::<f32>().max(1.0);
        let x_scale = bw / total_cw;
        for cw in &mut col_widths {
            *cw *= x_scale;
        }
        let total_rh: f32 = row_heights.iter().sum::<f32>().max(1.0);
        let y_scale = bh / total_rh;
        for rh in &mut row_heights {
            *rh *= y_scale;
        }

        let mut ap = String::from("q\n");

        // Optional background fill
        if let Some(ref fill_hex) = spec.fill_color_hex
            && !fill_hex.eq_ignore_ascii_case("transparent")
        {
            let (fr, fg, fb) = hex_to_rgb_f(fill_hex);
            ap.push_str(&format!("{fr:.4} {fg:.4} {fb:.4} rg 0 0 {bw:.2} {bh:.2} re f\n"));
        }

        // Grid lines for Table mode ("Bảng" + "Viền") OR outer box border for Text Box columns
        if tbl.table_mode && tbl.show_grid_border {
            let (gr, gg, gb) = spec
                .border_color_hex
                .as_deref()
                .filter(|c| !c.is_empty() && !c.eq_ignore_ascii_case("transparent"))
                .map(hex_to_rgb_f)
                .unwrap_or((0.0, 0.0, 0.0));
            ap.push_str(&format!("0.6 w {gr:.4} {gg:.4} {gb:.4} RG\n"));
            ap.push_str(&format!(
                "0.4 0.4 {:.2} {:.2} re S\n",
                (bw - 0.8).max(0.5),
                (bh - 0.8).max(0.5)
            ));
            let mut x = 0.0_f32;
            for &cw in &col_widths[..col_widths.len().saturating_sub(1)] {
                x += cw;
                ap.push_str(&format!("{x:.2} 0.4 m {x:.2} {:.2} l S\n", (bh - 0.4).max(0.5)));
            }
            let mut top_acc = 0.0_f32;
            for &rh in &row_heights[..row_heights.len().saturating_sub(1)] {
                top_acc += rh;
                let py = bh - top_acc;
                ap.push_str(&format!("0.4 {py:.2} m {:.2} {py:.2} l S\n", (bw - 0.4).max(0.5)));
            }
        } else if let Some(ref border_hex) = spec.border_color_hex
            && !border_hex.eq_ignore_ascii_case("transparent")
            && spec.border_width > 0.0
        {
            let (sr, sg, sb) = hex_to_rgb_f(border_hex);
            let b_w = spec.border_width;
            let half = b_w / 2.0;
            ap.push_str(&format!(
                "{b_w:.2} w {sr:.4} {sg:.4} {sb:.4} RG {half:.2} {half:.2} {:.2} {:.2} re S\n",
                (bw - b_w).max(0.5),
                (bh - b_w).max(0.5)
            ));
        }

        // Draw every cell's text lines with per-cell alignment
        ap.push_str(&format!("{tr:.4} {tg:.4} {tb:.4} rg\n"));
        ap.push_str(&format!("{tr:.4} {tg:.4} {tb:.4} RG\n"));

        let mut row_top_ui = 0.0_f32;
        for (r, row) in tbl.cells.iter().enumerate() {
            let rh = row_heights[r];
            let mut x = 0.0_f32;
            for (c, &cw) in col_widths.iter().enumerate() {
                let cell_text = row.get(c).map(|s| s.as_str()).unwrap_or("");
                let align = tbl
                    .aligns
                    .get(r)
                    .and_then(|ar| ar.get(c))
                    .copied()
                    .unwrap_or(spec.align);
                let avail_w = (cw - cell_pad * 2.0).max(0.0);
                for (li, line) in cell_text.split('\n').enumerate() {
                    let lw = measure_line(line);
                    let dx = match align {
                        1 => ((avail_w - lw) * 0.5).max(0.0),
                        2 => (avail_w - lw).max(0.0),
                        _ => 0.0,
                    };
                    let tx = x + cell_pad + dx;
                    let baseline_y =
                        bh - (row_top_ui + cell_pad + spec.font_size * 0.9 + (li as f32) * line_height);
                    if baseline_y >= -spec.font_size {
                        emit_text_line(&mut ap, line, tx, baseline_y, lw);
                    }
                }
                x += cw;
            }
            row_top_ui += rh;
        }
        ap.push_str("Q\n");
        (ui_r, ap.into_bytes(), bw, bh)
    } else {
        // Free-form plain text mode ("Tự do")
        let lines: Vec<&str> = spec.text.split('\n').collect();
        let ui_r = if auto_expand {
            let max_line_w = lines
                .iter()
                .map(|l| measure_line(l))
                .fold(0.0_f32, f32::max);
            let needed_w = (max_line_w + pad * 2.0 + 8.0).max(40.0);
            let needed_h = ((lines.len().max(1) as f32) * line_height + pad * 2.0 + 4.0)
                .max(spec.font_size * 1.5);
            PdfRect::new(
                spec.rect.x0,
                spec.rect.y0,
                spec.rect.x0 + needed_w,
                spec.rect.y0 + needed_h,
            )
        } else {
            spec.rect
        };

        let pdf_rect = ui_rect_to_pdf_rect(doc, page_id, ui_r);
        let bw = (pdf_rect[2] - pdf_rect[0]).max(1.0);
        let bh = (pdf_rect[3] - pdf_rect[1]).max(1.0);

        let mut ap = String::from("q\n");
        if let Some(ref fill_hex) = spec.fill_color_hex
            && !fill_hex.eq_ignore_ascii_case("transparent")
        {
            let (fr, fg, fb) = hex_to_rgb_f(fill_hex);
            ap.push_str(&format!("{fr:.4} {fg:.4} {fb:.4} rg 0 0 {bw:.2} {bh:.2} re f\n"));
        }

        if let Some(ref border_hex) = spec.border_color_hex
            && !border_hex.eq_ignore_ascii_case("transparent")
            && spec.border_width > 0.0
        {
            let (sr, sg, sb) = hex_to_rgb_f(border_hex);
            let b_w = spec.border_width;
            let half = b_w / 2.0;
            ap.push_str(&format!(
                "{b_w:.2} w {sr:.4} {sg:.4} {sb:.4} RG {half:.2} {half:.2} {:.2} {:.2} re S\n",
                (bw - b_w).max(0.5),
                (bh - b_w).max(0.5)
            ));
        }

        ap.push_str(&format!("{tr:.4} {tg:.4} {tb:.4} rg\n"));
        ap.push_str(&format!("{tr:.4} {tg:.4} {tb:.4} RG\n"));

        for (i, line) in lines.iter().enumerate() {
            let lw = measure_line(line);
            let tx = match spec.align {
                1 => ((bw - lw) / 2.0).max(pad),
                2 => (bw - pad - lw).max(pad),
                _ => pad,
            };
            let baseline_y = bh - pad - spec.font_size * 0.9 - (i as f32) * line_height;
            if baseline_y < -spec.font_size {
                break;
            }
            emit_text_line(&mut ap, line, tx, baseline_y, lw);
        }
        ap.push_str("Q\n");
        (ui_r, ap.into_bytes(), bw, bh)
    };

    let pdf_rect = ui_rect_to_pdf_rect(doc, page_id, final_ui_rect);

    let ap_stream_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "FormType" => 1_i64,
            "BBox" => vec![0.into(), 0.into(), box_w.into(), box_h.into()],
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => font_id },
            },
        },
        ap_stream_bytes,
    ));

    let style_meta = FreeTextStyleMeta {
        font_family: spec.font_family.clone(),
        font_size: spec.font_size,
        is_bold: spec.is_bold,
        is_italic: spec.is_italic,
        is_underline: spec.is_underline,
        is_strikeout: spec.is_strikeout,
        align: spec.align,
        text_color_hex: spec.text_color_hex.clone(),
        border_color_hex: spec.border_color_hex.clone(),
        fill_color_hex: spec.fill_color_hex.clone(),
        border_width: spec.border_width,
        table: spec.table.clone(),
        leader: spec.leader.clone(),
    };
    let style_json = serde_json::to_string(&style_meta).unwrap_or_default();

    let da = format!("/F1 {:.1} Tf {tr:.3} {tg:.3} {tb:.3} rg", spec.font_size);
    let bs_w = if let Some(ref ldr) = spec.leader {
        ldr.line_width
    } else {
        spec.border_width
    };
    let mut dict = dictionary! {
        "Type" => "Annot",
        "Subtype" => "FreeText",
        "Rect" => vec![pdf_rect[0].into(), pdf_rect[1].into(), pdf_rect[2].into(), pdf_rect[3].into()],
        "Contents" => encode_pdf_utf16_string(&spec.text),
        "DA" => Object::string_literal(da),
        "Q" => spec.align as i64,
        "F" => 4_i64, // Print flag
        "BS" => dictionary! { "W" => bs_w },
        "AP" => dictionary! { "N" => ap_stream_id },
        "TronStyle" => Object::string_literal(style_json),
    };
    if let Some(ref ldr) = spec.leader {
        let p0 = ui_point_to_pdf_point(doc, page_id, ldr.tip.0, ldr.tip.1);
        let p1 = ui_point_to_pdf_point(doc, page_id, ldr.knee.0, ldr.knee.1);
        let p2 = ui_point_to_pdf_point(doc, page_id, ldr.end.0, ldr.end.1);
        dict.set("IT", "FreeTextCallout");
        dict.set("LE", "ClosedArrow");
        dict.set(
            "CL",
            vec![
                p0.0.into(),
                p0.1.into(),
                p1.0.into(),
                p1.1.into(),
                p2.0.into(),
                p2.1.into(),
            ],
        );
    }
    if let Some(ref border_hex) = spec.border_color_hex
        && !border_hex.eq_ignore_ascii_case("transparent")
    {
        let (sr, sg, sb) = hex_to_rgb_f(border_hex);
        dict.set("C", vec![sr.into(), sg.into(), sb.into()]);
    } else {
        dict.set("C", vec![tr.into(), tg.into(), tb.into()]);
    }
    if let Some(ref fill_hex) = spec.fill_color_hex
        && !fill_hex.eq_ignore_ascii_case("transparent")
    {
        let (fr, fg, fb) = hex_to_rgb_f(fill_hex);
        dict.set("IC", vec![fr.into(), fg.into(), fb.into()]);
    }
    Ok(dict)
}

/// Add a Typewriter or Text Box FreeText annotation with full Vietnamese Unicode rendering.
pub fn add_freetext_annotation(
    pdf_bytes: &[u8],
    page_index: usize,
    spec: &FreeTextSpec,
) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, page_index)?;
    let dict = build_freetext_dict(&mut doc, page_id, spec, true)?;
    let annot_id = doc.add_object(dict);
    append_page_annot(&mut doc, page_id, annot_id)?;
    save_lopdf_doc(&mut doc)
}

/// Update an existing FreeText annotation in-place (preserving its index in `/Annots`),
/// rebuilding its Vietnamese TrueType appearance stream cleanly.
pub fn update_freetext_annotation(
    pdf_bytes: &[u8],
    page_index: usize,
    annot_index: usize,
    spec: &FreeTextSpec,
    auto_expand: bool,
) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, page_index)?;
    let annot_id = ensure_indirect_annot_id(&mut doc, page_id, annot_index)?;
    let new_dict = build_freetext_dict(&mut doc, page_id, spec, auto_expand)?;
    doc.objects.insert(annot_id, Object::Dictionary(new_dict));
    save_lopdf_doc(&mut doc)
}

/// Add a Sticky Note (`/Subtype /Text`) annotation.
pub fn add_sticky_note(
    pdf_bytes: &[u8],
    page_index: usize,
    ui_pos: (f32, f32),
    contents: &str,
    color_hex: &str,
) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, page_index)?;
    let ui_rect = PdfRect::new(ui_pos.0, ui_pos.1, ui_pos.0 + 22.0, ui_pos.1 + 22.0);
    let r = ui_rect_to_pdf_rect(&doc, page_id, ui_rect);
    let (cr, cg, cb) = hex_to_rgb_f(color_hex);

    let annot_id = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Text",
        "Name" => "Comment",
        "Rect" => vec![r[0].into(), r[1].into(), r[2].into(), r[3].into()],
        "Contents" => encode_pdf_utf16_string(contents),
        "C" => vec![cr.into(), cg.into(), cb.into()],
        "F" => 4_i64,
    });
    append_page_annot(&mut doc, page_id, annot_id)?;
    save_lopdf_doc(&mut doc)
}

/// Build the `/AP /N` Form XObject stream (and `/Resources` for Highlight transparency)
/// for a Highlight, Underline, or StrikeOut text markup annotation.
fn build_markup_appearance_stream(
    doc: &mut Document,
    subtype: &str,
    pdf_rect: [f32; 4],
    quad_rects: &[[f32; 4]],
    color_rgb: (f32, f32, f32),
    line_width: f32,
    opacity: f32,
) -> ObjectId {
    let (cr, cg, cb) = color_rgb;
    let min_x = pdf_rect[0];
    let min_y = pdf_rect[1];
    let box_w = (pdf_rect[2] - pdf_rect[0]).max(1.0);
    let box_h = (pdf_rect[3] - pdf_rect[1]).max(1.0);
    let lw = line_width.max(0.5);

    let mut ap = String::from("q\n");
    if subtype == "Highlight" {
        ap.push_str("/GS1 gs\n");
    }

    for pr in quad_rects {
        let lx = pr[0] - min_x;
        let ly = pr[1] - min_y;
        let w = (pr[2] - pr[0]).max(0.5);
        let h = (pr[3] - pr[1]).max(0.5);
        match subtype {
            "Highlight" => {
                ap.push_str(&format!(
                    "{cr:.4} {cg:.4} {cb:.4} rg {lx:.2} {ly:.2} {w:.2} {h:.2} re f\n"
                ));
            }
            "Underline" => {
                let uy = ly + (lw * 0.5).clamp(1.0, (h * 0.35).max(1.0));
                ap.push_str(&format!(
                    "{lw:.2} w {cr:.4} {cg:.4} {cb:.4} RG {lx:.2} {uy:.2} m {:.2} {uy:.2} l S\n",
                    lx + w
                ));
            }
            "StrikeOut" => {
                let sy = ly + h * 0.45;
                ap.push_str(&format!(
                    "{lw:.2} w {cr:.4} {cg:.4} {cb:.4} RG {lx:.2} {sy:.2} m {:.2} {sy:.2} l S\n",
                    lx + w
                ));
            }
            _ => {}
        }
    }
    ap.push_str("Q\n");

    let mut resources = dictionary! {};
    if subtype == "Highlight" {
        let ca = opacity.clamp(0.05, 1.0);
        let gs_id = doc.add_object(dictionary! {
            "Type" => "ExtGState",
            "CA" => ca,
            "ca" => ca,
            "BM" => "Multiply",
        });
        resources.set("ExtGState", dictionary! { "GS1" => gs_id });
    }

    doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "FormType" => 1_i64,
            "BBox" => vec![0.into(), 0.into(), box_w.into(), box_h.into()],
            "Resources" => resources,
        },
        ap.into_bytes(),
    ))
}

/// Add a Highlight, Underline, or Strikeout text markup annotation with explicit appearance stream.
pub fn add_markup_annotation(
    pdf_bytes: &[u8],
    page_index: usize,
    kind: MarkupKind,
    ui_rects: &[PdfRect],
    color_hex: &str,
    line_width: f32,
) -> Result<Vec<u8>> {
    if ui_rects.is_empty() {
        return Ok(pdf_bytes.to_vec());
    }
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, page_index)?;
    let (cr, cg, cb) = hex_to_rgb_f(color_hex);

    let mut pdf_rects = Vec::with_capacity(ui_rects.len());
    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;

    for &ur in ui_rects {
        let pr = ui_rect_to_pdf_rect(&doc, page_id, ur);
        min_x = min_x.min(pr[0]);
        min_y = min_y.min(pr[1]);
        max_x = max_x.max(pr[2]);
        max_y = max_y.max(pr[3]);
        pdf_rects.push(pr);
    }

    let mut quad_points: Vec<Object> = Vec::with_capacity(pdf_rects.len() * 8);
    for pr in &pdf_rects {
        // QuadPoints: UL, UR, LL, LR
        quad_points.extend([
            pr[0].into(),
            pr[3].into(),
            pr[2].into(),
            pr[3].into(),
            pr[0].into(),
            pr[1].into(),
            pr[2].into(),
            pr[1].into(),
        ]);
    }

    let subtype = match kind {
        MarkupKind::Highlight => "Highlight",
        MarkupKind::Underline => "Underline",
        MarkupKind::Strikeout => "StrikeOut",
    };
    let ca = if kind == MarkupKind::Highlight { 0.38_f32 } else { 1.0_f32 };
    let lw = line_width.max(0.5);

    let ap_stream_id = build_markup_appearance_stream(
        &mut doc,
        subtype,
        [min_x, min_y, max_x, max_y],
        &pdf_rects,
        (cr, cg, cb),
        lw,
        ca,
    );

    let mut annot_dict = dictionary! {
        "Type" => "Annot",
        "Subtype" => subtype,
        "Rect" => vec![min_x.into(), min_y.into(), max_x.into(), max_y.into()],
        "QuadPoints" => Object::Array(quad_points),
        "C" => vec![cr.into(), cg.into(), cb.into()],
        "CA" => ca,
        "F" => 4_i64,
        "AP" => dictionary! { "N" => ap_stream_id },
    };
    if kind != MarkupKind::Highlight {
        annot_dict.set("BS", dictionary! { "W" => lw });
    }
    let annot_id = doc.add_object(annot_dict);

    append_page_annot(&mut doc, page_id, annot_id)?;
    save_lopdf_doc(&mut doc)
}

/// Add a Line, Arrow, Rectangle, Oval, or Pencil (Ink) annotation with explicit appearance stream.
pub fn add_shape_annotation(
    pdf_bytes: &[u8],
    page_index: usize,
    spec: &ShapeAnnotSpec,
) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, page_index)?;
    let (sr, sg, sb) = hex_to_rgb_f(&spec.stroke_color_hex);
    let has_fill = spec
        .fill_color_hex
        .as_deref()
        .is_some_and(|h| !h.is_empty() && !h.eq_ignore_ascii_case("transparent"));
    let (fr, fg, fb) = spec
        .fill_color_hex
        .as_deref()
        .map(hex_to_rgb_f)
        .unwrap_or((1.0, 1.0, 1.0));
    let lw = spec.line_width.max(0.5);
    let pad = lw * 4.0 + 8.0;

    let (subtype, pdf_rect, ap_body, extra_dict) = match &spec.kind {
        ShapeKind::Line { start, end, arrow } => {
            let p0 = ui_point_to_pdf_point(&doc, page_id, start.0, start.1);
            let p1 = ui_point_to_pdf_point(&doc, page_id, end.0, end.1);
            let rect = [
                p0.0.min(p1.0) - pad,
                p0.1.min(p1.1) - pad,
                p0.0.max(p1.0) + pad,
                p0.1.max(p1.1) + pad,
            ];
            let lx0 = p0.0 - rect[0];
            let ly0 = p0.1 - rect[1];
            let lx1 = p1.0 - rect[0];
            let ly1 = p1.1 - rect[1];
            let mut ap = format!(
                "q {lw:.2} w 1 J {sr:.4} {sg:.4} {sb:.4} RG {lx0:.2} {ly0:.2} m {lx1:.2} {ly1:.2} l S\n"
            );
            if *arrow {
                let dx = lx1 - lx0;
                let dy = ly1 - ly0;
                let dist = (dx * dx + dy * dy).sqrt().max(0.001);
                let ux = dx / dist;
                let uy = dy / dist;
                let head_len = (lw * 5.0).clamp(8.0, 22.0);
                let head_w = head_len * 0.45;
                let bx = lx1 - ux * head_len;
                let by = ly1 - uy * head_len;
                let p_left = (bx - uy * head_w, by + ux * head_w);
                let p_right = (bx + uy * head_w, by - ux * head_w);
                ap.push_str(&format!(
                    "{sr:.4} {sg:.4} {sb:.4} rg {lx1:.2} {ly1:.2} m {:.2} {:.2} l {:.2} {:.2} l h f\n",
                    p_left.0, p_left.1, p_right.0, p_right.1
                ));
            }
            ap.push_str("Q\n");
            let mut extra = dictionary! {
                "L" => vec![p0.0.into(), p0.1.into(), p1.0.into(), p1.1.into()],
            };
            if *arrow {
                extra.set("LE", vec![Object::Name(b"None".to_vec()), Object::Name(b"ClosedArrow".to_vec())]);
            }
            ("Line", rect, ap, extra)
        }
        ShapeKind::Rect { rect } => {
            let pr = ui_rect_to_pdf_rect(&doc, page_id, *rect);
            let outer = [pr[0] - lw, pr[1] - lw, pr[2] + lw, pr[3] + lw];
            let w = (pr[2] - pr[0]).max(1.0);
            let h = (pr[3] - pr[1]).max(1.0);
            let mut ap = format!("q {lw:.2} w {sr:.4} {sg:.4} {sb:.4} RG ");
            if has_fill {
                ap.push_str(&format!("{fr:.4} {fg:.4} {fb:.4} rg {lw:.2} {lw:.2} {w:.2} {h:.2} re B Q\n"));
            } else {
                ap.push_str(&format!("{lw:.2} {lw:.2} {w:.2} {h:.2} re S Q\n"));
            }
            ("Square", outer, ap, dictionary! {})
        }
        ShapeKind::Oval { rect } => {
            let pr = ui_rect_to_pdf_rect(&doc, page_id, *rect);
            let outer = [pr[0] - lw, pr[1] - lw, pr[2] + lw, pr[3] + lw];
            let rx = (pr[2] - pr[0]).max(1.0) / 2.0;
            let ry = (pr[3] - pr[1]).max(1.0) / 2.0;
            let cx = lw + rx;
            let cy = lw + ry;
            let k = 0.552_284_8_f32;
            let ox = rx * k;
            let oy = ry * k;
            let op = if has_fill { "B" } else { "S" };
            let fill_cmd = if has_fill {
                format!("{fr:.4} {fg:.4} {fb:.4} rg ")
            } else {
                String::new()
            };
            let ap = format!(
                "q {lw:.2} w {sr:.4} {sg:.4} {sb:.4} RG {fill_cmd}\
                 {:.2} {:.2} m \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c h {op} Q\n",
                cx + rx, cy,
                cx + rx, cy + oy, cx + ox, cy + ry, cx, cy + ry,
                cx - ox, cy + ry, cx - rx, cy + oy, cx - rx, cy,
                cx - rx, cy - oy, cx - ox, cy - ry, cx, cy - ry,
                cx + ox, cy - ry, cx + rx, cy - oy, cx + rx, cy,
            );
            ("Circle", outer, ap, dictionary! {})
        }
        ShapeKind::Ink { points } => {
            if points.len() < 2 {
                return Ok(pdf_bytes.to_vec());
            }
            let pts: Vec<(f32, f32)> = points
                .iter()
                .map(|&(x, y)| ui_point_to_pdf_point(&doc, page_id, x, y))
                .collect();
            let mut min_x = f32::MAX;
            let mut min_y = f32::MAX;
            let mut max_x = f32::MIN;
            let mut max_y = f32::MIN;
            for &(x, y) in &pts {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
            let rect = [min_x - pad, min_y - pad, max_x + pad, max_y + pad];
            let mut ap = format!("q {lw:.2} w 1 J 1 j {sr:.4} {sg:.4} {sb:.4} RG ");
            let mut ink_list = Vec::with_capacity(pts.len() * 2);
            for (i, &(x, y)) in pts.iter().enumerate() {
                ink_list.push(x.into());
                ink_list.push(y.into());
                let lx = x - rect[0];
                let ly = y - rect[1];
                if i == 0 {
                    ap.push_str(&format!("{lx:.2} {ly:.2} m "));
                } else {
                    ap.push_str(&format!("{lx:.2} {ly:.2} l "));
                }
            }
            ap.push_str("S Q\n");
            let extra = dictionary! {
                "InkList" => vec![Object::Array(ink_list)],
            };
            ("Ink", rect, ap, extra)
        }
    };

    let box_w = (pdf_rect[2] - pdf_rect[0]).max(1.0);
    let box_h = (pdf_rect[3] - pdf_rect[1]).max(1.0);
    let ap_stream_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "FormType" => 1_i64,
            "BBox" => vec![0.into(), 0.into(), box_w.into(), box_h.into()],
        },
        ap_body.into_bytes(),
    ));

    let mut dict = dictionary! {
        "Type" => "Annot",
        "Subtype" => subtype,
        "Rect" => vec![pdf_rect[0].into(), pdf_rect[1].into(), pdf_rect[2].into(), pdf_rect[3].into()],
        "C" => vec![sr.into(), sg.into(), sb.into()],
        "BS" => dictionary! { "W" => lw },
        "F" => 4_i64,
        "AP" => dictionary! { "N" => ap_stream_id },
    };
    if has_fill {
        dict.set("IC", vec![fr.into(), fg.into(), fb.into()]);
    }
    for (k, v) in extra_dict.into_iter() {
        dict.set(k, v);
    }

    let annot_id = doc.add_object(dict);
    append_page_annot(&mut doc, page_id, annot_id)?;
    save_lopdf_doc(&mut doc)
}

/// Add a rubber stamp annotation (DRAFT, APPROVED, CONFIDENTIAL, FINAL, etc.).
pub fn add_stamp_annotation(
    pdf_bytes: &[u8],
    page_index: usize,
    ui_rect: PdfRect,
    stamp_label: &str,
    color_hex: &str,
) -> Result<Vec<u8>> {
    let spec = FreeTextSpec {
        rect: ui_rect,
        text: stamp_label.to_owned(),
        font_family: "Arial".to_owned(),
        font_size: 18.0,
        is_bold: true,
        is_italic: false,
        is_underline: false,
        is_strikeout: false,
        align: 1,
        text_color_hex: color_hex.to_owned(),
        border_color_hex: Some(color_hex.to_owned()),
        fill_color_hex: Some("transparent".to_owned()),
        border_width: 2.2,
        table: None,
        leader: None,
    };
    add_freetext_annotation(pdf_bytes, page_index, &spec)
}

/// Embed a PNG/JPEG image (preserving PNG alpha transparency via `/SMask`) as a Stamp annotation.
pub fn add_image_annotation(
    pdf_bytes: &[u8],
    page_index: usize,
    ui_rect: PdfRect,
    image_bytes: &[u8],
) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, page_index)?;
    let pdf_rect = ui_rect_to_pdf_rect(&doc, page_id, ui_rect);
    let box_w = (pdf_rect[2] - pdf_rect[0]).max(1.0);
    let box_h = (pdf_rect[3] - pdf_rect[1]).max(1.0);

    let img_xobj_id = embed_image_xobject(&mut doc, image_bytes)?;
    let ap_stream_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "FormType" => 1_i64,
            "BBox" => vec![0.into(), 0.into(), box_w.into(), box_h.into()],
            "Resources" => dictionary! {
                "XObject" => dictionary! { "Im0" => img_xobj_id },
            },
        },
        format!("q {box_w:.2} 0 0 {box_h:.2} 0 0 cm /Im0 Do Q\n").into_bytes(),
    ));

    let annot_id = doc.add_object(dictionary! {
        "Type" => "Annot",
        "Subtype" => "Stamp",
        "Name" => "ImageStamp",
        "Rect" => vec![pdf_rect[0].into(), pdf_rect[1].into(), pdf_rect[2].into(), pdf_rect[3].into()],
        "F" => 4_i64,
        "AP" => dictionary! { "N" => ap_stream_id },
    });

    append_page_annot(&mut doc, page_id, annot_id)?;
    save_lopdf_doc(&mut doc)
}

/// Create a compressed PDF `/Image` XObject (with `/SMask` if alpha channel is non-opaque).
pub fn embed_image_xobject(doc: &mut Document, image_bytes: &[u8]) -> Result<ObjectId> {
    let dyn_img = image::load_from_memory(image_bytes)
        .context("Không thể đọc dữ liệu ảnh (hỗ trợ PNG/JPG/BMP)")?;
    let (w, h) = dyn_img.dimensions();
    let rgba = dyn_img.to_rgba8();

    let mut rgb_raw = Vec::with_capacity((w * h * 3) as usize);
    let mut alpha_raw = Vec::with_capacity((w * h) as usize);
    let mut has_alpha = false;
    for px in rgba.pixels() {
        rgb_raw.push(px[0]);
        rgb_raw.push(px[1]);
        rgb_raw.push(px[2]);
        alpha_raw.push(px[3]);
        if px[3] != 255 {
            has_alpha = true;
        }
    }

    let mut rgb_enc = ZlibEncoder::new(Vec::new(), Compression::default());
    rgb_enc.write_all(&rgb_raw)?;
    let rgb_compressed = rgb_enc.finish()?;

    let mut img_dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => w as i64,
        "Height" => h as i64,
        "ColorSpace" => "DeviceRGB",
        "BitsPerComponent" => 8_i64,
        "Filter" => "FlateDecode",
    };

    if has_alpha {
        let mut a_enc = ZlibEncoder::new(Vec::new(), Compression::default());
        a_enc.write_all(&alpha_raw)?;
        let alpha_compressed = a_enc.finish()?;
        let smask_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => w as i64,
                "Height" => h as i64,
                "ColorSpace" => "DeviceGray",
                "BitsPerComponent" => 8_i64,
                "Filter" => "FlateDecode",
            },
            alpha_compressed,
        ));
        img_dict.set("SMask", smask_id);
    }

    Ok(doc.add_object(Stream::new(img_dict, rgb_compressed)))
}

/// Remove the topmost non-signature annotation containing UI point `(vx, vy)` on `page_index`.
pub fn erase_annotation_at(
    pdf_bytes: &[u8],
    page_index: usize,
    vx: f32,
    vy: f32,
) -> Result<Option<Vec<u8>>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, page_index)?;
    let (px, py) = ui_point_to_pdf_point(&doc, page_id, vx, vy);

    let annots_obj = match doc.get_dictionary(page_id)?.get(b"Annots") {
        Ok(o) => o.clone(),
        Err(_) => return Ok(None),
    };

    let (arr_obj_id, annots_vec) = match annots_obj {
        Object::Reference(id) => (Some(id), doc.get_object(id)?.as_array()?.clone()),
        Object::Array(arr) => (None, arr),
        _ => return Ok(None),
    };

    let mut remove_idx: Option<usize> = None;
    for (idx, item) in annots_vec.iter().enumerate().rev() {
        let Ok((_, Object::Dictionary(dict))) = doc.dereference(item) else {
            continue;
        };
        // Never erase digital signature widgets or links with Eraser
        let subtype = dict
            .get(b"Subtype")
            .ok()
            .and_then(|o| o.as_name_str().ok())
            .unwrap_or("");
        if subtype == "Link" {
            continue;
        }
        if subtype == "Widget"
            && dict
                .get(b"FT")
                .ok()
                .and_then(|o| o.as_name_str().ok())
                == Some("Sig")
        {
            continue;
        }
        if let Ok(rect_arr) = dict.get(b"Rect").and_then(Object::as_array)
            && rect_arr.len() == 4
            && let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
                obj_as_f32(&rect_arr[0]),
                obj_as_f32(&rect_arr[1]),
                obj_as_f32(&rect_arr[2]),
                obj_as_f32(&rect_arr[3]),
            )
        {
            let r = PdfRect::new(x0, y0, x1, y1);
            if r.contains(px, py) {
                remove_idx = Some(idx);
                break;
            }
        }
    }

    let Some(idx) = remove_idx else {
        return Ok(None);
    };

    let mut new_arr = annots_vec;
    new_arr.remove(idx);
    if let Some(arr_id) = arr_obj_id {
        doc.objects.insert(arr_id, Object::Array(new_arr));
    } else if let Ok(dict) = doc.get_object_mut(page_id).and_then(Object::as_dict_mut) {
        dict.set("Annots", Object::Array(new_arr));
    }

    Ok(Some(save_lopdf_doc(&mut doc)?))
}

fn pdf_color_array_to_hex(obj: &Object) -> Option<String> {
    let arr = obj.as_array().ok()?;
    match arr.len() {
        3 => {
            let r = (obj_as_f32(&arr[0])?.clamp(0.0, 1.0) * 255.0).round() as u8;
            let g = (obj_as_f32(&arr[1])?.clamp(0.0, 1.0) * 255.0).round() as u8;
            let b = (obj_as_f32(&arr[2])?.clamp(0.0, 1.0) * 255.0).round() as u8;
            Some(format!("#{r:02X}{g:02X}{b:02X}"))
        }
        1 => {
            let g = (obj_as_f32(&arr[0])?.clamp(0.0, 1.0) * 255.0).round() as u8;
            Some(format!("#{g:02X}{g:02X}{g:02X}"))
        }
        _ => None,
    }
}

fn is_editable_annot_dict(dict: &lopdf::Dictionary) -> bool {
    let subtype = dict
        .get(b"Subtype")
        .ok()
        .and_then(|o| o.as_name_str().ok())
        .unwrap_or("");
    if subtype.is_empty() || subtype == "Link" || subtype == "Popup" {
        return false;
    }
    if subtype == "Widget" {
        return false;
    }
    true
}

/// List all user-selectable/editable annotations on `page_index`.
pub fn list_page_annotations(pdf_bytes: &[u8], page_index: usize) -> Vec<PageAnnotInfo> {
    let Ok(doc) = load_lopdf_resilient(pdf_bytes) else {
        return Vec::new();
    };
    let Ok(page_id) = get_page_id(&doc, page_index) else {
        return Vec::new();
    };
    let Ok(annots_obj) = doc.get_dictionary(page_id).and_then(|d| d.get(b"Annots")) else {
        return Vec::new();
    };
    let Ok((_, Object::Array(annots))) = doc.dereference(annots_obj) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for (idx, item) in annots.iter().enumerate() {
        let Ok((_, Object::Dictionary(dict))) = doc.dereference(item) else {
            continue;
        };
        if !is_editable_annot_dict(dict) {
            continue;
        }
        let subtype = dict
            .get(b"Subtype")
            .ok()
            .and_then(|o| o.as_name_str().ok())
            .unwrap_or("Annot")
            .to_owned();
        let Ok(rect_arr) = dict
            .get(b"Rect")
            .and_then(|o| doc.dereference(o))
            .and_then(|(_, o)| o.as_array())
        else {
            continue;
        };
        if rect_arr.len() != 4 {
            continue;
        }
        let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
            obj_as_f32(&rect_arr[0]),
            obj_as_f32(&rect_arr[1]),
            obj_as_f32(&rect_arr[2]),
            obj_as_f32(&rect_arr[3]),
        ) else {
            continue;
        };
        let ui_rect = pdf_rect_to_ui_rect(&doc, page_id, [x0, y0, x1, y1]);
        let stroke_color = dict
            .get(b"C")
            .ok()
            .and_then(|o| doc.dereference(o).ok())
            .and_then(|(_, o)| pdf_color_array_to_hex(o));
        let fill_color = dict
            .get(b"IC")
            .ok()
            .and_then(|o| doc.dereference(o).ok())
            .and_then(|(_, o)| pdf_color_array_to_hex(o));
        let line_width = dict
            .get(b"BS")
            .ok()
            .and_then(|o| doc.dereference(o).ok())
            .and_then(|(_, o)| o.as_dict().ok())
            .and_then(|bs| bs.get(b"W").ok())
            .and_then(obj_as_f32)
            .unwrap_or(2.0);
        let contents = dict
            .get(b"Contents")
            .ok()
            .map(decode_pdf_string_obj)
            .unwrap_or_default();

        let freetext_style = if subtype == "FreeText" {
            extract_freetext_style_meta(dict, &stroke_color, &fill_color, line_width)
        } else {
            None
        };

        out.push(PageAnnotInfo {
            annot_index: idx,
            subtype,
            ui_rect,
            stroke_color,
            fill_color,
            line_width,
            contents,
            freetext_style,
        });
    }
    out
}

fn unescape_python_table_cell(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '^' {
            match chars.next() {
                Some('c') => out.push('^'),
                Some('n') => out.push('\n'),
                Some('p') => out.push('|'),
                Some('l') => out.push('('),
                Some('r') => out.push(')'),
                Some('b') => out.push('\\'),
                Some(other) => out.push(other),
                None => out.push('^'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn parse_python_tron_tbl(spec: &str) -> Option<TableSpec> {
    let parts: Vec<&str> = spec.splitn(7, '|').collect();
    if parts.len() < 7 || parts[0] != "T2" {
        return None;
    }
    let show_grid_border = parts[1] == "1";
    let col_spacing_pt = parts[2].parse::<f32>().unwrap_or(0.0).max(0.0);
    let nrows = parts[3].parse::<usize>().ok()?.max(1);
    let ncols = parts[4].parse::<usize>().ok()?.max(2);
    let align_tokens: Vec<&str> = parts[5].split(',').collect();
    let cell_tokens: Vec<&str> = if parts[6].is_empty() {
        Vec::new()
    } else {
        parts[6].split('|').collect()
    };

    let mut cells = Vec::with_capacity(nrows);
    let mut aligns = Vec::with_capacity(nrows);
    for r in 0..nrows {
        let mut row_cells = Vec::with_capacity(ncols);
        let mut row_aligns = Vec::with_capacity(ncols);
        for c in 0..ncols {
            let idx = r * ncols + c;
            let txt = cell_tokens
                .get(idx)
                .map(|s| unescape_python_table_cell(s))
                .unwrap_or_default();
            let a = match align_tokens.get(idx).copied().unwrap_or("L") {
                "C" => 1u8,
                "R" => 2u8,
                _ => 0u8,
            };
            row_cells.push(txt);
            row_aligns.push(a);
        }
        cells.push(row_cells);
        aligns.push(row_aligns);
    }

    Some(TableSpec {
        cols: ncols,
        cells,
        aligns,
        col_spacing_pt,
        table_mode: true,
        show_grid_border,
    })
}

fn extract_freetext_style_meta(
    dict: &lopdf::Dictionary,
    stroke_color: &Option<String>,
    fill_color: &Option<String>,
    line_width: f32,
) -> Option<FreeTextStyleMeta> {
    if let Ok(raw) = dict.get(b"TronStyle") {
        let json = decode_pdf_string_obj(raw);
        if let Ok(meta) = serde_json::from_str::<FreeTextStyleMeta>(&json) {
            return Some(meta);
        }
    }
    // Fallback heuristic for external PyMuPDF / V1.5 Python / Acrobat FreeText annotations
    let da = dict.get(b"DA").ok().map(decode_pdf_string_obj).unwrap_or_default();
    let mut font_family = "Times New Roman".to_owned();
    let mut font_size = 12.0_f32;
    let mut is_bold = false;
    let mut is_italic = false;
    let mut text_color_hex = stroke_color.clone().unwrap_or_else(|| "#D32F2F".to_owned());
    let mut align = dict
        .get(b"Q")
        .ok()
        .and_then(|o| o.as_i64().ok())
        .map(|q| q.clamp(0, 2) as u8)
        .unwrap_or(0);

    let tokens: Vec<&str> = da.split_whitespace().collect();
    for (i, tok) in tokens.iter().enumerate() {
        if *tok == "Tf" && i >= 1
            && let Ok(sz) = tokens[i - 1].parse::<f32>()
            && sz > 4.0
        {
            font_size = sz;
        }
        if *tok == "rg" && i >= 3
            && let (Ok(r), Ok(g), Ok(b)) = (
                tokens[i - 3].parse::<f32>(),
                tokens[i - 2].parse::<f32>(),
                tokens[i - 1].parse::<f32>(),
            )
        {
            text_color_hex = format!(
                "#{:02X}{:02X}{:02X}",
                (r.clamp(0.0, 1.0) * 255.0).round() as u8,
                (g.clamp(0.0, 1.0) * 255.0).round() as u8,
                (b.clamp(0.0, 1.0) * 255.0).round() as u8
            );
        }
    }

    // Parse ISO 32000 Rich Text (/RC) XML written by V1.5 Python / Acrobat / PDF-XChange
    if let Ok(rc_obj) = dict.get(b"RC") {
        let rc = decode_pdf_string_obj(rc_obj);
        let rc_low = rc.to_lowercase();
        if rc_low.contains("font-weight:bold") || rc_low.contains("font-weight: bold") {
            is_bold = true;
        }
        if rc_low.contains("font-style:italic") || rc_low.contains("font-style: italic") {
            is_italic = true;
        }
        if rc_low.contains("text-align:center") || rc_low.contains("text-align: center") {
            align = 1;
        } else if rc_low.contains("text-align:right") || rc_low.contains("text-align: right") {
            align = 2;
        }
        if let Some(pos) = rc_low.find("font-family:") {
            let rest = &rc[pos + "font-family:".len()..];
            let val = rest
                .split([';', '"'])
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('\'')
                .trim_matches('"')
                .to_lowercase();
            if val.contains("times") || val.contains("roman") {
                font_family = "Times New Roman".to_owned();
            } else if val.contains("courier") {
                font_family = "Courier New".to_owned();
            } else if val.contains("calibri") {
                font_family = "Calibri".to_owned();
            } else if val.contains("tahoma") {
                font_family = "Tahoma".to_owned();
            } else if val.contains("segoe") {
                font_family = "Segoe UI".to_owned();
            } else if !val.is_empty() {
                font_family = "Arial".to_owned();
            }
        }
        if let Some(pos) = rc_low.find("font-size:") {
            let rest = &rc_low[pos + "font-size:".len()..];
            let num_str: String = rest
                .trim_start()
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if let Ok(sz) = num_str.parse::<f32>()
                && sz > 4.0
            {
                font_size = sz;
            }
        }
        if let Some(pos) = rc_low.find("color:") {
            let rest = rc[pos + "color:".len()..].trim_start();
            if rest.starts_with('#') && rest.len() >= 7 {
                text_color_hex = rest[..7].to_uppercase();
            }
        }
    }

    let table = dict
        .get(b"TronTbl")
        .ok()
        .map(decode_pdf_string_obj)
        .and_then(|s| parse_python_tron_tbl(&s));

    let tron_border_on = dict
        .get(b"TronBorder")
        .ok()
        .map(|o| {
            o.as_i64()
                .map(|v| v != 0)
                .unwrap_or_else(|_| matches!(decode_pdf_string_obj(o).trim(), "1" | "true" | "True"))
        })
        .unwrap_or(line_width > 0.0);

    let tron_bcol = dict
        .get(b"TronBCol")
        .ok()
        .map(decode_pdf_string_obj)
        .filter(|c| c.starts_with('#') && c.len() == 7);

    let effective_border_w = if table.is_some() {
        0.0
    } else if tron_border_on {
        line_width.max(1.0)
    } else {
        0.0
    };
    let effective_border_color = if tron_border_on || table.as_ref().is_some_and(|t| t.show_grid_border) {
        tron_bcol.or_else(|| stroke_color.clone()).or_else(|| Some("#000000".to_owned()))
    } else {
        None
    };

    Some(FreeTextStyleMeta {
        font_family,
        font_size,
        is_bold,
        is_italic,
        is_underline: false,
        is_strikeout: false,
        align,
        text_color_hex,
        border_color_hex: effective_border_color,
        fill_color_hex: fill_color.clone(),
        border_width: effective_border_w,
        table,
        leader: None,
    })
}

/// Delete a specific annotation by its index in the page's `/Annots` array.
pub fn delete_annotation_by_index(
    pdf_bytes: &[u8],
    page_index: usize,
    annot_index: usize,
) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, page_index)?;
    let annots_obj = doc
        .get_dictionary(page_id)?
        .get(b"Annots")
        .context("Trang không có chú thích.")?
        .clone();

    let (arr_obj_id, mut annots_vec) = match annots_obj {
        Object::Reference(id) => (Some(id), doc.get_object(id)?.as_array()?.clone()),
        Object::Array(arr) => (None, arr),
        _ => bail!("Cấu trúc /Annots không hợp lệ."),
    };

    if annot_index >= annots_vec.len() {
        bail!("Không tìm thấy chú thích cần xóa.");
    }
    annots_vec.remove(annot_index);

    if let Some(arr_id) = arr_obj_id {
        doc.objects.insert(arr_id, Object::Array(annots_vec));
    } else if let Ok(dict) = doc.get_object_mut(page_id).and_then(Object::as_dict_mut) {
        dict.set("Annots", Object::Array(annots_vec));
    }

    save_lopdf_doc(&mut doc)
}

/// A detached, document-independent snapshot of a page annotation plus every indirect
/// object it references (appearance streams, fonts, embedded images...).
///
/// The snapshot is owned by the UI layer, so a copied object can be pasted into any open
/// document - not just the one it was copied from.
#[derive(Debug, Clone)]
pub struct AnnotationClipboard {
    pub subtype: String,
    pub ui_rect: PdfRect,
    pdf_rect: [f32; 4],
    objects: Vec<(ObjectId, Object)>,
}

impl AnnotationClipboard {
    /// Human-readable Vietnamese name for the copied object type.
    pub fn display_name(&self) -> String {
        match self.subtype.as_str() {
            "FreeText" => "Text Box".to_owned(),
            "Text" => "Sticky Note".to_owned(),
            "Square" => "Hình chữ nhật".to_owned(),
            "Circle" => "Hình Oval".to_owned(),
            "Line" => "Đường thẳng / Mũi tên".to_owned(),
            "Ink" => "Nét bút chì".to_owned(),
            "Stamp" => "Con dấu / Hình ảnh".to_owned(),
            "Highlight" => "Tô sáng".to_owned(),
            "Underline" => "Gạch chân".to_owned(),
            "StrikeOut" => "Gạch ngang".to_owned(),
            other => other.to_owned(),
        }
    }
}

fn collect_ref_ids(obj: &Object, out: &mut Vec<ObjectId>) {
    match obj {
        Object::Reference(id) => out.push(*id),
        Object::Array(arr) => arr.iter().for_each(|o| collect_ref_ids(o, out)),
        Object::Dictionary(dict) => dict.iter().for_each(|(_, o)| collect_ref_ids(o, out)),
        Object::Stream(stream) => stream.dict.iter().for_each(|(_, o)| collect_ref_ids(o, out)),
        _ => {}
    }
}

fn is_page_tree_object(obj: &Object) -> bool {
    let dict = match obj {
        Object::Dictionary(d) => d,
        Object::Stream(s) => &s.dict,
        _ => return false,
    };
    matches!(
        dict.get(b"Type").ok().and_then(|o| o.as_name_str().ok()),
        Some("Page") | Some("Pages")
    )
}

fn sanitize_copied_annot_dict(dict: &lopdf::Dictionary) -> lopdf::Dictionary {
    let mut clean = dict.clone();
    // /P would drag the whole source page (content streams, resources, ...) into the copy.
    // The other keys only make sense inside the source document.
    for key in [
        &b"P"[..],
        &b"Parent"[..],
        &b"Popup"[..],
        &b"IRT"[..],
        &b"RT"[..],
        &b"NM"[..],
    ] {
        clean.remove(key);
    }
    clean
}

/// Snapshot an annotation (and all objects it references) so it can be pasted later.
pub fn copy_annotation_object(
    pdf_bytes: &[u8],
    page_index: usize,
    annot_index: usize,
) -> Result<AnnotationClipboard> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, page_index)?;
    let root_id = ensure_indirect_annot_id(&mut doc, page_id, annot_index)?;
    let root_dict = doc.get_dictionary(root_id)?.clone();

    let subtype = root_dict
        .get(b"Subtype")
        .ok()
        .and_then(|o| o.as_name_str().ok())
        .unwrap_or("Annot")
        .to_owned();
    let pdf_rect = root_dict
        .get(b"Rect")
        .ok()
        .and_then(|o| o.as_array().ok())
        .filter(|a| a.len() == 4)
        .map(|a| {
            [
                obj_as_f32(&a[0]).unwrap_or(0.0),
                obj_as_f32(&a[1]).unwrap_or(0.0),
                obj_as_f32(&a[2]).unwrap_or(10.0),
                obj_as_f32(&a[3]).unwrap_or(10.0),
            ]
        })
        .unwrap_or([0.0, 0.0, 10.0, 10.0]);
    let ui_rect = pdf_rect_to_ui_rect(&doc, page_id, pdf_rect);

    let clean_root = sanitize_copied_annot_dict(&root_dict);
    let mut objects: Vec<(ObjectId, Object)> = Vec::new();
    let mut seen: BTreeSet<ObjectId> = BTreeSet::new();
    let mut stack = vec![root_id];
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let obj = if id == root_id {
            Object::Dictionary(clean_root.clone())
        } else {
            match doc.get_object(id) {
                Ok(o) if !is_page_tree_object(o) => o.clone(),
                // Never drag pages / the page tree into an object copy.
                _ => continue,
            }
        };
        let mut refs = Vec::new();
        collect_ref_ids(&obj, &mut refs);
        stack.extend(refs);
        objects.push((id, obj));
    }
    if let Some(pos) = objects.iter().position(|(id, _)| *id == root_id) {
        let root = objects.remove(pos);
        objects.insert(0, root);
    }
    if objects.is_empty() {
        bail!("Không thể sao chép chú thích.");
    }

    Ok(AnnotationClipboard {
        subtype,
        ui_rect,
        pdf_rect,
        objects,
    })
}

fn remap_copied_object(obj: &Object, map: &HashMap<ObjectId, ObjectId>) -> Object {
    match obj {
        Object::Reference(id) => match map.get(id) {
            Some(new_id) => Object::Reference(*new_id),
            None => Object::Null,
        },
        Object::Array(arr) => Object::Array(
            arr.iter()
                .map(|o| remap_copied_object(o, map))
                .collect(),
        ),
        Object::Dictionary(dict) => {
            let mut out = lopdf::Dictionary::new();
            for (k, v) in dict.iter() {
                out.set(k.clone(), remap_copied_object(v, map));
            }
            Object::Dictionary(out)
        }
        Object::Stream(stream) => {
            let mut new_stream = stream.clone();
            let mut dict = lopdf::Dictionary::new();
            for (k, v) in stream.dict.iter() {
                dict.set(k.clone(), remap_copied_object(v, map));
            }
            new_stream.dict = dict;
            Object::Stream(new_stream)
        }
        other => other.clone(),
    }
}

fn shift_number_array(arr: &[Object], dx: f32, dy: f32) -> Vec<Object> {
    arr.iter()
        .enumerate()
        .map(|(i, o)| {
            let v = obj_as_f32(o).unwrap_or(0.0);
            let shifted = if i % 2 == 0 { v + dx } else { v + dy };
            let uses_integer = matches!(o, Object::Integer(_));
            if uses_integer {
                (shifted.round() as i64).into()
            } else {
                shifted.into()
            }
        })
        .collect()
}

fn translate_annot_geometry(dict: &mut lopdf::Dictionary, dx: f32, dy: f32) {
    for key in [&b"L"[..], &b"CL"[..], &b"QuadPoints"[..], &b"Vertices"[..]] {
        let arr = dict
            .get(key)
            .ok()
            .and_then(|o| o.as_array().ok())
            .cloned();
        if let Some(arr) = arr {
            dict.set(key.to_vec(), Object::Array(shift_number_array(&arr, dx, dy)));
        }
    }
    let ink = dict
        .get(b"InkList")
        .ok()
        .and_then(|o| o.as_array().ok())
        .cloned();
    if let Some(ink) = ink {
        let strokes: Vec<Object> = ink
            .iter()
            .filter_map(|s| s.as_array().ok())
            .map(|s| Object::Array(shift_number_array(s, dx, dy)))
            .collect();
        dict.set("InkList", Object::Array(strokes));
    }
}

fn append_annotation_ref(
    doc: &mut Document,
    page_id: ObjectId,
    annot_id: ObjectId,
) -> Result<usize> {
    let annots_obj = doc
        .get_dictionary(page_id)?
        .get(b"Annots")
        .ok()
        .cloned();
    match annots_obj {
        Some(Object::Reference(arr_id)) => {
            let mut arr = doc.get_object(arr_id)?.as_array()?.clone();
            arr.push(Object::Reference(annot_id));
            let idx = arr.len() - 1;
            doc.objects.insert(arr_id, Object::Array(arr));
            Ok(idx)
        }
        Some(Object::Array(mut arr)) => {
            arr.push(Object::Reference(annot_id));
            let idx = arr.len() - 1;
            if let Ok(d) = doc.get_object_mut(page_id).and_then(Object::as_dict_mut) {
                d.set("Annots", Object::Array(arr));
            }
            Ok(idx)
        }
        _ => {
            if let Ok(d) = doc.get_object_mut(page_id).and_then(Object::as_dict_mut) {
                d.set("Annots", Object::Array(vec![Object::Reference(annot_id)]));
            }
            Ok(0)
        }
    }
}

/// Paste a previously copied annotation onto `target_page`.
///
/// When `target_center` is `Some`, the object is centered on that visual page point
/// (typically the mouse cursor); otherwise it is offset by `fallback_offset` from its
/// original position. Returns the new PDF bytes and the new annotation's index.
pub fn paste_annotation_object(
    pdf_bytes: &[u8],
    target_page: usize,
    target_center: Option<(f32, f32)>,
    clip: &AnnotationClipboard,
    fallback_offset: (f32, f32),
) -> Result<(Vec<u8>, usize)> {
    if clip.objects.is_empty() {
        bail!("Bộ nhớ tạm chú thích trống.");
    }
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, target_page)?;
    let (page_w, page_h, _) = lopdf_page_visual_size(&doc, page_id);

    let w = clip.ui_rect.width().max(4.0);
    let h = clip.ui_rect.height().max(4.0);
    let (cx, cy) = match target_center {
        Some((x, y)) => (x, y),
        None => (
            clip.ui_rect.x0 + w * 0.5 + fallback_offset.0,
            clip.ui_rect.y0 + h * 0.5 + fallback_offset.1,
        ),
    };
    let nx0 = (cx - w * 0.5).clamp(0.0, (page_w - w).max(0.0));
    let ny0 = (cy - h * 0.5).clamp(0.0, (page_h - h).max(0.0));
    let new_ui = PdfRect::new(nx0, ny0, nx0 + w, ny0 + h);
    let new_pdf = ui_rect_to_pdf_rect(&doc, page_id, new_ui);
    let dx = new_pdf[0] - clip.pdf_rect[0];
    let dy = new_pdf[1] - clip.pdf_rect[1];

    let root_old = clip.objects[0].0;
    let mut next_id = doc.max_id;
    let mut id_map: HashMap<ObjectId, ObjectId> = HashMap::with_capacity(clip.objects.len());
    for (old, _) in &clip.objects {
        next_id += 1;
        id_map.insert(*old, (next_id, 0));
    }
    let root_new = *id_map.get(&root_old).context("Chú thích cần dán không hợp lệ.")?;

    for (old, obj) in &clip.objects {
        let new_id = *id_map.get(old).context("Chú thích cần dán không hợp lệ.")?;
        let mut new_obj = remap_copied_object(obj, &id_map);
        if *old == root_old
            && let Object::Dictionary(dict) = &mut new_obj
        {
            dict.set(
                "Rect",
                vec![
                    new_pdf[0].into(),
                    new_pdf[1].into(),
                    new_pdf[2].into(),
                    new_pdf[3].into(),
                ],
            );
            translate_annot_geometry(dict, dx, dy);
            if let Ok(raw_style) = dict.get(b"TronStyle") {
                let json = decode_pdf_string_obj(raw_style);
                if let Ok(mut meta) = serde_json::from_str::<FreeTextStyleMeta>(&json)
                    && let Some(ref mut ldr) = meta.leader
                {
                    let dux = new_ui.x0 - clip.ui_rect.x0;
                    let duy = new_ui.y0 - clip.ui_rect.y0;
                    ldr.tip = (ldr.tip.0 + dux, ldr.tip.1 + duy);
                    ldr.knee = (ldr.knee.0 + dux, ldr.knee.1 + duy);
                    ldr.end = (ldr.end.0 + dux, ldr.end.1 + duy);
                    if let Ok(new_json) = serde_json::to_string(&meta) {
                        dict.set("TronStyle", Object::string_literal(new_json));
                    }
                }
            }
            dict.set("P", Object::Reference(page_id));
            let nm = format!("tron-copy-{}", uuid::Uuid::new_v4().simple());
            dict.set("NM", Object::String(nm.into_bytes(), StringFormat::Literal));
        }
        doc.objects.insert(new_id, new_obj);
    }
    doc.max_id = next_id;

    let annot_index = append_annotation_ref(&mut doc, page_id, root_new)?;
    let bytes = save_lopdf_doc(&mut doc)?;
    Ok((bytes, annot_index))
}

fn remap_coord(v: f32, old_min: f32, old_span: f32, new_min: f32, new_span: f32) -> f32 {
    if old_span.abs() < 0.001 {
        new_min + (v - old_min)
    } else {
        new_min + ((v - old_min) / old_span) * new_span
    }
}

fn rebuild_geometric_appearance(
    doc: &mut Document,
    annot_id: ObjectId,
) -> Result<()> {
    let dict = doc.get_dictionary(annot_id)?.clone();
    let subtype = dict
        .get(b"Subtype")
        .ok()
        .and_then(|o| o.as_name_str().ok())
        .unwrap_or("");

    if !matches!(
        subtype,
        "Square" | "Circle" | "Line" | "Ink" | "Highlight" | "Underline" | "StrikeOut"
    ) {
        return Ok(());
    }

    let rect_arr = dict
        .get(b"Rect")
        .and_then(|o| doc.dereference(o))
        .and_then(|(_, o)| o.as_array())?;
    if rect_arr.len() != 4 {
        return Ok(());
    }
    let pdf_rect = [
        obj_as_f32(&rect_arr[0]).unwrap_or(0.0),
        obj_as_f32(&rect_arr[1]).unwrap_or(0.0),
        obj_as_f32(&rect_arr[2]).unwrap_or(10.0),
        obj_as_f32(&rect_arr[3]).unwrap_or(10.0),
    ];
    let box_w = (pdf_rect[2] - pdf_rect[0]).max(1.0);
    let box_h = (pdf_rect[3] - pdf_rect[1]).max(1.0);

    let default_color = if subtype == "Highlight" {
        "#FFFF00"
    } else {
        "#D32F2F"
    };
    let stroke_hex = dict
        .get(b"C")
        .ok()
        .and_then(|o| doc.dereference(o).ok())
        .and_then(|(_, o)| pdf_color_array_to_hex(o))
        .unwrap_or_else(|| default_color.to_owned());
    let (sr, sg, sb) = hex_to_rgb_f(&stroke_hex);

    let fill_hex = dict
        .get(b"IC")
        .ok()
        .and_then(|o| doc.dereference(o).ok())
        .and_then(|(_, o)| pdf_color_array_to_hex(o));
    let has_fill = fill_hex.is_some();
    let (fr, fg, fb) = fill_hex.as_deref().map(hex_to_rgb_f).unwrap_or((1.0, 1.0, 1.0));

    let default_lw = if matches!(subtype, "Underline" | "StrikeOut") {
        1.2
    } else {
        2.0
    };
    let lw = dict
        .get(b"BS")
        .ok()
        .and_then(|o| doc.dereference(o).ok())
        .and_then(|(_, o)| o.as_dict().ok())
        .and_then(|bs| bs.get(b"W").ok())
        .and_then(obj_as_f32)
        .unwrap_or(default_lw)
        .max(0.5);

    if matches!(subtype, "Highlight" | "Underline" | "StrikeOut") {
        let mut quad_rects: Vec<[f32; 4]> = Vec::new();
        if let Ok(qp_arr) = dict
            .get(b"QuadPoints")
            .and_then(|o| doc.dereference(o))
            .and_then(|(_, o)| o.as_array())
        {
            for chunk in qp_arr.chunks_exact(8) {
                let xs = [
                    obj_as_f32(&chunk[0]).unwrap_or(pdf_rect[0]),
                    obj_as_f32(&chunk[2]).unwrap_or(pdf_rect[0]),
                    obj_as_f32(&chunk[4]).unwrap_or(pdf_rect[0]),
                    obj_as_f32(&chunk[6]).unwrap_or(pdf_rect[0]),
                ];
                let ys = [
                    obj_as_f32(&chunk[1]).unwrap_or(pdf_rect[1]),
                    obj_as_f32(&chunk[3]).unwrap_or(pdf_rect[1]),
                    obj_as_f32(&chunk[5]).unwrap_or(pdf_rect[1]),
                    obj_as_f32(&chunk[7]).unwrap_or(pdf_rect[1]),
                ];
                let qx0 = xs.into_iter().fold(f32::MAX, f32::min);
                let qy0 = ys.into_iter().fold(f32::MAX, f32::min);
                let qx1 = xs.into_iter().fold(f32::MIN, f32::max);
                let qy1 = ys.into_iter().fold(f32::MIN, f32::max);
                if qx1 > qx0 && qy1 > qy0 {
                    quad_rects.push([qx0, qy0, qx1, qy1]);
                }
            }
        }
        if quad_rects.is_empty() {
            quad_rects.push(pdf_rect);
        }
        let opacity = if subtype == "Highlight" {
            dict.get(b"CA")
                .ok()
                .and_then(obj_as_f32)
                .filter(|&v| (0.05..0.99).contains(&v))
                .unwrap_or(0.38)
        } else {
            1.0
        };
        let ap_stream_id = build_markup_appearance_stream(
            doc,
            subtype,
            pdf_rect,
            &quad_rects,
            (sr, sg, sb),
            lw,
            opacity,
        );
        if let Ok(d) = doc.get_object_mut(annot_id).and_then(Object::as_dict_mut) {
            d.set("AP", dictionary! { "N" => ap_stream_id });
        }
        return Ok(());
    }

    let ap_body = match subtype {
        "Square" => {
            let inset = (lw * 0.5).min(box_w * 0.4).min(box_h * 0.4);
            let w = (box_w - inset * 2.0).max(0.5);
            let h = (box_h - inset * 2.0).max(0.5);
            if has_fill {
                format!("q {lw:.2} w {sr:.4} {sg:.4} {sb:.4} RG {fr:.4} {fg:.4} {fb:.4} rg {inset:.2} {inset:.2} {w:.2} {h:.2} re B Q\n")
            } else {
                format!("q {lw:.2} w {sr:.4} {sg:.4} {sb:.4} RG {inset:.2} {inset:.2} {w:.2} {h:.2} re S Q\n")
            }
        }
        "Circle" => {
            let inset = (lw * 0.5).min(box_w * 0.4).min(box_h * 0.4);
            let rx = ((box_w - inset * 2.0).max(1.0)) * 0.5;
            let ry = ((box_h - inset * 2.0).max(1.0)) * 0.5;
            let cx = inset + rx;
            let cy = inset + ry;
            let k = 0.552_284_8_f32;
            let ox = rx * k;
            let oy = ry * k;
            let op = if has_fill { "B" } else { "S" };
            let fill_cmd = if has_fill {
                format!("{fr:.4} {fg:.4} {fb:.4} rg ")
            } else {
                String::new()
            };
            format!(
                "q {lw:.2} w {sr:.4} {sg:.4} {sb:.4} RG {fill_cmd}\
                 {:.2} {:.2} m \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c \
                 {:.2} {:.2} {:.2} {:.2} {:.2} {:.2} c h {op} Q\n",
                cx + rx, cy,
                cx + rx, cy + oy, cx + ox, cy + ry, cx, cy + ry,
                cx - ox, cy + ry, cx - rx, cy + oy, cx - rx, cy,
                cx - rx, cy - oy, cx - ox, cy - ry, cx, cy - ry,
                cx + ox, cy - ry, cx + rx, cy - oy, cx + rx, cy,
            )
        }
        "Line" => {
            let Some(l_arr) = dict.get(b"L").ok().and_then(|o| o.as_array().ok()) else {
                return Ok(());
            };
            if l_arr.len() != 4 {
                return Ok(());
            }
            let lx0 = obj_as_f32(&l_arr[0]).unwrap_or(pdf_rect[0]) - pdf_rect[0];
            let ly0 = obj_as_f32(&l_arr[1]).unwrap_or(pdf_rect[1]) - pdf_rect[1];
            let lx1 = obj_as_f32(&l_arr[2]).unwrap_or(pdf_rect[2]) - pdf_rect[0];
            let ly1 = obj_as_f32(&l_arr[3]).unwrap_or(pdf_rect[3]) - pdf_rect[1];

            let has_arrow = dict
                .get(b"LE")
                .ok()
                .and_then(|o| o.as_array().ok())
                .is_some_and(|arr| {
                    arr.iter().any(|item| {
                        item.as_name_str()
                            .is_ok_and(|n| n != "None" && !n.is_empty())
                    })
                });
            let mut ap = format!(
                "q {lw:.2} w 1 J {sr:.4} {sg:.4} {sb:.4} RG {lx0:.2} {ly0:.2} m {lx1:.2} {ly1:.2} l S\n"
            );
            if has_arrow {
                let dx = lx1 - lx0;
                let dy = ly1 - ly0;
                let dist = (dx * dx + dy * dy).sqrt().max(0.001);
                let ux = dx / dist;
                let uy = dy / dist;
                let head_len = (lw * 5.0).clamp(8.0, 22.0);
                let head_w = head_len * 0.45;
                let bx = lx1 - ux * head_len;
                let by = ly1 - uy * head_len;
                let p_left = (bx - uy * head_w, by + ux * head_w);
                let p_right = (bx + uy * head_w, by - ux * head_w);
                ap.push_str(&format!(
                    "{sr:.4} {sg:.4} {sb:.4} rg {lx1:.2} {ly1:.2} m {:.2} {:.2} l {:.2} {:.2} l h f\n",
                    p_left.0, p_left.1, p_right.0, p_right.1
                ));
            }
            ap.push_str("Q\n");
            ap
        }
        "Ink" => {
            let Some(lists) = dict.get(b"InkList").ok().and_then(|o| o.as_array().ok()) else {
                return Ok(());
            };
            let mut ap = format!("q {lw:.2} w 1 J 1 j {sr:.4} {sg:.4} {sb:.4} RG ");
            for stroke in lists {
                if let Ok(coords) = stroke.as_array() {
                    for (i, pair) in coords.chunks_exact(2).enumerate() {
                        let lx = obj_as_f32(&pair[0]).unwrap_or(pdf_rect[0]) - pdf_rect[0];
                        let ly = obj_as_f32(&pair[1]).unwrap_or(pdf_rect[1]) - pdf_rect[1];
                        if i == 0 {
                            ap.push_str(&format!("{lx:.2} {ly:.2} m "));
                        } else {
                            ap.push_str(&format!("{lx:.2} {ly:.2} l "));
                        }
                    }
                    ap.push_str("S ");
                }
            }
            ap.push_str("Q\n");
            ap
        }
        _ => return Ok(()),
    };

    let ap_stream_id = doc.add_object(Stream::new(
        dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "FormType" => 1_i64,
            "BBox" => vec![0.into(), 0.into(), box_w.into(), box_h.into()],
        },
        ap_body.into_bytes(),
    ));

    if let Ok(d) = doc.get_object_mut(annot_id).and_then(Object::as_dict_mut) {
        d.set("AP", dictionary! { "N" => ap_stream_id });
    }
    Ok(())
}

/// Resolve the annotation dictionary ObjectId (promoting inline annotation dicts to indirect objects).
fn ensure_indirect_annot_id(
    doc: &mut Document,
    page_id: ObjectId,
    annot_index: usize,
) -> Result<ObjectId> {
    let annots_obj = doc
        .get_dictionary(page_id)?
        .get(b"Annots")
        .context("Trang không có chú thích.")?
        .clone();

    let (arr_obj_id, mut annots_vec) = match annots_obj {
        Object::Reference(id) => (Some(id), doc.get_object(id)?.as_array()?.clone()),
        Object::Array(arr) => (None, arr),
        _ => bail!("Cấu trúc /Annots không hợp lệ."),
    };

    if annot_index >= annots_vec.len() {
        bail!("Chỉ mục chú thích không hợp lệ.");
    }

    match &annots_vec[annot_index] {
        Object::Reference(id) => Ok(*id),
        Object::Dictionary(d) => {
            let new_id = doc.add_object(d.clone());
            annots_vec[annot_index] = Object::Reference(new_id);
            if let Some(arr_id) = arr_obj_id {
                doc.objects.insert(arr_id, Object::Array(annots_vec));
            } else if let Ok(pdict) = doc.get_object_mut(page_id).and_then(Object::as_dict_mut) {
                pdict.set("Annots", Object::Array(annots_vec));
            }
            Ok(new_id)
        }
        _ => bail!("Chú thích không phải đối tượng từ điển."),
    }
}

/// Move or resize an annotation on `page_index` to `new_ui_rect`, updating `/Rect`,
/// `/L`, `/InkList`, `/QuadPoints`, and keeping or regenerating `/AP /N` cleanly.
pub fn transform_annotation_rect(
    pdf_bytes: &[u8],
    page_index: usize,
    annot_index: usize,
    new_ui_rect: PdfRect,
) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, page_index)?;
    let annot_id = ensure_indirect_annot_id(&mut doc, page_id, annot_index)?;

    let new_pdf_rect = ui_rect_to_pdf_rect(&doc, page_id, new_ui_rect);
    let old_dict = doc.get_dictionary(annot_id)?.clone();

    let old_pdf_rect = old_dict
        .get(b"Rect")
        .ok()
        .and_then(|o| o.as_array().ok())
        .filter(|a| a.len() == 4)
        .map(|a| {
            [
                obj_as_f32(&a[0]).unwrap_or(0.0),
                obj_as_f32(&a[1]).unwrap_or(0.0),
                obj_as_f32(&a[2]).unwrap_or(10.0),
                obj_as_f32(&a[3]).unwrap_or(10.0),
            ]
        })
        .unwrap_or(new_pdf_rect);

    let old_w = old_pdf_rect[2] - old_pdf_rect[0];
    let old_h = old_pdf_rect[3] - old_pdf_rect[1];
    let new_w = (new_pdf_rect[2] - new_pdf_rect[0]).max(1.0);
    let new_h = (new_pdf_rect[3] - new_pdf_rect[1]).max(1.0);
    let is_pure_move = (old_w - new_w).abs() < 0.5 && (old_h - new_h).abs() < 0.5;

    let map_x = |x: f32| remap_coord(x, old_pdf_rect[0], old_w, new_pdf_rect[0], new_w);
    let map_y = |y: f32| remap_coord(y, old_pdf_rect[1], old_h, new_pdf_rect[1], new_h);

    // Update /L (Line / Arrow endpoints)
    let new_l = old_dict
        .get(b"L")
        .ok()
        .and_then(|o| o.as_array().ok())
        .filter(|a| a.len() == 4)
        .map(|a| {
            vec![
                map_x(obj_as_f32(&a[0]).unwrap_or(old_pdf_rect[0])).into(),
                map_y(obj_as_f32(&a[1]).unwrap_or(old_pdf_rect[1])).into(),
                map_x(obj_as_f32(&a[2]).unwrap_or(old_pdf_rect[2])).into(),
                map_y(obj_as_f32(&a[3]).unwrap_or(old_pdf_rect[3])).into(),
            ]
        });

    // Update /InkList (Pencil strokes)
    let new_ink = old_dict
        .get(b"InkList")
        .ok()
        .and_then(|o| o.as_array().ok())
        .map(|lists| {
            lists
                .iter()
                .filter_map(|s| s.as_array().ok())
                .map(|coords| {
                    let mut mapped = Vec::with_capacity(coords.len());
                    for pair in coords.chunks_exact(2) {
                        mapped.push(map_x(obj_as_f32(&pair[0]).unwrap_or(0.0)).into());
                        mapped.push(map_y(obj_as_f32(&pair[1]).unwrap_or(0.0)).into());
                    }
                    Object::Array(mapped)
                })
                .collect::<Vec<Object>>()
        });

    // Update /QuadPoints (Highlight / Underline / StrikeOut)
    let new_quads = old_dict
        .get(b"QuadPoints")
        .ok()
        .and_then(|o| o.as_array().ok())
        .map(|coords| {
            let mut mapped = Vec::with_capacity(coords.len());
            for pair in coords.chunks_exact(2) {
                mapped.push(map_x(obj_as_f32(&pair[0]).unwrap_or(0.0)).into());
                mapped.push(map_y(obj_as_f32(&pair[1]).unwrap_or(0.0)).into());
            }
            mapped
        });

    // Update /Vertices (Polygon / PolyLine)
    let new_verts = old_dict
        .get(b"Vertices")
        .ok()
        .and_then(|o| o.as_array().ok())
        .map(|coords| {
            let mut mapped = Vec::with_capacity(coords.len());
            for pair in coords.chunks_exact(2) {
                mapped.push(map_x(obj_as_f32(&pair[0]).unwrap_or(0.0)).into());
                mapped.push(map_y(obj_as_f32(&pair[1]).unwrap_or(0.0)).into());
            }
            mapped
        });

    if let Ok(d) = doc.get_object_mut(annot_id).and_then(Object::as_dict_mut) {
        d.set(
            "Rect",
            vec![
                new_pdf_rect[0].into(),
                new_pdf_rect[1].into(),
                new_pdf_rect[2].into(),
                new_pdf_rect[3].into(),
            ],
        );
        if let Some(l) = new_l {
            d.set("L", Object::Array(l));
        }
        if let Some(ink) = new_ink {
            d.set("InkList", Object::Array(ink));
        }
        if let Some(q) = new_quads {
            d.set("QuadPoints", Object::Array(q));
        }
        if let Some(v) = new_verts {
            d.set("Vertices", Object::Array(v));
        }
    }

    // If resized (or for geometric shapes where we want crisp uniform stroke width), rebuild /AP /N.
    // For pure moves, existing /AP /N already maps its /BBox onto the shifted /Rect (preserving
    // 100% of external PyMuPDF/Acrobat/FreeText/Image artwork!), UNLESS the annotation has no /AP
    // or its /AP /N uses absolute page-space BBox (like PyMuPDF's Square/Line/Ink appearances!).
    let ap_uses_page_coords = (|| -> Option<bool> {
        let ap_dict = old_dict
            .get(b"AP")
            .ok()
            .and_then(|o| doc.dereference(o).ok())
            .and_then(|(_, o)| o.as_dict().ok())?;
        let n_ref = ap_dict.get(b"N").ok()?;
        let (_, Object::Stream(stream)) = doc.dereference(n_ref).ok()? else {
            return None;
        };
        let bbox = stream.dict.get(b"BBox").ok()?.as_array().ok()?;
        if bbox.len() == 4 {
            let bx0 = obj_as_f32(&bbox[0])?;
            let by0 = obj_as_f32(&bbox[1])?;
            // If BBox origin is non-zero and close to old_pdf_rect origin, PyMuPDF drew in page coords!
            Some((bx0 - old_pdf_rect[0]).abs() < 20.0 && (by0 - old_pdf_rect[1]).abs() < 20.0 && (bx0.abs() > 1.0 || by0.abs() > 1.0))
        } else {
            Some(false)
        }
    })()
    .unwrap_or(false);

    let is_callout = old_dict
        .get(b"IT")
        .ok()
        .and_then(|o| o.as_name_str().ok())
        == Some("FreeTextCallout");

    if !is_pure_move || ap_uses_page_coords || is_callout {
        let subtype = old_dict
            .get(b"Subtype")
            .ok()
            .and_then(|o| o.as_name_str().ok())
            .unwrap_or("");
        if subtype == "FreeText" {
            let old_ui_rect = pdf_rect_to_ui_rect(&doc, page_id, old_pdf_rect);
            let stroke_c = old_dict.get(b"C").ok().and_then(pdf_color_array_to_hex);
            let fill_c = old_dict.get(b"IC").ok().and_then(pdf_color_array_to_hex);
            let lw = old_dict
                .get(b"BS")
                .ok()
                .and_then(|o| doc.dereference(o).ok())
                .and_then(|(_, o)| o.as_dict().ok())
                .and_then(|bs| bs.get(b"W").ok())
                .and_then(obj_as_f32)
                .unwrap_or(0.0);
            if let Some(mut meta) = extract_freetext_style_meta(&old_dict, &stroke_c, &fill_c, lw) {
                if let Some(ref mut ldr) = meta.leader {
                    let map_ux = |x: f32| {
                        remap_coord(
                            x,
                            old_ui_rect.x0,
                            old_ui_rect.width(),
                            new_ui_rect.x0,
                            new_ui_rect.width(),
                        )
                    };
                    let map_uy = |y: f32| {
                        remap_coord(
                            y,
                            old_ui_rect.y0,
                            old_ui_rect.height(),
                            new_ui_rect.y0,
                            new_ui_rect.height(),
                        )
                    };
                    ldr.tip = (map_ux(ldr.tip.0), map_uy(ldr.tip.1));
                    ldr.knee = (map_ux(ldr.knee.0), map_uy(ldr.knee.1));
                    ldr.end = (map_ux(ldr.end.0), map_uy(ldr.end.1));
                }
                let text = old_dict
                    .get(b"Contents")
                    .ok()
                    .map(decode_pdf_string_obj)
                    .unwrap_or_default();
                let has_leader = meta.leader.is_some();
                let spec = FreeTextSpec {
                    rect: new_ui_rect,
                    text,
                    font_family: meta.font_family,
                    font_size: meta.font_size,
                    is_bold: meta.is_bold,
                    is_italic: meta.is_italic,
                    is_underline: meta.is_underline,
                    is_strikeout: meta.is_strikeout,
                    align: meta.align,
                    text_color_hex: meta.text_color_hex,
                    border_color_hex: meta.border_color_hex,
                    fill_color_hex: meta.fill_color_hex,
                    border_width: meta.border_width,
                    table: meta.table,
                    leader: meta.leader,
                };
                if let Ok(rebuilt) = build_freetext_dict(&mut doc, page_id, &spec, has_leader) {
                    doc.objects.insert(annot_id, Object::Dictionary(rebuilt));
                }
            }
        } else {
            let _ = rebuild_geometric_appearance(&mut doc, annot_id);
        }
    }

    save_lopdf_doc(&mut doc)
}

/// Update stroke color, fill color, line width, and/or text contents of an annotation.
pub fn update_annotation_properties(
    pdf_bytes: &[u8],
    page_index: usize,
    annot_index: usize,
    stroke_hex: Option<&str>,
    fill_hex: Option<&str>,
    line_width: Option<f32>,
    contents: Option<&str>,
) -> Result<Vec<u8>> {
    let mut doc = load_lopdf_resilient(pdf_bytes)?;
    let page_id = get_page_id(&doc, page_index)?;
    let annot_id = ensure_indirect_annot_id(&mut doc, page_id, annot_index)?;

    let old_dict = doc.get_dictionary(annot_id)?.clone();
    let subtype = old_dict
        .get(b"Subtype")
        .ok()
        .and_then(|o| o.as_name_str().ok())
        .unwrap_or("");

    if subtype == "FreeText" {
        let rect_arr = old_dict.get(b"Rect").ok().and_then(|o| o.as_array().ok());
        let ui_rect = if let Some(a) = rect_arr
            && a.len() == 4
        {
            pdf_rect_to_ui_rect(
                &doc,
                page_id,
                [
                    obj_as_f32(&a[0]).unwrap_or(0.0),
                    obj_as_f32(&a[1]).unwrap_or(0.0),
                    obj_as_f32(&a[2]).unwrap_or(120.0),
                    obj_as_f32(&a[3]).unwrap_or(40.0),
                ],
            )
        } else {
            PdfRect::new(50.0, 50.0, 200.0, 90.0)
        };
        let stroke_c = old_dict.get(b"C").ok().and_then(pdf_color_array_to_hex);
        let fill_c = old_dict.get(b"IC").ok().and_then(pdf_color_array_to_hex);
        let old_lw = old_dict
            .get(b"BS")
            .ok()
            .and_then(|o| doc.dereference(o).ok())
            .and_then(|(_, o)| o.as_dict().ok())
            .and_then(|bs| bs.get(b"W").ok())
            .and_then(obj_as_f32)
            .unwrap_or(0.0);
        if let Some(mut meta) = extract_freetext_style_meta(&old_dict, &stroke_c, &fill_c, old_lw) {
            if let Some(ref mut ldr) = meta.leader {
                if let Some(lw) = line_width {
                    ldr.line_width = lw.max(0.5);
                }
                if let Some(sh) = stroke_hex
                    && !sh.is_empty()
                    && !sh.eq_ignore_ascii_case("transparent")
                {
                    meta.text_color_hex = sh.to_owned();
                }
            } else {
                if let Some(lw) = line_width {
                    meta.border_width = lw.max(0.0);
                    if meta.border_width <= 0.0 {
                        meta.border_color_hex = None;
                        if let Some(ref mut tbl) = meta.table
                            && tbl.table_mode
                        {
                            tbl.show_grid_border = false;
                        }
                    } else {
                        if let Some(ref mut tbl) = meta.table
                            && tbl.table_mode
                        {
                            tbl.show_grid_border = true;
                            meta.border_width = 0.0;
                        }
                        if meta.border_color_hex.is_none() {
                            meta.border_color_hex = Some(
                                stroke_hex
                                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("transparent"))
                                    .unwrap_or("#000000")
                                    .to_owned(),
                            );
                        }
                    }
                }
                if let Some(sh) = stroke_hex {
                    if sh.is_empty() || sh.eq_ignore_ascii_case("transparent") {
                        meta.border_color_hex = None;
                        meta.border_width = 0.0;
                        if let Some(ref mut tbl) = meta.table
                            && tbl.table_mode
                        {
                            tbl.show_grid_border = false;
                        }
                    } else if meta.border_width > 0.0
                        || meta.border_color_hex.is_some()
                        || meta.table.as_ref().is_some_and(|t| t.table_mode && t.show_grid_border)
                    {
                        meta.border_color_hex = Some(sh.to_owned());
                    } else {
                        meta.text_color_hex = sh.to_owned();
                    }
                }
            }
            if let Some(fh) = fill_hex {
                meta.fill_color_hex = if fh.is_empty() || fh.eq_ignore_ascii_case("transparent") {
                    None
                } else {
                    Some(fh.to_owned())
                };
            }
            let text = contents
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| {
                    old_dict
                        .get(b"Contents")
                        .ok()
                        .map(decode_pdf_string_obj)
                        .unwrap_or_default()
                });
            let has_leader = meta.leader.is_some();
            let spec = FreeTextSpec {
                rect: ui_rect,
                text,
                font_family: meta.font_family,
                font_size: meta.font_size,
                is_bold: meta.is_bold,
                is_italic: meta.is_italic,
                is_underline: meta.is_underline,
                is_strikeout: meta.is_strikeout,
                align: meta.align,
                text_color_hex: meta.text_color_hex,
                border_color_hex: meta.border_color_hex,
                fill_color_hex: meta.fill_color_hex,
                border_width: meta.border_width,
                table: meta.table,
                leader: meta.leader,
            };
            let rebuilt = build_freetext_dict(&mut doc, page_id, &spec, has_leader)?;
            doc.objects.insert(annot_id, Object::Dictionary(rebuilt));
            return save_lopdf_doc(&mut doc);
        }
    }

    if let Ok(d) = doc.get_object_mut(annot_id).and_then(Object::as_dict_mut) {
        if let Some(sh) = stroke_hex
            && !sh.is_empty()
            && !sh.eq_ignore_ascii_case("transparent")
        {
            let (r, g, b) = hex_to_rgb_f(sh);
            d.set("C", vec![r.into(), g.into(), b.into()]);
        }
        if let Some(fh) = fill_hex {
            if fh.is_empty() || fh.eq_ignore_ascii_case("transparent") {
                d.remove(b"IC");
            } else {
                let (r, g, b) = hex_to_rgb_f(fh);
                d.set("IC", vec![r.into(), g.into(), b.into()]);
            }
        }
        if let Some(lw) = line_width
            && !matches!(subtype, "Highlight" | "Text")
        {
            d.set("BS", dictionary! { "W" => lw.max(0.5) });
        }
        if let Some(txt) = contents {
            d.set("Contents", encode_pdf_utf16_string(txt));
        }
    }

    let _ = rebuild_geometric_appearance(&mut doc, annot_id);
    save_lopdf_doc(&mut doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_pdf_page_ops_roundtrip() {
        let pdf = create_empty_a4_pdf();
        let meta = get_document_metadata(&pdf).unwrap();
        assert_eq!(meta.page_count, 1);

        let pdf3 = insert_empty_pages(&pdf, 595.28, 841.89, 2, 1).unwrap();
        assert_eq!(get_document_metadata(&pdf3).unwrap().page_count, 3);

        let rot = rotate_pages(&pdf3, &[0, 2], 90).unwrap();
        let doc = load_lopdf_resilient(&rot).unwrap();
        let pages = doc.get_pages();
        assert_eq!(lopdf_page_box_and_rotation(&doc, pages[&1]).1, 90);
        assert_eq!(lopdf_page_box_and_rotation(&doc, pages[&2]).1, 0);
        assert_eq!(lopdf_page_box_and_rotation(&doc, pages[&3]).1, 90);

        let cropped = crop_pages(&rot, &[1], 20.0, 20.0, 15.0, 15.0).unwrap();
        let doc2 = load_lopdf_resilient(&cropped).unwrap();
        let (box2, _) = lopdf_page_box_and_rotation(&doc2, doc2.get_pages()[&2]);
        assert!((box2[0] - 15.0).abs() < 0.1);

        let extracted = extract_pages(&cropped, &[0, 2]).unwrap();
        assert_eq!(get_document_metadata(&extracted).unwrap().page_count, 2);

        let deleted = delete_pages(&cropped, &[1]).unwrap();
        assert_eq!(get_document_metadata(&deleted).unwrap().page_count, 2);
    }

    #[test]
    fn freetext_and_annotations_roundtrip() {
        let pdf = create_empty_a4_pdf();
        let spec = FreeTextSpec {
            rect: PdfRect::new(50.0, 50.0, 260.0, 90.0),
            text: "Thử gõ tiếng Việt có dấu 100%".to_owned(),
            font_family: "Times New Roman".to_owned(),
            font_size: 14.0,
            is_bold: true,
            is_italic: false,
            is_underline: true,
            is_strikeout: false,
            align: 0,
            text_color_hex: "#D32F2F".to_owned(),
            border_color_hex: None,
            fill_color_hex: None,
            border_width: 0.0,
            table: None,
            leader: None,
        };
        let with_text = add_freetext_annotation(&pdf, 0, &spec).unwrap();
        let with_note = add_sticky_note(&with_text, 0, (120.0, 200.0), "Ghi chú tiếng Việt", "#FFEB3B").unwrap();
        let with_hl = add_markup_annotation(
            &with_note,
            0,
            MarkupKind::Highlight,
            &[PdfRect::new(50.0, 50.0, 200.0, 70.0)],
            "#FFFF00",
            2.0,
        )
        .unwrap();
        let erased = erase_annotation_at(&with_hl, 0, 125.0, 205.0).unwrap();
        assert!(erased.is_some());

        // If pdfium.dll is present, verify end-to-end rendering of the Vietnamese FreeText page
        if is_pdfium_available().is_ok() {
            let rendered = render_page_rgba(&with_text, 0, 300, 424).unwrap();
            assert_eq!(rendered.width, 300);
            assert_eq!(rendered.height, 424);
            assert_eq!(rendered.rgba.len(), 300 * 424 * 4);
            // Confirm non-white pixels were rendered (the red Vietnamese FreeText!)
            let non_white = rendered
                .rgba
                .chunks_exact(4)
                .filter(|px| px[0] < 250 || px[1] < 250 || px[2] < 250)
                .count();
            assert!(non_white > 50, "expected rendered Vietnamese text pixels, got {non_white}");
        }
    }

    #[test]
    fn move_resize_and_update_drawn_annotations() {
        let pdf = create_empty_a4_pdf();
        // Draw a red rectangle at top-left (50..180, 50..120)
        let rect_spec = ShapeAnnotSpec {
            kind: ShapeKind::Rect {
                rect: PdfRect::new(50.0, 50.0, 180.0, 120.0),
            },
            stroke_color_hex: "#D32F2F".to_owned(),
            fill_color_hex: None,
            line_width: 3.0,
        };
        let pdf1 = add_shape_annotation(&pdf, 0, &rect_spec).unwrap();
        // Draw an arrow
        let arrow_spec = ShapeAnnotSpec {
            kind: ShapeKind::Line {
                start: (40.0, 200.0),
                end: (200.0, 220.0),
                arrow: true,
            },
            stroke_color_hex: "#D32F2F".to_owned(),
            fill_color_hex: None,
            line_width: 2.5,
        };
        let pdf2 = add_shape_annotation(&pdf1, 0, &arrow_spec).unwrap();

        let annots = list_page_annotations(&pdf2, 0);
        assert_eq!(annots.len(), 2);
        assert_eq!(annots[0].subtype, "Square");
        assert_eq!(annots[1].subtype, "Line");

        // Move and resize the rectangle to (250..420, 400..520)
        let target_rect = PdfRect::new(250.0, 400.0, 420.0, 520.0);
        let moved_pdf = transform_annotation_rect(&pdf2, 0, annots[0].annot_index, target_rect).unwrap();
        let after_move = list_page_annotations(&moved_pdf, 0);
        assert!((after_move[0].ui_rect.x0 - 250.0).abs() < 1.0);
        assert!((after_move[0].ui_rect.y0 - 400.0).abs() < 1.0);
        assert!((after_move[0].ui_rect.x1 - 420.0).abs() < 1.0);
        assert!((after_move[0].ui_rect.y1 - 520.0).abs() < 1.0);

        // Update stroke color to blue & line width to 5pt
        let styled_pdf = update_annotation_properties(
            &moved_pdf,
            0,
            annots[0].annot_index,
            Some("#1565C0"),
            None,
            Some(5.0),
            Some("Updated note"),
        )
        .unwrap();
        let after_style = list_page_annotations(&styled_pdf, 0);
        assert_eq!(after_style[0].stroke_color.as_deref(), Some("#1565C0"));
        assert!((after_style[0].line_width - 5.0).abs() < 0.01);
        assert_eq!(after_style[0].contents, "Updated note");

        // Verify PDFium actually renders pixels inside the NEW moved rect region!
        if is_pdfium_available().is_ok() {
            let rendered = render_page_rgba(&styled_pdf, 0, 595, 842).unwrap();
            let mut blue_pixels_in_new_box = 0usize;
            for y in 395..525 {
                for x in 245..425 {
                    let off = (y * rendered.width + x) * 4;
                    if off + 3 < rendered.rgba.len() {
                        let r = rendered.rgba[off];
                        let b = rendered.rgba[off + 2];
                        if b > 140 && r < 80 {
                            blue_pixels_in_new_box += 1;
                        }
                    }
                }
            }
            assert!(
                blue_pixels_in_new_box > 100,
                "expected moved & recolored blue rectangle pixels, found {blue_pixels_in_new_box}"
            );
        }

        // Delete the arrow annotation
        let after_del_pdf = delete_annotation_by_index(&styled_pdf, 0, 1).unwrap();
        assert_eq!(list_page_annotations(&after_del_pdf, 0).len(), 1);
    }

    #[test]
    fn copy_paste_annotation_object_between_pages_and_documents() {
        let pdf = create_empty_a4_pdf();
        let rect_spec = ShapeAnnotSpec {
            kind: ShapeKind::Rect {
                rect: PdfRect::new(60.0, 80.0, 200.0, 160.0),
            },
            stroke_color_hex: "#1565C0".to_owned(),
            fill_color_hex: None,
            line_width: 2.5,
        };
        let src = add_shape_annotation(&pdf, 0, &rect_spec).unwrap();
        let src = add_sticky_note(&src, 0, (120.0, 300.0), "Ghi chú copy", "#FFEB3B").unwrap();
        let text_spec = FreeTextSpec {
            rect: PdfRect::new(80.0, 500.0, 320.0, 540.0),
            text: "Nội dung Text Box".to_owned(),
            font_family: "Times New Roman".to_owned(),
            font_size: 13.0,
            is_bold: true,
            is_italic: false,
            is_underline: false,
            is_strikeout: false,
            align: 0,
            text_color_hex: "#D32F2F".to_owned(),
            border_color_hex: None,
            fill_color_hex: None,
            border_width: 0.0,
            table: None,
            leader: None,
        };
        let src = add_freetext_annotation(&src, 0, &text_spec).unwrap();
        let annots = list_page_annotations(&src, 0);
        assert_eq!(annots.len(), 3);

        // Copy/paste a shape into a completely different document at a given point.
        let clip_shape = copy_annotation_object(&src, 0, annots[0].annot_index).unwrap();
        assert_eq!(clip_shape.subtype, "Square");
        assert_eq!(clip_shape.display_name(), "Hình chữ nhật");

        let dest = create_empty_a4_pdf();
        let (dest2, shape_idx) =
            paste_annotation_object(&dest, 0, Some((300.0, 400.0)), &clip_shape, (12.0, 12.0))
                .unwrap();
        let pasted = list_page_annotations(&dest2, 0);
        assert_eq!(pasted.len(), 1);
        assert_eq!(pasted[shape_idx].subtype, "Square");
        assert_eq!(pasted[shape_idx].stroke_color.as_deref(), Some("#1565C0"));
        let r = pasted[shape_idx].ui_rect;
        assert!(((r.x0 + r.x1) * 0.5 - 300.0).abs() < 2.0);
        assert!(((r.y0 + r.y1) * 0.5 - 400.0).abs() < 2.0);
        assert!((r.width() - clip_shape.ui_rect.width()).abs() < 2.0);
        assert!((r.height() - clip_shape.ui_rect.height()).abs() < 2.0);

        // Copy/paste a sticky note onto a second page of another document.
        let clip_note = copy_annotation_object(&src, 0, annots[1].annot_index).unwrap();
        assert_eq!(clip_note.subtype, "Text");
        let two_pages = insert_empty_pages(&create_empty_a4_pdf(), 595.28, 841.89, 1, 1).unwrap();
        let (two2, note_idx) =
            paste_annotation_object(&two_pages, 1, None, &clip_note, (12.0, 12.0)).unwrap();
        let page2 = list_page_annotations(&two2, 1);
        assert_eq!(page2.len(), 1);
        assert_eq!(page2[note_idx].subtype, "Text");
        assert!(page2[note_idx].contents.contains("Ghi chú copy"));

        // Copy/paste an image stamp (appearance stream + image XObject graph).
        let mut img = image::RgbaImage::new(60, 30);
        for px in img.pixels_mut() {
            *px = image::Rgba([200, 30, 30, 255]);
        }
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut png_bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let src = add_image_annotation(
            &src,
            0,
            PdfRect::new(350.0, 600.0, 450.0, 680.0),
            &png_bytes,
        )
        .unwrap();
        let annots = list_page_annotations(&src, 0);
        assert_eq!(annots.len(), 4);
        let clip_stamp = copy_annotation_object(&src, 0, annots[3].annot_index).unwrap();
        assert_eq!(clip_stamp.subtype, "Stamp");
        let (dest_stamp, stamp_idx) =
            paste_annotation_object(&dest, 0, Some((180.0, 650.0)), &clip_stamp, (12.0, 12.0))
                .unwrap();
        let stamped = list_page_annotations(&dest_stamp, 0);
        assert_eq!(stamped.len(), 1);
        assert_eq!(stamped[stamp_idx].subtype, "Stamp");
        let sr = stamped[stamp_idx].ui_rect;
        assert!(((sr.x0 + sr.x1) * 0.5 - 180.0).abs() < 2.0);
        if is_pdfium_available().is_ok() {
            let rendered = render_page_rgba(&dest_stamp, 0, 595, 842).unwrap();
            let mut red_pixels = 0usize;
            let y_from = sr.y0.max(0.0) as usize;
            let y_to = sr.y1.min(842.0) as usize;
            let x_from = sr.x0.max(0.0) as usize;
            let x_to = sr.x1.min(595.0) as usize;
            for y in y_from..y_to {
                for x in x_from..x_to {
                    let off = (y * rendered.width + x) * 4;
                    if off + 3 < rendered.rgba.len()
                        && rendered.rgba[off] > 150
                        && rendered.rgba[off + 1] < 110
                    {
                        red_pixels += 1;
                    }
                }
            }
            assert!(red_pixels > 100, "pasted stamp should render red pixels, got {red_pixels}");
        }

        // Copy/paste a Text Box preserves its text and font metadata.
        let clip_text = copy_annotation_object(&src, 0, annots[2].annot_index).unwrap();
        assert_eq!(clip_text.subtype, "FreeText");
        let (dest3, text_idx) =
            paste_annotation_object(&dest2, 0, Some((260.0, 220.0)), &clip_text, (12.0, 12.0))
                .unwrap();
        let pasted3 = list_page_annotations(&dest3, 0);
        assert_eq!(pasted3.len(), 2);
        assert_eq!(pasted3[text_idx].subtype, "FreeText");
        assert_eq!(pasted3[text_idx].contents, "Nội dung Text Box");
        let meta = pasted3[text_idx]
            .freetext_style
            .as_ref()
            .expect("style metadata copied");
        assert_eq!(meta.font_family, "Times New Roman");
        assert!(meta.is_bold);
    }

    #[test]
    fn resilient_trailer_and_freetext_inplace_edit() {
        let mut pdf = create_empty_a4_pdf();
        // Append > 2048 trailing garbage bytes after %%EOF so raw lopdf fails with "Invalid file trailer"
        pdf.extend_from_slice(&vec![b' '; 2048]);
        pdf.extend_from_slice(b"GARBAGE_TRAILING_BYTES");
        assert!(Document::load_mem(&pdf).is_err(), "raw lopdf should fail with Invalid file trailer");
        assert!(load_lopdf_resilient(&pdf).is_ok(), "resilient loader must recover");

        // Add a Text Box onto the resiliently loaded PDF
        let spec = FreeTextSpec {
            rect: PdfRect::new(60.0, 80.0, 260.0, 120.0),
            text: "Test tiếńf Việt".to_owned(),
            font_family: "Times New Roman".to_owned(),
            font_size: 14.0,
            is_bold: false,
            is_italic: false,
            is_underline: false,
            is_strikeout: false,
            align: 0,
            text_color_hex: "#D32F2F".to_owned(),
            border_color_hex: Some("#D32F2F".to_owned()),
            fill_color_hex: None,
            border_width: 2.0,
            table: None,
            leader: None,
        };
        let with_tb = add_freetext_annotation(&pdf, 0, &spec).unwrap();
        let annots = list_page_annotations(&with_tb, 0);
        assert_eq!(annots.len(), 1);
        assert_eq!(annots[0].subtype, "FreeText");
        assert_eq!(annots[0].contents, "Test tiếńf Việt");
        assert_eq!(
            annots[0].freetext_style.as_ref().unwrap().font_family,
            "Times New Roman"
        );

        // Edit text in-place and change font to Arial Bold
        let mut edited_spec = spec.clone();
        edited_spec.text = "Test tiếng Việt đã sửa".to_owned();
        edited_spec.font_family = "Arial".to_owned();
        edited_spec.is_bold = true;
        let updated = update_freetext_annotation(&with_tb, 0, annots[0].annot_index, &edited_spec, true).unwrap();
        let after_edit = list_page_annotations(&updated, 0);
        assert_eq!(after_edit.len(), 1);
        assert_eq!(after_edit[0].contents, "Test tiếng Việt đã sửa");
        assert_eq!(after_edit[0].freetext_style.as_ref().unwrap().font_family, "Arial");
        assert!(after_edit[0].freetext_style.as_ref().unwrap().is_bold);

        // Move & resize the Text Box
        let moved = transform_annotation_rect(
            &updated,
            0,
            after_edit[0].annot_index,
            PdfRect::new(200.0, 300.0, 460.0, 360.0),
        )
        .unwrap();
        let after_move = list_page_annotations(&moved, 0);
        assert!((after_move[0].ui_rect.x0 - 200.0).abs() < 1.0);
        assert!((after_move[0].ui_rect.y0 - 300.0).abs() < 1.0);
    }

    #[test]
    fn multicolumn_and_table_freetext_roundtrip() {
        let pdf = create_empty_a4_pdf();
        let tbl = TableSpec {
            cols: 3,
            cells: vec![
                vec!["STT".to_owned(), "Nội dung".to_owned(), "Ghi chú".to_owned()],
                vec!["1".to_owned(), "Cấp điện Tây Ninh".to_owned(), "Đã duyệt".to_owned()],
            ],
            aligns: vec![vec![1, 0, 2], vec![1, 0, 2]],
            col_spacing_pt: 18.0,
            table_mode: true,
            show_grid_border: true,
        };
        let spec = FreeTextSpec {
            rect: PdfRect::new(40.0, 60.0, 420.0, 140.0),
            text: "STT\tNội dung\tGhi chú\n1\tCấp điện Tây Ninh\tĐã duyệt".to_owned(),
            font_family: "Times New Roman".to_owned(),
            font_size: 12.0,
            is_bold: false,
            is_italic: false,
            is_underline: false,
            is_strikeout: false,
            align: 0,
            text_color_hex: "#D32F2F".to_owned(),
            border_color_hex: None,
            fill_color_hex: None,
            border_width: 0.0,
            table: Some(tbl),
            leader: None,
        };

        let out_pdf = add_freetext_annotation(&pdf, 0, &spec).unwrap();
        let annots = list_page_annotations(&out_pdf, 0);
        assert_eq!(annots.len(), 1);
        let meta = annots[0].freetext_style.as_ref().expect("TronStyle metadata");
        let saved_tbl = meta.table.as_ref().expect("TableSpec preserved");
        assert_eq!(saved_tbl.cols, 3);
        assert_eq!(saved_tbl.cells.len(), 2);
        assert_eq!(saved_tbl.cells[1][1], "Cấp điện Tây Ninh");
        assert_eq!(saved_tbl.aligns[0], vec![1, 0, 2]);
        assert!(saved_tbl.table_mode && saved_tbl.show_grid_border);
        assert!((saved_tbl.col_spacing_pt - 18.0).abs() < 0.01);

        if is_pdfium_available().is_ok() {
            let rendered = render_page_rgba(&out_pdf, 0, 595, 842).unwrap();
            let non_white = rendered
                .rgba
                .chunks_exact(4)
                .filter(|px| px[0] < 245 || px[1] < 245 || px[2] < 245)
                .count();
            assert!(non_white > 400, "expected rendered 3-column table pixels, got {non_white}");
        }
    }

    #[test]
    fn python_tron_tbl_and_rc_interop() {
        let tbl = parse_python_tron_tbl(
            "T2|0|30.00|1|3|C,C,C|KT. TRƯỞNG ĐIỆN LỰC^nPHÓ TRƯỞNG ĐIỆN LỰC^n^nTrần Hồng Nhựt|TỔ KỸ THUẬT^n^nHuỳnh Ngọc Trọn|THIẾT LẬP^n^nLê Đình Huy",
        )
        .expect("should parse Python V1.5 TronTbl spec");
        assert_eq!(tbl.cols, 3);
        assert_eq!(tbl.cells.len(), 1);
        assert!(!tbl.show_grid_border);
        assert!((tbl.col_spacing_pt - 30.0).abs() < 0.01);
        assert_eq!(tbl.aligns[0], vec![1, 1, 1]);
        assert!(tbl.cells[0][0].contains("KT. TRƯỞNG ĐIỆN LỰC\nPHÓ TRƯỞNG ĐIỆN LỰC\n\nTrần Hồng Nhựt"));
        assert_eq!(tbl.cells[0][1], "TỔ KỸ THUẬT\n\nHuỳnh Ngọc Trọn");
        assert_eq!(tbl.cells[0][2], "THIẾT LẬP\n\nLê Đình Huy");
    }

    #[test]
    fn insert_pages_from_open_and_same_document_roundtrip() {
        let dest = create_empty_a4_pdf();
        // Create a 3-page in-memory open document with distinct page widths
        let src1 = insert_empty_pages(&create_empty_a4_pdf(), 400.0, 600.0, 1, 1).unwrap();
        let src = insert_empty_pages(&src1, 500.0, 700.0, 1, 2).unwrap();

        // Insert pages 2 and 3 (indices 1, 2) after page 1 (insert_at = 1)
        let merged = insert_pages_from_pdf(&dest, &src, &[1, 2], 1).unwrap();
        let infos = get_page_infos(&merged).unwrap();
        assert_eq!(infos.len(), 3);
        assert!((infos[1].width_pt - 400.0).abs() < 1.0);
        assert!((infos[2].width_pt - 500.0).abs() < 1.0);

        // Self-insert page 2 of `merged` before page 1 (tests overlapping ObjectIds & /Parent safety!)
        let self_merged = insert_pages_from_pdf(&merged, &merged, &[1], 0).unwrap();
        let self_infos = get_page_infos(&self_merged).unwrap();
        assert_eq!(self_infos.len(), 4);
        assert!((self_infos[0].width_pt - 400.0).abs() < 1.0);
        if is_pdfium_available().is_ok() {
            let rendered = render_page_rgba(&self_merged, 0, 200, 300).unwrap();
            assert_eq!(rendered.width, 200);
        }
    }

    #[test]
    fn markup_annotations_color_and_linewidth_update() {
        let pdf = create_empty_a4_pdf();
        // 1. Highlight (yellow -> blue)
        let pdf1 = add_markup_annotation(
            &pdf,
            0,
            MarkupKind::Highlight,
            &[PdfRect::new(60.0, 80.0, 260.0, 110.0)],
            "#FFFF00",
            2.0,
        )
        .unwrap();
        // 2. Underline (red 2pt -> green 4pt)
        let pdf2 = add_markup_annotation(
            &pdf1,
            0,
            MarkupKind::Underline,
            &[PdfRect::new(60.0, 160.0, 260.0, 185.0)],
            "#D32F2F",
            2.0,
        )
        .unwrap();
        // 3. StrikeOut (red 2pt -> blue 4pt)
        let pdf3 = add_markup_annotation(
            &pdf2,
            0,
            MarkupKind::Strikeout,
            &[PdfRect::new(60.0, 240.0, 260.0, 265.0)],
            "#D32F2F",
            2.0,
        )
        .unwrap();

        let initial = list_page_annotations(&pdf3, 0);
        assert_eq!(initial.len(), 3);
        assert_eq!(initial[0].subtype, "Highlight");
        assert_eq!(initial[1].subtype, "Underline");
        assert_eq!(initial[2].subtype, "StrikeOut");

        // Recolor all three annotations and thicken Underline & StrikeOut
        let p_hl = update_annotation_properties(
            &pdf3,
            0,
            initial[0].annot_index,
            Some("#1565C0"),
            None,
            None,
            None,
        )
        .unwrap();
        let p_ul = update_annotation_properties(
            &p_hl,
            0,
            initial[1].annot_index,
            Some("#2E7D32"),
            None,
            Some(4.0),
            None,
        )
        .unwrap();
        let p_so = update_annotation_properties(
            &p_ul,
            0,
            initial[2].annot_index,
            Some("#1565C0"),
            None,
            Some(4.0),
            None,
        )
        .unwrap();

        let updated = list_page_annotations(&p_so, 0);
        assert_eq!(updated[0].stroke_color.as_deref(), Some("#1565C0"));
        assert_eq!(updated[1].stroke_color.as_deref(), Some("#2E7D32"));
        assert!((updated[1].line_width - 4.0).abs() < 0.01);
        assert_eq!(updated[2].stroke_color.as_deref(), Some("#1565C0"));
        assert!((updated[2].line_width - 4.0).abs() < 0.01);

        // Verify the rebuilt /AP /N appearance streams actually contain the new colors & widths
        let doc = load_lopdf_resilient(&p_so).unwrap();
        let page_id = get_page_id(&doc, 0).unwrap();
        let annots = doc
            .get_dictionary(page_id)
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap();
        let read_ap = |idx: usize| -> String {
            let (_, Object::Dictionary(d)) = doc.dereference(&annots[idx]).unwrap() else {
                panic!("annot not dict");
            };
            let (_, Object::Dictionary(ap)) = doc.dereference(d.get(b"AP").unwrap()).unwrap() else {
                panic!("AP not dict");
            };
            let (_, Object::Stream(st)) = doc.dereference(ap.get(b"N").unwrap()).unwrap() else {
                panic!("AP/N not stream");
            };
            String::from_utf8_lossy(&st.content).into_owned()
        };
        let hl_ap = read_ap(0);
        assert!(hl_ap.contains("0.0824 0.3961 0.7529 rg"), "Highlight AP should be blue: {hl_ap}");
        assert!(hl_ap.contains("/GS1 gs"), "Highlight AP should preserve ExtGState: {hl_ap}");
        let ul_ap = read_ap(1);
        assert!(ul_ap.contains("4.00 w 0.1804 0.4902 0.1961 RG"), "Underline AP should be green 4pt: {ul_ap}");
        let so_ap = read_ap(2);
        assert!(so_ap.contains("4.00 w 0.0824 0.3961 0.7529 RG"), "StrikeOut AP should be blue 4pt: {so_ap}");

        // End-to-end PDFium visual pixel verification (confirm rendered pixels actually changed color!)
        if is_pdfium_available().is_ok() {
            let rendered = render_page_rgba(&p_so, 0, 595, 842).unwrap();
            let count_px = |x0: usize, y0: usize, x1: usize, y1: usize, pred: fn(u8, u8, u8) -> bool| -> usize {
                let mut n = 0;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let off = (y * rendered.width + x) * 4;
                        if pred(rendered.rgba[off], rendered.rgba[off + 1], rendered.rgba[off + 2]) {
                            n += 1;
                        }
                    }
                }
                n
            };
            // Highlight band (y 80..110) must now be bluish (b > r + 20), NOT yellow
            let hl_blue = count_px(65, 82, 255, 108, |r, _g, b| b > r.saturating_add(20));
            assert!(hl_blue > 500, "expected blue Highlight rendered pixels, got {hl_blue}");
            // Underline band (y 160..190) must now be greenish (g > r + 20 && g > b + 20)
            let ul_green = count_px(65, 160, 255, 190, |r, g, b| g > r.saturating_add(20) && g > b.saturating_add(20));
            assert!(ul_green > 100, "expected green Underline rendered pixels, got {ul_green}");
            // StrikeOut band (y 240..270) must now be bluish (b > r + 20)
            let so_blue = count_px(65, 240, 255, 270, |r, _g, b| b > r.saturating_add(20));
            assert!(so_blue > 100, "expected blue StrikeOut rendered pixels, got {so_blue}");
        }
    }

    #[test]
    fn leader_annotation_create_move_copy_paste_and_render() {
        let pdf = create_empty_a4_pdf();
        let ldr = LeaderSpec {
            tip: (80.0, 260.0),
            knee: (145.0, 140.0),
            end: (330.0, 140.0),
            line_width: 1.5,
        };
        let spec = FreeTextSpec {
            rect: PdfRect::new(80.0, 130.0, 460.0, 270.0),
            text: "Ghi chú leader".to_owned(),
            font_family: "Times New Roman".to_owned(),
            font_size: 13.0,
            is_bold: false,
            is_italic: false,
            is_underline: false,
            is_strikeout: false,
            align: 0,
            text_color_hex: "#D32F2F".to_owned(),
            border_color_hex: None,
            fill_color_hex: None,
            border_width: 0.0,
            table: None,
            leader: Some(ldr),
        };
        let out_pdf = add_freetext_annotation(&pdf, 0, &spec).unwrap();
        let annots = list_page_annotations(&out_pdf, 0);
        assert_eq!(annots.len(), 1);
        assert_eq!(annots[0].subtype, "FreeText");
        assert_eq!(annots[0].contents, "Ghi chú leader");
        let saved_ldr = annots[0]
            .freetext_style
            .as_ref()
            .and_then(|m| m.leader.as_ref())
            .expect("LeaderSpec preserved");
        assert!((saved_ldr.tip.0 - 80.0).abs() < 0.1);
        assert!((saved_ldr.knee.1 - 140.0).abs() < 0.1);
        assert!((saved_ldr.end.0 - 330.0).abs() < 0.1);

        // Verify PDFium renders red arrowhead at tip, horizontal shoulder, and Vietnamese text!
        if is_pdfium_available().is_ok() {
            let rendered = render_page_rgba(&out_pdf, 0, 595, 842).unwrap();
            let count_red = |x0: usize, y0: usize, x1: usize, y1: usize| -> usize {
                let mut n = 0;
                for y in y0..y1 {
                    for x in x0..x1 {
                        let off = (y * rendered.width + x) * 4;
                        if rendered.rgba[off] > 160 && rendered.rgba[off + 1] < 100 {
                            n += 1;
                        }
                    }
                }
                n
            };
            assert!(count_red(74, 244, 96, 266) > 8, "expected red arrowhead at tip");
            assert!(count_red(150, 136, 328, 144) > 80, "expected red horizontal leader line");
            assert!(count_red(334, 128, 435, 152) > 40, "expected red 'Ghi chú leader' text");
        }

        // Move the Leader annotation by (+40, +50) and verify leader points shift accordingly
        let old_r = annots[0].ui_rect;
        let moved_r = PdfRect::new(
            old_r.x0 + 40.0,
            old_r.y0 + 50.0,
            old_r.x1 + 40.0,
            old_r.y1 + 50.0,
        );
        let moved_pdf = transform_annotation_rect(&out_pdf, 0, 0, moved_r).unwrap();
        let moved_annots = list_page_annotations(&moved_pdf, 0);
        let m_ldr = moved_annots[0]
            .freetext_style
            .as_ref()
            .and_then(|m| m.leader.as_ref())
            .unwrap();
        assert!((m_ldr.tip.0 - 120.0).abs() < 1.5);
        assert!((m_ldr.tip.1 - 310.0).abs() < 1.5);

        // Copy & Paste Leader onto another page/location and verify shifted leader geometry
        let clip = copy_annotation_object(&moved_pdf, 0, 0).unwrap();
        let (pasted_pdf, p_idx) =
            paste_annotation_object(&pdf, 0, Some((300.0, 450.0)), &clip, (12.0, 12.0)).unwrap();
        let pasted_annots = list_page_annotations(&pasted_pdf, 0);
        assert!(
            pasted_annots[p_idx]
                .freetext_style
                .as_ref()
                .is_some_and(|m| m.leader.is_some())
        );
    }

    #[test]
    fn reorder_pages_roundtrip_preserves_content_and_annotations() {
        // Create 3 distinct pages with different dimensions and per-page annotations
        let p0 = create_empty_pdf_with_size(400.0, 600.0);
        let p0_1 = insert_empty_pages(&p0, 500.0, 700.0, 1, 1).unwrap();
        let p0_1_2 = insert_empty_pages(&p0_1, 800.0, 600.0, 1, 2).unwrap();

        let with_a0 = add_sticky_note(&p0_1_2, 0, (50.0, 50.0), "Trang goc 1", "#FBC02D").unwrap();
        let with_a1 = add_sticky_note(&with_a0, 1, (60.0, 60.0), "Trang goc 2", "#1976D2").unwrap();
        let with_a2 = add_sticky_note(&with_a1, 2, (70.0, 70.0), "Trang goc 3", "#D32F2F").unwrap();

        // Reorder [2, 0, 1] -> original page 3 becomes #1, page 1 becomes #2, page 2 becomes #3
        let reordered = reorder_pages(&with_a2, &[2, 0, 1]).expect("reorder_pages should succeed");
        let infos = get_page_infos(&reordered).unwrap();
        assert_eq!(infos.len(), 3);
        assert!((infos[0].width_pt - 800.0).abs() < 0.5);
        assert!((infos[1].width_pt - 400.0).abs() < 0.5);
        assert!((infos[2].width_pt - 500.0).abs() < 0.5);

        assert_eq!(list_page_annotations(&reordered, 0)[0].contents, "Trang goc 3");
        assert_eq!(list_page_annotations(&reordered, 1)[0].contents, "Trang goc 1");
        assert_eq!(list_page_annotations(&reordered, 2)[0].contents, "Trang goc 2");

        // Invalid duplicate or out-of-range orders must return Err cleanly
        assert!(reorder_pages(&reordered, &[0, 0, 1]).is_err());
        assert!(reorder_pages(&reordered, &[0, 1]).is_err());
        assert!(reorder_pages(&reordered, &[0, 1, 5]).is_err());
    }

    #[cfg(embedded_pdfium)]
    #[test]
    fn embedded_pdfium_extracts_and_loads() {
        let path = extract_embedded_pdfium().expect("embedded pdfium extraction should succeed");
        assert!(path.is_file(), "extracted pdfium file should exist at {path:?}");
        let expected_len: u64 = env!("EMBEDDED_PDFIUM_LEN").parse().unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().len(), expected_len);
        assert!(
            Pdfium::bind_to_library(&path).is_ok(),
            "Pdfium should load cleanly from extracted cache path {path:?}"
        );
    }
}
