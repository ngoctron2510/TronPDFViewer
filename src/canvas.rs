//! GPUI PDF Canvas renderer & interactive annotation/selection engine:
//! - Virtualized multi-page layout with crisp HiDPI PDFium rendering (`RenderImage`)
//! - Accurate per-page PDF point coordinate tracking via GPUI `canvas()` paint bounds
//! - Interactive tools: Select text, Highlight/Underline/Strikeout, Typewriter/TextBox,
//!   Sticky Note, Rectangle/Ellipse/Line/Arrow, Stamp, Insert Image, Eraser, Place Signature
//! - Real-time drag preview overlay, search match highlights, and Ctrl+Wheel zoom

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::ActiveTheme;
use gpui_kit::*;

use crate::document_tab::DocumentTab;
use crate::pdf_engine::PdfRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Select,
    Highlight,
    Underline,
    Strikeout,
    Typewriter,
    TextBox,
    StickyNote,
    Rectangle,
    Ellipse,
    Line,
    Arrow,
    Stamp,
    Image,
    Eraser,
    PlaceSignature,
}

impl ToolKind {
    pub fn label(self) -> &'static str {
        match self {
            ToolKind::Select => "Chọn",
            ToolKind::Highlight => "Bôi màu",
            ToolKind::Underline => "Gạch chân",
            ToolKind::Strikeout => "Gạch ngang",
            ToolKind::Typewriter => "Gõ chữ",
            ToolKind::TextBox => "Hộp chữ",
            ToolKind::StickyNote => "Ghi chú",
            ToolKind::Rectangle => "Chữ nhật",
            ToolKind::Ellipse => "Elip",
            ToolKind::Line => "Đường thẳng",
            ToolKind::Arrow => "Mũi tên",
            ToolKind::Stamp => "Đóng dấu",
            ToolKind::Image => "Chèn ảnh",
            ToolKind::Eraser => "Tẩy",
            ToolKind::PlaceSignature => "Đặt chữ ký",
        }
    }

    pub fn is_drag_tool(self) -> bool {
        matches!(
            self,
            ToolKind::Select
                | ToolKind::Highlight
                | ToolKind::Underline
                | ToolKind::Strikeout
                | ToolKind::Rectangle
                | ToolKind::Ellipse
                | ToolKind::Line
                | ToolKind::Arrow
                | ToolKind::Image
                | ToolKind::PlaceSignature
        )
    }
}

#[derive(Debug, Clone)]
pub struct ToolStyle {
    pub font_family: String,
    pub font_size: f32,
    pub is_bold: bool,
    pub is_italic: bool,
    pub color_hex: String,
    pub highlight_hex: String,
    pub line_width: f32,
    pub stamp_label: String,
}

impl Default for ToolStyle {
    fn default() -> Self {
        Self {
            font_family: "Times New Roman".to_owned(),
            font_size: 13.0,
            is_bold: false,
            is_italic: false,
            color_hex: "#D32F2F".to_owned(),
            highlight_hex: "#FFFF00".to_owned(),
            line_width: 2.0,
            stamp_label: "APPROVED".to_owned(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DragState {
    pub page_index: usize,
    pub start_pt: (f32, f32),
    pub current_pt: (f32, f32),
}

impl DragState {
    pub fn normalized_rect(&self) -> PdfRect {
        PdfRect::new(
            self.start_pt.0.min(self.current_pt.0),
            self.start_pt.1.min(self.current_pt.1),
            self.start_pt.0.max(self.current_pt.0),
            self.start_pt.1.max(self.current_pt.1),
        )
    }
}

#[derive(Debug, Clone)]
pub enum CanvasAction {
    /// Mouse drag finished on a page in PDF UI points
    DragFinished {
        tool: ToolKind,
        page_index: usize,
        start_pt: (f32, f32),
        end_pt: (f32, f32),
    },
    /// Single click on a page in PDF UI points
    PageClicked {
        tool: ToolKind,
        page_index: usize,
        pt: (f32, f32),
    },
    /// Zoom factor delta from Ctrl+Wheel
    ZoomDelta(f32),
}

pub struct CanvasInteraction {
    pub page_bounds: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    pub active_drag: Option<DragState>,
    pub selected_text: String,
    pub selected_page: Option<usize>,
    pub selected_word_rects: Vec<PdfRect>,
    pub pending_image_bytes: Option<Vec<u8>>,
}

impl Default for CanvasInteraction {
    fn default() -> Self {
        Self {
            page_bounds: Rc::new(RefCell::new(HashMap::new())),
            active_drag: None,
            selected_text: String::new(),
            selected_page: None,
            selected_word_rects: Vec::new(),
            pending_image_bytes: None,
        }
    }
}

impl CanvasInteraction {
    pub fn clear_selection(&mut self) {
        self.selected_text.clear();
        self.selected_page = None;
        self.selected_word_rects.clear();
    }

    pub fn window_pos_to_page_pt(
        &self,
        page_index: usize,
        pos: Point<Pixels>,
        pt_to_px: f32,
    ) -> Option<(f32, f32)> {
        let map = self.page_bounds.borrow();
        let b = map.get(&page_index)?;
        let lx = (f32::from(pos.x) - f32::from(b.origin.x)) / pt_to_px;
        let ly = (f32::from(pos.y) - f32::from(b.origin.y)) / pt_to_px;
        Some((lx.max(0.0), ly.max(0.0)))
    }
}

/// Render the scrollable PDF document viewport using GPUI elements.
pub fn render_pdf_canvas<V: Render>(
    tab: &mut DocumentTab,
    tool: ToolKind,
    interaction: &CanvasInteraction,
    scroll_handle: &ScrollHandle,
    window: &mut Window,
    cx: &mut Context<V>,
    on_drag_start: impl Fn(&mut V, usize, (f32, f32), &mut Window, &mut Context<V>) + Copy + 'static,
    on_drag_move: impl Fn(&mut V, usize, (f32, f32), &mut Window, &mut Context<V>) + Copy + 'static,
    on_action: impl Fn(&mut V, CanvasAction, &mut Window, &mut Context<V>) + Copy + 'static,
) -> Stateful<Div> {
    let scale_factor = window.scale_factor();
    let viewport_bounds = scroll_handle.bounds();
    let viewport_w = f32::from(viewport_bounds.size.width).max(600.0);
    let viewport_h = f32::from(viewport_bounds.size.height).max(400.0);

    let (page_rects, content_size) = tab.compute_layout(viewport_w);

    // Handle programmatic scroll-to-page requests
    if let Some(target_page) = tab.pending_scroll_to_page.take()
        && let Some(rect) = page_rects.iter().find(|r| r.page_index == target_page)
    {
        scroll_handle.set_offset(point(px(0.0), px(-(rect.y - 12.0).max(0.0))));
    }

    let scroll_offset = scroll_handle.offset();
    let scroll_y = (-f32::from(scroll_offset.y)).max(0.0);
    let visible_top = (scroll_y - viewport_h * 0.75).max(0.0);
    let visible_bottom = scroll_y + viewport_h * 1.75;

    let viewport_mid_y = scroll_y + viewport_h * 0.35;
    if let Some(mid_rect) = page_rects
        .iter()
        .find(|r| viewport_mid_y >= r.y - 14.0 && viewport_mid_y <= r.y + r.height + 14.0)
    {
        tab.current_page = mid_rect.page_index;
    }

    let is_dark = cx.theme().mode.is_dark();
    let canvas_bg = if is_dark {
        rgb(0x1e1f22)
    } else {
        rgb(0xd8dde6)
    };
    let page_border = if is_dark {
        rgba(0xffffff22)
    } else {
        rgba(0x00000028)
    };

    let pt_to_px = (96.0 / 72.0) * tab.zoom;
    let current_match_idx = tab.current_match_index;
    let page_bounds_rc = Rc::clone(&interaction.page_bounds);
    let active_drag = interaction.active_drag.clone();
    let selected_page = interaction.selected_page;
    let selected_word_rects = interaction.selected_word_rects.clone();

    let mut page_elements: Vec<AnyElement> = Vec::with_capacity(page_rects.len());

    for rect in &page_rects {
        let in_view = rect.y + rect.height >= visible_top && rect.y <= visible_bottom;
        let p_idx = rect.page_index;

        // Collect search highlight overlays for this page
        let mut overlays: Vec<AnyElement> = Vec::new();
        if in_view {
            for (mi, m_rect) in tab.matches_on_page(p_idx) {
                let is_active = current_match_idx == Some(mi);
                let fill = if is_active {
                    rgba(0xff8c0088)
                } else {
                    rgba(0xffe03377)
                };
                let border = if is_active {
                    rgba(0xff6600dd)
                } else {
                    rgba(0xd4a00099)
                };
                overlays.push(
                    div()
                        .absolute()
                        .left(px(m_rect.x0 * pt_to_px))
                        .top(px(m_rect.y0 * pt_to_px))
                        .w(px(((m_rect.x1 - m_rect.x0) * pt_to_px).max(4.0)))
                        .h(px(((m_rect.y1 - m_rect.y0) * pt_to_px).max(4.0)))
                        .bg(fill)
                        .border_1()
                        .border_color(border)
                        .rounded(px(2.0))
                        .into_any_element(),
                );
            }

            // Selected text word highlight overlays
            if selected_page == Some(p_idx) {
                for wr in &selected_word_rects {
                    overlays.push(
                        div()
                            .absolute()
                            .left(px(wr.x0 * pt_to_px))
                            .top(px(wr.y0 * pt_to_px))
                            .w(px(((wr.x1 - wr.x0) * pt_to_px).max(3.0)))
                            .h(px(((wr.y1 - wr.y0) * pt_to_px).max(3.0)))
                            .bg(rgba(0x3399ff55))
                            .rounded(px(1.0))
                            .into_any_element(),
                    );
                }
            }

            // Live drag selection / drawing preview box
            if let Some(ref drag) = active_drag
                && drag.page_index == p_idx
            {
                let dr = drag.normalized_rect();
                let (fill, stroke) = match tool {
                    ToolKind::Highlight => (rgba(0xffee0055), rgba(0xd4aa00cc)),
                    ToolKind::Underline => (rgba(0x00aa5533), rgba(0x008844cc)),
                    ToolKind::Strikeout => (rgba(0xee333333), rgba(0xcc2222cc)),
                    ToolKind::PlaceSignature => (rgba(0x1976d233), rgba(0x1565c0ee)),
                    ToolKind::Select => (rgba(0x3399ff33), rgba(0x2277ddaa)),
                    _ => (rgba(0xd32f2f22), rgba(0xd32f2fdd)),
                };
                overlays.push(
                    div()
                        .absolute()
                        .left(px(dr.x0 * pt_to_px))
                        .top(px(dr.y0 * pt_to_px))
                        .w(px(((dr.x1 - dr.x0) * pt_to_px).max(2.0)))
                        .h(px(((dr.y1 - dr.y0) * pt_to_px).max(2.0)))
                        .bg(fill)
                        .border_2()
                        .border_color(stroke)
                        .rounded(px(2.0))
                        .into_any_element(),
                );
            }
        }

        // Invisible GPUI canvas element that records exact screen bounds of this page on every paint
        let bounds_tracker_rc = Rc::clone(&page_bounds_rc);
        let bounds_tracker = canvas(
            move |bounds, _window, _cx| {
                bounds_tracker_rc.borrow_mut().insert(p_idx, bounds);
            },
            |_bounds, _, _window, _cx| {},
        )
        .absolute()
        .inset_0()
        .size_full();

        let pb_down = Rc::clone(&page_bounds_rc);
        let pb_move = Rc::clone(&page_bounds_rc);
        let pb_up = Rc::clone(&page_bounds_rc);

        let mut page_box = div()
            .id(("pdf-page", p_idx))
            .relative()
            .w(px(rect.width))
            .h(px(rect.height))
            .bg(rgb(0xffffff))
            .border_1()
            .border_color(page_border)
            .shadow_md()
            .overflow_hidden()
            .cursor(match tool {
                ToolKind::Select => CursorStyle::IBeam,
                ToolKind::Eraser => CursorStyle::PointingHand,
                _ => CursorStyle::Crosshair,
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    let pt = {
                        let map = pb_down.borrow();
                        map.get(&p_idx).map(|b| {
                            (
                                ((f32::from(ev.position.x) - f32::from(b.origin.x)) / pt_to_px)
                                    .max(0.0),
                                ((f32::from(ev.position.y) - f32::from(b.origin.y)) / pt_to_px)
                                    .max(0.0),
                            )
                        })
                    };
                    if let Some(pt) = pt {
                        if tool.is_drag_tool() {
                            on_drag_start(this, p_idx, pt, window, cx);
                        } else {
                            on_action(
                                this,
                                CanvasAction::PageClicked {
                                    tool,
                                    page_index: p_idx,
                                    pt,
                                },
                                window,
                                cx,
                            );
                        }
                    }
                }),
            )
            .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, window, cx| {
                if ev.pressed_button == Some(MouseButton::Left) && tool.is_drag_tool() {
                    let pt = {
                        let map = pb_move.borrow();
                        map.get(&p_idx).map(|b| {
                            (
                                ((f32::from(ev.position.x) - f32::from(b.origin.x)) / pt_to_px)
                                    .max(0.0),
                                ((f32::from(ev.position.y) - f32::from(b.origin.y)) / pt_to_px)
                                    .max(0.0),
                            )
                        })
                    };
                    if let Some(pt) = pt {
                        on_drag_move(this, p_idx, pt, window, cx);
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseUpEvent, window, cx| {
                    if tool.is_drag_tool() {
                        let pt = {
                            let map = pb_up.borrow();
                            map.get(&p_idx).map(|b| {
                                (
                                    ((f32::from(ev.position.x) - f32::from(b.origin.x)) / pt_to_px)
                                        .max(0.0),
                                    ((f32::from(ev.position.y) - f32::from(b.origin.y)) / pt_to_px)
                                        .max(0.0),
                                )
                            })
                        };
                        if let Some(end_pt) = pt {
                            on_action(
                                this,
                                CanvasAction::DragFinished {
                                    tool,
                                    page_index: p_idx,
                                    start_pt: end_pt, // app resolves actual start_pt from active_drag
                                    end_pt,
                                },
                                window,
                                cx,
                            );
                        }
                    }
                }),
            );

        if in_view {
            if let Some(render_img) =
                tab.get_or_render_image(p_idx, rect.width, rect.height, scale_factor, false)
            {
                page_box = page_box.child(
                    img(render_img)
                        .w(px(rect.width))
                        .h(px(rect.height))
                        .object_fit(ObjectFit::Fill),
                );
            } else {
                page_box = page_box.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .text_color(rgb(0x666666))
                        .child(format!("Đang tải trang {}...", p_idx + 1)),
                );
            }
            for overlay in overlays {
                page_box = page_box.child(overlay);
            }
        }

        page_box = page_box.child(bounds_tracker);

        page_elements.push(
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(page_box)
                .into_any_element(),
        );
    }

    div()
        .id("pdf-canvas-viewport")
        .flex_1()
        .size_full()
        .bg(canvas_bg)
        .overflow_scroll()
        .track_scroll(scroll_handle)
        .on_scroll(cx.listener(move |this, ev: &ScrollEvent, window, cx| {
            if ev.modifiers.control {
                let delta_y = match ev.delta {
                    ScrollDelta::Lines(p) => p.y,
                    ScrollDelta::Pixels(p) => f32::from(p.y) / 40.0,
                };
                if delta_y.abs() > 0.01 {
                    let factor = if delta_y > 0.0 { 1.12 } else { 1.0 / 1.12 };
                    on_action(this, CanvasAction::ZoomDelta(factor), window, cx);
                }
            }
        }))
        .child(
            div()
                .min_w(px(content_size.x))
                .py(px(14.0))
                .px(px(14.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.0))
                .children(page_elements),
        )
}
