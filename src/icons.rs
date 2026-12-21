//! Crisp procedural vector icons rendered directly via `egui::Painter`
//! (pure-Rust counterpart of `V1.5/icons.py`).

use egui::{Color32, Pos2, Rect, Response, Sense, Stroke, Ui, pos2, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconKind {
    NewDoc,
    Open,
    Save,
    SaveAs,
    Print,
    Undo,
    Redo,
    Copy,
    Paste,
    Search,
    ZoomIn,
    ZoomOut,
    ActualSize,
    FitPage,
    FitWidth,
    FirstPage,
    PrevPage,
    NextPage,
    LastPage,
    RotateCcw,
    RotateCw,
    ReorderPages,
    SinglePage,
    ContinuousView,
    Fullscreen,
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
    Signature,
    UsbToken,
    Properties,
    Certificate,
    ValidCheck,
}

/// Draw a Qt-style context menu row with an optional 16x16 vector icon on the left
/// and consistent horizontal text alignment across all items in the popup menu.
pub fn menu_item(ui: &mut Ui, icon: Option<IconKind>, label: &str, enabled: bool) -> Response {
    let text_color = if enabled {
        Color32::from_rgb(0x1E, 0x1E, 0x1E)
    } else {
        Color32::from_rgb(0x9A, 0x9A, 0x9A)
    };
    let font_id = egui::FontId::proportional(13.0);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font_id, text_color);

    let icon_slot_w = 22.0_f32;
    let pad_x = 6.0_f32;
    let pad_right = 14.0_f32;
    let desired_w = (pad_x + icon_slot_w + 4.0 + galley.size().x + pad_right)
        .max(ui.available_width());
    let desired_h = 24.0_f32.max(galley.size().y + 6.0);

    let (rect, resp) = ui.allocate_exact_size(
        vec2(desired_w, desired_h),
        if enabled { Sense::click() } else { Sense::hover() },
    );

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if enabled && resp.hovered() {
            painter.rect_filled(rect, 2.0, Color32::from_rgb(0xCC, 0xE4, 0xF7));
            painter.rect_stroke(
                rect,
                2.0,
                Stroke::new(1.0_f32, Color32::from_rgb(0x99, 0xC9, 0xEF)),
                egui::StrokeKind::Inside,
            );
        }

        if let Some(kind) = icon {
            let icon_rect = Rect::from_center_size(
                pos2(rect.left() + pad_x + icon_slot_w * 0.5, rect.center().y),
                vec2(16.0, 16.0),
            );
            let alpha = if enabled { 255 } else { 110 };
            draw_icon(painter, icon_rect, kind, alpha);
        }

        let text_pos = pos2(
            rect.left() + pad_x + icon_slot_w + 4.0,
            rect.center().y - galley.size().y * 0.5,
        );
        painter.galley(text_pos, galley, text_color);
    }

    resp
}

/// Draw a compact PDF-XChange style toolbar icon button with active highlight and tooltip.
pub fn icon_button(
    ui: &mut Ui,
    kind: IconKind,
    active: bool,
    enabled: bool,
    tooltip: &str,
) -> Response {
    let size = vec2(26.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let bg = if !enabled {
            Color32::TRANSPARENT
        } else if active {
            Color32::from_rgb(0xCC, 0xE4, 0xF7)
        } else if resp.hovered() {
            Color32::from_rgb(0xE2, 0xE8, 0xF0)
        } else {
            Color32::TRANSPARENT
        };
        let border = if active && enabled {
            Color32::from_rgb(0x00, 0x78, 0xD7)
        } else if resp.hovered() && enabled {
            Color32::from_rgb(0xB0, 0xC4, 0xDE)
        } else {
            Color32::TRANSPARENT
        };

        painter.rect_filled(rect, 3.0, bg);
        if border != Color32::TRANSPARENT {
            painter.rect_stroke(rect, 3.0, Stroke::new(1.0_f32, border), egui::StrokeKind::Inside);
        }

        let icon_rect = rect.shrink(4.0);
        let alpha = if enabled { 255 } else { 100 };
        draw_icon(painter, icon_rect, kind, alpha);
    }

    resp.on_hover_text(tooltip)
}

fn c(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

fn p(rect: Rect, nx: f32, ny: f32) -> Pos2 {
    pos2(
        rect.left() + rect.width() * nx,
        rect.top() + rect.height() * ny,
    )
}

pub fn draw_icon(painter: &egui::Painter, r: Rect, kind: IconKind, a: u8) {
    let ink = c(40, 48, 60, a);
    let blue = c(0, 114, 206, a);
    let red = c(208, 45, 45, a);
    let gold = c(225, 168, 20, a);
    let green = c(34, 139, 34, a);
    let sw = 1.6_f32;

    match kind {
        IconKind::NewDoc => {
            let doc = Rect::from_min_max(p(r, 0.2, 0.1), p(r, 0.8, 0.9));
            painter.rect_filled(doc, 1.0, c(255, 255, 255, a));
            painter.rect_stroke(doc, 1.0, Stroke::new(1.4_f32, ink), egui::StrokeKind::Middle);
            painter.line_segment([p(r, 0.5, 0.35), p(r, 0.5, 0.65)], Stroke::new(1.6_f32, green));
            painter.line_segment([p(r, 0.35, 0.5), p(r, 0.65, 0.5)], Stroke::new(1.6_f32, green));
        }
        IconKind::Open => {
            let body = Rect::from_min_max(p(r, 0.1, 0.3), p(r, 0.9, 0.85));
            painter.rect_filled(body, 1.5, gold);
            painter.rect_stroke(body, 1.5, Stroke::new(1.2_f32, c(140, 100, 10, a)), egui::StrokeKind::Middle);
            let tab = Rect::from_min_max(p(r, 0.1, 0.18), p(r, 0.45, 0.32));
            painter.rect_filled(tab, 1.0, gold);
        }
        IconKind::Save | IconKind::SaveAs => {
            let body = Rect::from_min_max(p(r, 0.15, 0.12), p(r, 0.85, 0.88));
            painter.rect_filled(body, 1.5, blue);
            let top = Rect::from_min_max(p(r, 0.28, 0.14), p(r, 0.72, 0.42));
            painter.rect_filled(top, 1.0, c(240, 246, 252, a));
            let bot = Rect::from_min_max(p(r, 0.25, 0.55), p(r, 0.75, 0.84));
            painter.rect_filled(bot, 1.0, c(255, 255, 255, a));
            if kind == IconKind::SaveAs {
                painter.circle_filled(p(r, 0.8, 0.8), 3.2, green);
            }
        }
        IconKind::Print => {
            let paper = Rect::from_min_max(p(r, 0.25, 0.1), p(r, 0.75, 0.42));
            painter.rect_filled(paper, 1.0, c(255, 255, 255, a));
            painter.rect_stroke(paper, 1.0, Stroke::new(1.2_f32, ink), egui::StrokeKind::Middle);
            let body = Rect::from_min_max(p(r, 0.12, 0.36), p(r, 0.88, 0.72));
            painter.rect_filled(body, 2.0, c(90, 100, 115, a));
            let out = Rect::from_min_max(p(r, 0.26, 0.58), p(r, 0.74, 0.9));
            painter.rect_filled(out, 1.0, c(255, 255, 255, a));
            painter.rect_stroke(out, 1.0, Stroke::new(1.2_f32, ink), egui::StrokeKind::Middle);
        }
        IconKind::Undo => {
            painter.line_segment([p(r, 0.22, 0.42), p(r, 0.72, 0.42)], Stroke::new(sw, blue));
            painter.line_segment([p(r, 0.72, 0.42), p(r, 0.72, 0.72)], Stroke::new(sw, blue));
            painter.line_segment([p(r, 0.42, 0.72), p(r, 0.72, 0.72)], Stroke::new(sw, blue));
            painter.line_segment([p(r, 0.22, 0.42), p(r, 0.4, 0.24)], Stroke::new(sw, blue));
            painter.line_segment([p(r, 0.22, 0.42), p(r, 0.4, 0.6)], Stroke::new(sw, blue));
        }
        IconKind::Redo => {
            painter.line_segment([p(r, 0.78, 0.42), p(r, 0.28, 0.42)], Stroke::new(sw, blue));
            painter.line_segment([p(r, 0.28, 0.42), p(r, 0.28, 0.72)], Stroke::new(sw, blue));
            painter.line_segment([p(r, 0.28, 0.72), p(r, 0.58, 0.72)], Stroke::new(sw, blue));
            painter.line_segment([p(r, 0.78, 0.42), p(r, 0.6, 0.24)], Stroke::new(sw, blue));
            painter.line_segment([p(r, 0.78, 0.42), p(r, 0.6, 0.6)], Stroke::new(sw, blue));
        }
        IconKind::Copy => {
            let b1 = Rect::from_min_max(p(r, 0.16, 0.14), p(r, 0.64, 0.72));
            let b2 = Rect::from_min_max(p(r, 0.36, 0.28), p(r, 0.84, 0.86));
            painter.rect_stroke(b1, 1.0, Stroke::new(1.3_f32, ink), egui::StrokeKind::Middle);
            painter.rect_filled(b2, 1.0, c(255, 255, 255, a));
            painter.rect_stroke(b2, 1.0, Stroke::new(1.3_f32, blue), egui::StrokeKind::Middle);
        }
        IconKind::Paste => {
            let board = Rect::from_min_max(p(r, 0.18, 0.2), p(r, 0.82, 0.9));
            painter.rect_filled(board, 1.5, c(210, 165, 95, a));
            painter.rect_stroke(board, 1.5, Stroke::new(1.2_f32, ink), egui::StrokeKind::Middle);
            let clip = Rect::from_min_max(p(r, 0.35, 0.1), p(r, 0.65, 0.28));
            painter.rect_filled(clip, 1.0, ink);
        }
        IconKind::Search | IconKind::ZoomIn | IconKind::ZoomOut => {
            let center = p(r, 0.44, 0.44);
            let rad = r.width() * 0.28;
            painter.circle_stroke(center, rad, Stroke::new(sw, blue));
            painter.line_segment([p(r, 0.64, 0.64), p(r, 0.88, 0.88)], Stroke::new(2.0_f32, ink));
            if kind == IconKind::ZoomIn {
                painter.line_segment([center - vec2(rad * 0.55, 0.0), center + vec2(rad * 0.55, 0.0)], Stroke::new(1.5_f32, green));
                painter.line_segment([center - vec2(0.0, rad * 0.55), center + vec2(0.0, rad * 0.55)], Stroke::new(1.5_f32, green));
            } else if kind == IconKind::ZoomOut {
                painter.line_segment([center - vec2(rad * 0.55, 0.0), center + vec2(rad * 0.55, 0.0)], Stroke::new(1.5_f32, red));
            }
        }
        IconKind::ActualSize => {
            painter.text(r.center(), egui::Align2::CENTER_CENTER, "1:1", egui::FontId::proportional(10.0), ink);
        }
        IconKind::FitPage => {
            let page = Rect::from_min_max(p(r, 0.2, 0.12), p(r, 0.8, 0.88));
            painter.rect_stroke(page, 1.0, Stroke::new(1.4_f32, blue), egui::StrokeKind::Middle);
            painter.line_segment([p(r, 0.35, 0.5), p(r, 0.65, 0.5)], Stroke::new(1.2_f32, ink));
            painter.line_segment([p(r, 0.5, 0.3), p(r, 0.5, 0.7)], Stroke::new(1.2_f32, ink));
        }
        IconKind::FitWidth => {
            let page = Rect::from_min_max(p(r, 0.14, 0.22), p(r, 0.86, 0.78));
            painter.rect_stroke(page, 1.0, Stroke::new(1.4_f32, blue), egui::StrokeKind::Middle);
            painter.line_segment([p(r, 0.25, 0.5), p(r, 0.75, 0.5)], Stroke::new(1.5_f32, ink));
        }
        IconKind::FirstPage => {
            painter.line_segment([p(r, 0.22, 0.2), p(r, 0.22, 0.8)], Stroke::new(sw, ink));
            painter.line_segment([p(r, 0.72, 0.22), p(r, 0.36, 0.5)], Stroke::new(sw, ink));
            painter.line_segment([p(r, 0.72, 0.78), p(r, 0.36, 0.5)], Stroke::new(sw, ink));
        }
        IconKind::PrevPage => {
            painter.line_segment([p(r, 0.68, 0.2), p(r, 0.32, 0.5)], Stroke::new(sw, ink));
            painter.line_segment([p(r, 0.68, 0.8), p(r, 0.32, 0.5)], Stroke::new(sw, ink));
        }
        IconKind::NextPage => {
            painter.line_segment([p(r, 0.32, 0.2), p(r, 0.68, 0.5)], Stroke::new(sw, ink));
            painter.line_segment([p(r, 0.32, 0.8), p(r, 0.68, 0.5)], Stroke::new(sw, ink));
        }
        IconKind::LastPage => {
            painter.line_segment([p(r, 0.78, 0.2), p(r, 0.78, 0.8)], Stroke::new(sw, ink));
            painter.line_segment([p(r, 0.28, 0.22), p(r, 0.64, 0.5)], Stroke::new(sw, ink));
            painter.line_segment([p(r, 0.28, 0.78), p(r, 0.64, 0.5)], Stroke::new(sw, ink));
        }
        IconKind::RotateCcw => {
            painter.text(r.center(), egui::Align2::CENTER_CENTER, "↺", egui::FontId::proportional(14.0), blue);
        }
        IconKind::RotateCw => {
            painter.text(r.center(), egui::Align2::CENTER_CENTER, "↻", egui::FontId::proportional(14.0), blue);
        }
        IconKind::SinglePage => {
            let page = Rect::from_min_max(p(r, 0.24, 0.14), p(r, 0.76, 0.86));
            painter.rect_filled(page, 1.0, c(255, 255, 255, a));
            painter.rect_stroke(page, 1.0, Stroke::new(1.4_f32, ink), egui::StrokeKind::Middle);
        }
        IconKind::ContinuousView => {
            let p1 = Rect::from_min_max(p(r, 0.24, 0.1), p(r, 0.76, 0.46));
            let p2 = Rect::from_min_max(p(r, 0.24, 0.54), p(r, 0.76, 0.9));
            painter.rect_filled(p1, 1.0, c(255, 255, 255, a));
            painter.rect_stroke(p1, 1.0, Stroke::new(1.3_f32, ink), egui::StrokeKind::Middle);
            painter.rect_filled(p2, 1.0, c(255, 255, 255, a));
            painter.rect_stroke(p2, 1.0, Stroke::new(1.3_f32, ink), egui::StrokeKind::Middle);
        }
        IconKind::Fullscreen => {
            let s = Stroke::new(1.5_f32, ink);
            painter.line_segment([p(r, 0.15, 0.35), p(r, 0.15, 0.15)], s);
            painter.line_segment([p(r, 0.15, 0.15), p(r, 0.35, 0.15)], s);
            painter.line_segment([p(r, 0.85, 0.35), p(r, 0.85, 0.15)], s);
            painter.line_segment([p(r, 0.85, 0.15), p(r, 0.65, 0.15)], s);
            painter.line_segment([p(r, 0.15, 0.65), p(r, 0.15, 0.85)], s);
            painter.line_segment([p(r, 0.15, 0.85), p(r, 0.35, 0.85)], s);
            painter.line_segment([p(r, 0.85, 0.65), p(r, 0.85, 0.85)], s);
            painter.line_segment([p(r, 0.85, 0.85), p(r, 0.65, 0.85)], s);
        }
        IconKind::Hand => {
            painter.text(r.center(), egui::Align2::CENTER_CENTER, "✋", egui::FontId::proportional(13.0), ink);
        }
        IconKind::SelectText => {
            painter.text(r.center(), egui::Align2::CENTER_CENTER, "I", egui::FontId::monospace(14.0), ink);
        }
        IconKind::Snapshot => {
            let body = Rect::from_min_max(p(r, 0.12, 0.28), p(r, 0.88, 0.84));
            painter.rect_stroke(body, 2.0, Stroke::new(1.4_f32, ink), egui::StrokeKind::Middle);
            painter.circle_stroke(p(r, 0.5, 0.56), r.width() * 0.16, Stroke::new(1.4_f32, blue));
        }
        IconKind::StickyNote => {
            let note = Rect::from_min_max(p(r, 0.16, 0.16), p(r, 0.84, 0.84));
            painter.rect_filled(note, 1.5, c(255, 238, 88, a));
            painter.rect_stroke(note, 1.5, Stroke::new(1.2_f32, c(180, 140, 20, a)), egui::StrokeKind::Middle);
            painter.line_segment([p(r, 0.28, 0.4), p(r, 0.72, 0.4)], Stroke::new(1.1_f32, ink));
            painter.line_segment([p(r, 0.28, 0.6), p(r, 0.62, 0.6)], Stroke::new(1.1_f32, ink));
        }
        IconKind::Typewriter => {
            painter.text(r.center(), egui::Align2::CENTER_CENTER, "T", egui::FontId::proportional(14.0), red);
        }
        IconKind::TextBox => {
            let b = Rect::from_min_max(p(r, 0.12, 0.2), p(r, 0.88, 0.8));
            painter.rect_stroke(b, 1.0, Stroke::new(1.3_f32, blue), egui::StrokeKind::Middle);
            painter.text(r.center(), egui::Align2::CENTER_CENTER, "A", egui::FontId::proportional(11.0), ink);
        }
        IconKind::Highlight => {
            let hi = Rect::from_min_max(p(r, 0.14, 0.56), p(r, 0.86, 0.84));
            painter.rect_filled(hi, 1.0, c(255, 240, 0, a));
            painter.text(p(r, 0.5, 0.45), egui::Align2::CENTER_CENTER, "ab", egui::FontId::proportional(10.5), ink);
        }
        IconKind::Underline => {
            painter.text(p(r, 0.5, 0.42), egui::Align2::CENTER_CENTER, "U", egui::FontId::proportional(12.0), ink);
            painter.line_segment([p(r, 0.2, 0.82), p(r, 0.8, 0.82)], Stroke::new(1.8_f32, red));
        }
        IconKind::Strikeout => {
            painter.text(p(r, 0.5, 0.5), egui::Align2::CENTER_CENTER, "S", egui::FontId::proportional(12.0), ink);
            painter.line_segment([p(r, 0.18, 0.52), p(r, 0.82, 0.52)], Stroke::new(1.6_f32, red));
        }
        IconKind::Line => {
            painter.line_segment([p(r, 0.16, 0.84), p(r, 0.84, 0.16)], Stroke::new(2.0_f32, red));
        }
        IconKind::Arrow => {
            painter.line_segment([p(r, 0.16, 0.84), p(r, 0.82, 0.18)], Stroke::new(2.0_f32, red));
            painter.line_segment([p(r, 0.82, 0.18), p(r, 0.54, 0.2)], Stroke::new(1.8_f32, red));
            painter.line_segment([p(r, 0.82, 0.18), p(r, 0.8, 0.46)], Stroke::new(1.8_f32, red));
        }
        IconKind::Leader => {
            // Bent leader arrow pointing down-left + horizontal shoulder + text label "T"
            let tip = p(r, 0.12, 0.84);
            let knee = p(r, 0.38, 0.34);
            let shoulder_end = p(r, 0.66, 0.34);
            painter.line_segment([tip, knee], Stroke::new(1.6_f32, red));
            painter.line_segment([knee, shoulder_end], Stroke::new(1.6_f32, red));
            let dir = (tip - knee).normalized();
            let perp = vec2(-dir.y, dir.x);
            let base = tip - dir * (r.width() * 0.24);
            let wing = r.width() * 0.11;
            painter.add(egui::Shape::convex_polygon(
                vec![tip, base + perp * wing, base - perp * wing],
                red,
                Stroke::NONE,
            ));
            painter.text(
                p(r, 0.83, 0.34),
                egui::Align2::CENTER_CENTER,
                "T",
                egui::FontId::proportional(10.5),
                red,
            );
        }
        IconKind::Rect => {
            let b = Rect::from_min_max(p(r, 0.16, 0.22), p(r, 0.84, 0.78));
            painter.rect_stroke(b, 0.5, Stroke::new(1.7_f32, red), egui::StrokeKind::Middle);
        }
        IconKind::Oval => {
            painter.circle_stroke(r.center(), r.width() * 0.34, Stroke::new(1.7_f32, red));
        }
        IconKind::Pencil => {
            painter.line_segment([p(r, 0.2, 0.8), p(r, 0.78, 0.22)], Stroke::new(2.2_f32, gold));
            painter.circle_filled(p(r, 0.18, 0.82), 1.6, ink);
        }
        IconKind::Eraser => {
            let b = Rect::from_min_max(p(r, 0.18, 0.32), p(r, 0.82, 0.76));
            painter.rect_filled(b, 2.0, c(242, 162, 178, a));
            painter.rect_stroke(b, 2.0, Stroke::new(1.2_f32, ink), egui::StrokeKind::Middle);
        }
        IconKind::Stamp => {
            let b = Rect::from_min_max(p(r, 0.14, 0.56), p(r, 0.86, 0.84));
            painter.rect_filled(b, 1.5, red);
            painter.line_segment([p(r, 0.5, 0.24), p(r, 0.5, 0.56)], Stroke::new(2.2_f32, ink));
            painter.circle_filled(p(r, 0.5, 0.22), 3.0, ink);
        }
        IconKind::Signature => {
            painter.text(p(r, 0.5, 0.45), egui::Align2::CENTER_CENTER, "✒", egui::FontId::proportional(13.0), blue);
            painter.line_segment([p(r, 0.16, 0.82), p(r, 0.84, 0.82)], Stroke::new(1.4_f32, blue));
        }
        IconKind::UsbToken => {
            let body = Rect::from_min_max(p(r, 0.28, 0.34), p(r, 0.72, 0.88));
            painter.rect_filled(body, 2.0, green);
            let plug = Rect::from_min_max(p(r, 0.36, 0.12), p(r, 0.64, 0.36));
            painter.rect_stroke(plug, 0.5, Stroke::new(1.3_f32, ink), egui::StrokeKind::Middle);
        }
        IconKind::Properties => {
            // Color palette matching V1.5/icons.py "properties"
            let radius = r.width().min(r.height()) * 0.42;
            painter.circle_filled(r.center(), radius, c(0xD7, 0xCC, 0xC8, a));
            painter.circle_stroke(r.center(), radius, Stroke::new(1.1_f32, c(0x5D, 0x40, 0x37, a)));
            let dot_r = (r.width().min(r.height()) * 0.11).max(1.6);
            let dots = [
                (0.37, 0.37, c(0xE5, 0x39, 0x35, a)),
                (0.63, 0.37, c(0x43, 0xA0, 0x47, a)),
                (0.37, 0.63, c(0x1E, 0x88, 0xE5, a)),
                (0.63, 0.63, c(0xFD, 0xD8, 0x35, a)),
            ];
            for (nx, ny, col) in dots {
                painter.circle_filled(p(r, nx, ny), dot_r, col);
            }
        }
        IconKind::Certificate => {
            // Diploma sheet with gold medal matching V1.5/icons.py "certificate"
            let sheet = Rect::from_min_max(p(r, 0.12, 0.12), p(r, 0.88, 0.88));
            painter.rect_filled(sheet, 2.0, c(0xFF, 0xFD, 0xE7, a));
            painter.rect_stroke(sheet, 2.0, Stroke::new(1.2_f32, c(0xFB, 0xC0, 0x2D, a)), egui::StrokeKind::Middle);
            let inner = Rect::from_min_max(p(r, 0.22, 0.22), p(r, 0.78, 0.78));
            painter.rect_stroke(inner, 0.5, Stroke::new(0.9_f32, c(0xFF, 0xF5, 0x9D, a)), egui::StrokeKind::Middle);
            let medal_r = (r.width().min(r.height()) * 0.16).max(2.2);
            painter.circle_filled(r.center(), medal_r, c(0xFF, 0xA0, 0x00, a));
            painter.circle_stroke(r.center(), medal_r, Stroke::new(1.0_f32, c(0xFF, 0x6F, 0x00, a)));
        }
        IconKind::ValidCheck => {
            // Green circle with white check matching V1.5/icons.py "valid_check"
            let radius = r.width().min(r.height()) * 0.44;
            painter.circle_filled(r.center(), radius, c(0x43, 0xA0, 0x47, a));
            let s = Stroke::new(1.8_f32, c(0xFF, 0xFF, 0xFF, a));
            painter.line_segment([p(r, 0.26, 0.52), p(r, 0.44, 0.70)], s);
            painter.line_segment([p(r, 0.44, 0.70), p(r, 0.76, 0.34)], s);
        }
        IconKind::ReorderPages => {
            // 2x2 page thumbnail cards with bidirectional swap arrows
            let card_fill = c(0xFF, 0xFF, 0xFF, a);
            let active_fill = c(0xBB, 0xDE, 0xFB, a);
            let border = Stroke::new(1.1_f32, ink);
            let active_border = Stroke::new(1.3_f32, blue);

            let tl = Rect::from_min_max(p(r, 0.10, 0.08), p(r, 0.44, 0.48));
            let tr_r = Rect::from_min_max(p(r, 0.56, 0.08), p(r, 0.90, 0.48));
            let bl = Rect::from_min_max(p(r, 0.10, 0.54), p(r, 0.44, 0.92));
            let br = Rect::from_min_max(p(r, 0.56, 0.54), p(r, 0.90, 0.92));

            painter.rect_filled(tl, 1.2, active_fill);
            painter.rect_stroke(tl, 1.2, active_border, egui::StrokeKind::Middle);
            for card in [tr_r, bl] {
                painter.rect_filled(card, 1.2, card_fill);
                painter.rect_stroke(card, 1.2, border, egui::StrokeKind::Middle);
            }
            painter.rect_filled(br, 1.2, c(0xFF, 0xF3, 0xE0, a));
            painter.rect_stroke(br, 1.2, Stroke::new(1.2_f32, c(0xEF, 0x6C, 0x00, a)), egui::StrokeKind::Middle);

            // Diagonal swap arrow between top-left and bottom-right cards
            let swap_col = c(0xD3, 0x2F, 0x2F, a);
            let sw = Stroke::new(1.5_f32, swap_col);
            painter.line_segment([p(r, 0.34, 0.36), p(r, 0.66, 0.66)], sw);
            painter.line_segment([p(r, 0.66, 0.66), p(r, 0.53, 0.67)], sw);
            painter.line_segment([p(r, 0.66, 0.66), p(r, 0.67, 0.53)], sw);
        }
    }
}
