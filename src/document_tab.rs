//! Multi-tab document state, bounded Undo/Redo memory stack, LRU page texture cache,
//! progressive rendering scheduler, indexed page layout, search state, and links/signatures cache.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use gpui_kit::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

use crate::pdf_engine::{
    self, PageAnnotInfo, PageInfo, PdfLink, PdfRect, SearchMatch, WordBox, create_empty_a4_pdf,
};
use crate::settings::ViewMode;
use crate::signatures::{self, SignatureInfo};

#[derive(Debug, Clone, Copy, Default)]
pub struct Vec2f {
    pub x: f32,
    pub y: f32,
}

impl Vec2f {
    pub const ZERO: Self = Self { x: 0.0, y: 0.0 };
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

/// Convert raw RGBA pixels (from PDFium) into a GPUI `RenderImage` (BGRA byte order).
pub fn rgba_to_render_image(width: usize, height: usize, mut rgba: Vec<u8>) -> Option<Arc<RenderImage>> {
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2); // RGBA -> BGRA for GPUI
    }
    let buf = RgbaImage::from_raw(width as u32, height as u32, rgba)?;
    let frame = Frame::new(buf);
    Some(Arc::new(RenderImage::new(SmallVec::from_elem(frame, 1))))
}

/// Maximum RAM budget for undo+redo snapshots per tab (~256 MB, matching V1.5).
const MAX_UNDO_BYTES: usize = 256 * 1024 * 1024;
/// Maximum number of cached page GPU textures per tab (~192 MB budget proxy).
const MAX_TEXTURE_CACHE_ENTRIES: usize = 48;

#[derive(Debug, Clone, Hash, PartialEq, Eq)]
pub struct RenderCacheKey {
    pub page_index: usize,
    pub width_px: u32,
    pub height_px: u32,
    pub revision: u64,
}

pub struct CachedTexture {
    pub image: Arc<RenderImage>,
    pub last_used_frame: u64,
    pub is_high_res: bool,
}

#[derive(Debug, Clone)]
pub struct PageLayoutRect {
    pub page_index: usize,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

pub struct DocumentTab {
    pub id: u64,
    pub file_path: Option<PathBuf>,
    pub pdf_bytes: Vec<u8>,
    pub revision: u64,
    pub is_modified: bool,
    /// True when the user explicitly created a new empty document (Ctrl+N / New button)
    /// that has not yet been saved to disk.
    pub is_new_unsaved: bool,

    pub pages: Vec<PageInfo>,
    pub current_page: usize,
    pub zoom: f32,
    pub view_mode: ViewMode,

    // Scroll state (in logical canvas pixels)
    pub scroll_offset: Vec2f,
    pub pending_scroll_to_page: Option<usize>,
    pub pending_scroll_to_y: Option<f32>,

    // Undo / Redo snapshots
    undo_stack: VecDeque<Vec<u8>>,
    redo_stack: Vec<Vec<u8>>,
    undo_bytes_total: usize,

    // Search state
    pub search_query: String,
    pub search_matches: Vec<SearchMatch>,
    pub current_match_index: Option<usize>,

    // Lazy per-page caches (cleared on document revision change)
    pub words_cache: HashMap<usize, Vec<WordBox>>,
    pub links_cache: HashMap<usize, Vec<PdfLink>>,
    pub annots_cache: HashMap<usize, Vec<PageAnnotInfo>>,
    pub signatures_cache: Option<Vec<SignatureInfo>>,

    // Rendered GPU texture cache (LRU)
    pub textures: HashMap<RenderCacheKey, CachedTexture>,
    pub frame_counter: u64,
}

impl DocumentTab {
    pub fn new_empty(id: u64, zoom: f32, view_mode: ViewMode) -> Self {
        let bytes = create_empty_a4_pdf();
        let pages = pdf_engine::get_page_infos(&bytes).unwrap_or_else(|_| {
            vec![PageInfo {
                width_pt: 595.28,
                height_pt: 841.89,
                rotation_deg: 0,
            }]
        });
        Self {
            id,
            file_path: None,
            pdf_bytes: bytes,
            revision: 1,
            is_modified: false,
            is_new_unsaved: false,
            pages,
            current_page: 0,
            zoom,
            view_mode,
            scroll_offset: Vec2f::ZERO,
            pending_scroll_to_page: None,
            pending_scroll_to_y: None,
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            undo_bytes_total: 0,
            search_query: String::new(),
            search_matches: Vec::new(),
            current_match_index: None,
            words_cache: HashMap::new(),
            links_cache: HashMap::new(),
            annots_cache: HashMap::new(),
            signatures_cache: None,
            textures: HashMap::new(),
            frame_counter: 0,
        }
    }

    pub fn from_file(id: u64, path: PathBuf, zoom: f32, view_mode: ViewMode) -> Result<Self> {
        let bytes = fs::read(&path)
            .with_context(|| format!("Không thể đọc tệp PDF: {}", path.display()))?;
        let pages = pdf_engine::get_page_infos(&bytes)
            .with_context(|| format!("Tệp không phải PDF hợp lệ: {}", path.display()))?;
        if pages.is_empty() {
            bail!("Tài liệu PDF không có trang nào.");
        }
        Ok(Self {
            id,
            file_path: Some(path),
            pdf_bytes: bytes,
            revision: 1,
            is_modified: false,
            is_new_unsaved: false,
            pages,
            current_page: 0,
            zoom,
            view_mode,
            scroll_offset: Vec2f::ZERO,
            pending_scroll_to_page: None,
            pending_scroll_to_y: None,
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            undo_bytes_total: 0,
            search_query: String::new(),
            search_matches: Vec::new(),
            current_match_index: None,
            words_cache: HashMap::new(),
            links_cache: HashMap::new(),
            annots_cache: HashMap::new(),
            signatures_cache: None,
            textures: HashMap::new(),
            frame_counter: 0,
        })
    }

    pub fn title(&self) -> String {
        let base = self
            .file_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled.pdf");
        if self.is_modified || (self.file_path.is_none() && self.is_new_unsaved) {
            format!("{base} *")
        } else {
            base.to_owned()
        }
    }

    pub fn base_title(&self) -> String {
        self.file_path
            .as_ref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Untitled.pdf")
            .to_owned()
    }

    pub fn needs_save_prompt(&self) -> bool {
        self.is_modified || (self.file_path.is_none() && self.is_new_unsaved)
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn current_page_dimensions_cm(&self) -> (f32, f32) {
        if let Some(p) = self.pages.get(self.current_page) {
            (p.width_pt * 2.54 / 72.0, p.height_pt * 2.54 / 72.0)
        } else {
            (21.0, 29.7)
        }
    }

    /// Replace document bytes as an undoable edit mutation.
    pub fn apply_edit(&mut self, new_bytes: Vec<u8>) -> Result<()> {
        let new_pages = pdf_engine::get_page_infos(&new_bytes)?;
        let prev = std::mem::replace(&mut self.pdf_bytes, new_bytes);
        self.push_undo_snapshot(prev);
        self.redo_stack.clear();
        self.pages = new_pages;
        if self.current_page >= self.pages.len() {
            self.current_page = self.pages.len().saturating_sub(1);
        }
        self.is_modified = true;
        self.bump_revision();
        Ok(())
    }

    /// Replace document bytes directly (e.g. after USB Token signing saves a new file).
    pub fn reload_bytes(&mut self, new_bytes: Vec<u8>, new_path: Option<PathBuf>) -> Result<()> {
        let new_pages = pdf_engine::get_page_infos(&new_bytes)?;
        self.pdf_bytes = new_bytes;
        if let Some(p) = new_path {
            self.file_path = Some(p);
        }
        self.pages = new_pages;
        if self.current_page >= self.pages.len() {
            self.current_page = self.pages.len().saturating_sub(1);
        }
        self.is_modified = false;
        self.is_new_unsaved = false;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.undo_bytes_total = 0;
        self.bump_revision();
        Ok(())
    }

    fn push_undo_snapshot(&mut self, snapshot: Vec<u8>) {
        self.undo_bytes_total += snapshot.len();
        self.undo_stack.push_back(snapshot);
        while self.undo_bytes_total > MAX_UNDO_BYTES && self.undo_stack.len() > 1 {
            if let Some(old) = self.undo_stack.pop_front() {
                self.undo_bytes_total = self.undo_bytes_total.saturating_sub(old.len());
            }
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop_back() else {
            return false;
        };
        self.undo_bytes_total = self.undo_bytes_total.saturating_sub(prev.len());
        let cur = std::mem::replace(&mut self.pdf_bytes, prev);
        self.redo_stack.push(cur);
        if let Ok(pages) = pdf_engine::get_page_infos(&self.pdf_bytes) {
            self.pages = pages;
        }
        if self.current_page >= self.pages.len() {
            self.current_page = self.pages.len().saturating_sub(1);
        }
        self.is_modified = true;
        self.bump_revision();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let cur = std::mem::replace(&mut self.pdf_bytes, next);
        self.push_undo_snapshot(cur);
        if let Ok(pages) = pdf_engine::get_page_infos(&self.pdf_bytes) {
            self.pages = pages;
        }
        if self.current_page >= self.pages.len() {
            self.current_page = self.pages.len().saturating_sub(1);
        }
        self.is_modified = true;
        self.bump_revision();
        true
    }

    fn bump_revision(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.words_cache.clear();
        self.links_cache.clear();
        self.annots_cache.clear();
        self.signatures_cache = None;
        self.textures.clear();
        if !self.search_query.is_empty() {
            let q = self.search_query.clone();
            let _ = self.run_search(&q);
        }
    }

    /// Save PDF atomically to `target_path` (or existing `file_path`).
    pub fn save_to_path(&mut self, target_path: &Path) -> Result<()> {
        let parent = target_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let tmp_name = format!(".tron_save_{}.tmp", uuid::Uuid::new_v4().simple());
        let tmp_path = parent.join(tmp_name);
        fs::write(&tmp_path, &self.pdf_bytes)
            .with_context(|| format!("Không thể ghi tệp tạm tại {}", tmp_path.display()))?;
        if let Err(err) = fs::rename(&tmp_path, target_path) {
            // Fallback direct write (Windows rename over existing target)
            let _ = fs::remove_file(&tmp_path);
            fs::write(target_path, &self.pdf_bytes)
                .with_context(|| format!("Không thể lưu tệp {} ({err})", target_path.display()))?;
        }
        self.file_path = Some(target_path.to_path_buf());
        self.is_modified = false;
        self.is_new_unsaved = false;
        Ok(())
    }

    pub fn go_to_page(&mut self, page_index: usize) {
        if self.pages.is_empty() {
            return;
        }
        let clamped = page_index.min(self.pages.len() - 1);
        self.current_page = clamped;
        self.pending_scroll_to_page = Some(clamped);
    }

    pub fn set_zoom(&mut self, new_zoom: f32) {
        let z = new_zoom.clamp(0.25, 5.0);
        if (z - self.zoom).abs() > 0.001 {
            self.zoom = z;
        }
    }

    pub fn fit_width(&mut self, viewport_width: f32) {
        if let Some(p) = self.pages.get(self.current_page) {
            let scale = ((viewport_width - 40.0).max(100.0)) / (p.width_pt * (96.0 / 72.0));
            self.set_zoom(scale);
        }
    }

    pub fn zoom_by(&mut self, factor: f32) {
        let next = self.zoom * factor;
        self.set_zoom(next);
    }

    pub fn fit_page(&mut self, viewport_size: Vec2f) {
        if let Some(p) = self.pages.get(self.current_page) {
            let sx = ((viewport_size.x - 40.0).max(100.0)) / (p.width_pt * (96.0 / 72.0));
            let sy = ((viewport_size.y - 40.0).max(100.0)) / (p.height_pt * (96.0 / 72.0));
            self.set_zoom(sx.min(sy));
        }
    }

    /// Compute page rectangles in canvas logical coordinates (96 DPI base = 4/3 px/pt).
    pub fn compute_layout(&self, viewport_width: f32) -> (Vec<PageLayoutRect>, Vec2f) {
        let pt_to_px = (96.0 / 72.0) * self.zoom;
        let gap = 14.0_f32;
        let mut rects = Vec::new();
        let mut y = gap;
        let mut max_w = viewport_width.max(200.0);

        match self.view_mode {
            ViewMode::Continuous => {
                for p in &self.pages {
                    let pw = p.width_pt * pt_to_px;
                    max_w = max_w.max(pw + gap * 2.0);
                }
                for (idx, p) in self.pages.iter().enumerate() {
                    let pw = p.width_pt * pt_to_px;
                    let ph = p.height_pt * pt_to_px;
                    let x = ((max_w - pw) * 0.5).max(gap);
                    rects.push(PageLayoutRect {
                        page_index: idx,
                        x,
                        y,
                        width: pw,
                        height: ph,
                    });
                    y += ph + gap;
                }
            }
            ViewMode::Single => {
                if let Some(p) = self.pages.get(self.current_page) {
                    let pw = p.width_pt * pt_to_px;
                    let ph = p.height_pt * pt_to_px;
                    max_w = max_w.max(pw + gap * 2.0);
                    let x = ((max_w - pw) * 0.5).max(gap);
                    rects.push(PageLayoutRect {
                        page_index: self.current_page,
                        x,
                        y,
                        width: pw,
                        height: ph,
                    });
                    y += ph + gap;
                }
            }
        }

        (rects, Vec2f::new(max_w, y.max(100.0)))
    }

    pub fn ensure_words(&mut self, page_index: usize) -> &[WordBox] {
        if !self.words_cache.contains_key(&page_index) {
            let words = pdf_engine::extract_page_words(&self.pdf_bytes, page_index).unwrap_or_default();
            self.words_cache.insert(page_index, words);
        }
        self.words_cache.get(&page_index).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn ensure_links(&mut self, page_index: usize) -> &[PdfLink] {
        if !self.links_cache.contains_key(&page_index) {
            let links = pdf_engine::extract_page_links(&self.pdf_bytes, page_index).unwrap_or_default();
            self.links_cache.insert(page_index, links);
        }
        self.links_cache.get(&page_index).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn ensure_annots(&mut self, page_index: usize) -> &[PageAnnotInfo] {
        if !self.annots_cache.contains_key(&page_index) {
            let annots = pdf_engine::list_page_annotations(&self.pdf_bytes, page_index);
            self.annots_cache.insert(page_index, annots);
        }
        self.annots_cache.get(&page_index).map(|v| v.as_slice()).unwrap_or(&[])
    }

    pub fn ensure_signatures(&mut self) -> &[SignatureInfo] {
        if self.signatures_cache.is_none() {
            let sigs = signatures::extract_signatures(&self.pdf_bytes);
            self.signatures_cache = Some(sigs);
        }
        self.signatures_cache.as_deref().unwrap_or(&[])
    }

    pub fn refresh_signatures(&mut self) -> &[SignatureInfo] {
        self.signatures_cache = None;
        self.ensure_signatures()
    }

    pub fn has_signatures(&mut self) -> bool {
        !self.ensure_signatures().is_empty()
    }

    pub fn run_search(&mut self, query: &str) -> usize {
        self.search_query = query.trim().to_owned();
        if self.search_query.is_empty() {
            self.search_matches.clear();
            self.current_match_index = None;
            return 0;
        }
        self.search_matches =
            pdf_engine::search_document(&self.pdf_bytes, &self.search_query).unwrap_or_default();
        if self.search_matches.is_empty() {
            self.current_match_index = None;
        } else {
            self.current_match_index = Some(0);
            let target_p = self.search_matches[0].page_index;
            self.go_to_page(target_p);
        }
        self.search_matches.len()
    }

    pub fn next_search_match(&mut self) {
        if self.search_matches.is_empty() {
            return;
        }
        let next = match self.current_match_index {
            Some(i) => (i + 1) % self.search_matches.len(),
            None => 0,
        };
        self.current_match_index = Some(next);
        let target_p = self.search_matches[next].page_index;
        self.go_to_page(target_p);
    }

    pub fn prev_search_match(&mut self) {
        if self.search_matches.is_empty() {
            return;
        }
        let prev = match self.current_match_index {
            Some(0) | None => self.search_matches.len() - 1,
            Some(i) => i - 1,
        };
        self.current_match_index = Some(prev);
        let target_p = self.search_matches[prev].page_index;
        self.go_to_page(target_p);
    }

    /// Retrieve or render a crisp HiDPI page `RenderImage` with bounded LRU eviction.
    /// If `defer_rerender` is true (e.g. during window/fullscreen resize transition),
    /// reuses the best existing cached image for this `(page_index, revision)` to avoid flicker.
    pub fn get_or_render_image(
        &mut self,
        page_index: usize,
        logical_w: f32,
        logical_h: f32,
        scale_factor: f32,
        defer_rerender: bool,
    ) -> Option<Arc<RenderImage>> {
        self.frame_counter = self.frame_counter.wrapping_add(1);
        let dpr = scale_factor.clamp(1.0, 2.5);
        // Supersample slightly for crisp typography at <= 125% zoom
        let ss = if self.zoom <= 1.25 { 1.35 } else { 1.0 };
        let px_w = ((logical_w * dpr * ss).round() as u32).clamp(32, 3072);
        let px_h = ((logical_h * dpr * ss).round() as u32).clamp(32, 3072);

        let key = RenderCacheKey {
            page_index,
            width_px: px_w,
            height_px: px_h,
            revision: self.revision,
        };

        if let Some(entry) = self.textures.get_mut(&key) {
            entry.last_used_frame = self.frame_counter;
            return Some(Arc::clone(&entry.image));
        }

        // Reuse existing texture for same page & revision during active window resize/fullscreen transition
        if defer_rerender
            && let Some(best) = self
                .textures
                .iter_mut()
                .filter(|(k, _)| k.page_index == page_index && k.revision == self.revision)
                .max_by_key(|(k, _)| k.width_px)
                .map(|(_, v)| {
                    v.last_used_frame = self.frame_counter;
                    Arc::clone(&v.image)
                })
        {
            return Some(best);
        }

        // Render via PDFium
        let rendered = pdf_engine::render_page_rgba(&self.pdf_bytes, page_index, px_w, px_h).ok()?;
        let image = rgba_to_render_image(rendered.width, rendered.height, rendered.rgba)?;
        self.textures.insert(
            key,
            CachedTexture {
                image: Arc::clone(&image),
                last_used_frame: self.frame_counter,
                is_high_res: true,
            },
        );

        // LRU eviction
        if self.textures.len() > MAX_TEXTURE_CACHE_ENTRIES {
            let mut entries: Vec<(RenderCacheKey, u64)> = self
                .textures
                .iter()
                .map(|(k, v)| (k.clone(), v.last_used_frame))
                .collect();
            entries.sort_by_key(|(_, frame)| *frame);
            let remove_count = self.textures.len() - MAX_TEXTURE_CACHE_ENTRIES;
            for (old_k, _) in entries.into_iter().take(remove_count) {
                self.textures.remove(&old_k);
            }
        }

        Some(image)
    }

    pub fn matches_on_page(&self, page_index: usize) -> Vec<(usize, &PdfRect)> {
        let mut out = Vec::new();
        for (mi, m) in self.search_matches.iter().enumerate() {
            if m.page_index == page_index {
                for r in &m.rects {
                    out.push((mi, r));
                }
            }
        }
        out
    }
}
