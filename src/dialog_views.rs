//! Modal UI views for `PdfViewerApp` rendered as crisp GPUI centered overlays:
//! - Page Operations (Rotate, Delete, Extract, Insert Empty, Insert from PDF, Crop)
//! - Print Dialog (Windows GDI / background printing)
//! - USB Token PKCS#11 Digital Signing Dialog (single file & batch folder signing)
//! - Text / Sticky Note Annotation Input Dialog
//! - Unsaved Changes Confirmation Dialog

use std::path::PathBuf;

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    input::Input,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::app::PdfViewerApp;
use crate::canvas::ToolKind;
use crate::dialogs::{
    ActiveDialog, InsertPosition, PageOpKind, PaperPreset, PrintDialogState, SignPlacementMode,
    TextAnnotKind,
};
use crate::digital_signing::TextMatchMode;
use crate::icons::IconName;
use crate::printing::{PageRangeMode, PrintDuplex, PrintOrientation, PrintScaling};

impl PdfViewerApp {
    pub(crate) fn render_active_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let dialog = self.active_dialog.as_ref()?;
        let theme = cx.theme();
        let card_bg = theme.background;
        let border = theme.border;
        let fg = theme.foreground;
        let muted = theme.muted_foreground;

        let (title, max_w, body): (&str, f32, AnyElement) = match dialog {
            ActiveDialog::PageOp(st) => {
                let title = match st.kind {
                    PageOpKind::Rotate => "Xoay trang PDF",
                    PageOpKind::Delete => "Xóa trang PDF",
                    PageOpKind::Extract => "Trích xuất trang ra PDF mới",
                    PageOpKind::InsertEmpty => "Chèn trang trắng",
                    PageOpKind::InsertFromPdf => "Chèn trang từ tệp PDF khác",
                    PageOpKind::Crop => "Cắt lề trang (Crop)",
                };
                (title, 440.0, self.render_page_op_body(window, cx))
            }
            ActiveDialog::Print(_) => ("In tài liệu PDF", 520.0, self.render_print_body(window, cx)),
            ActiveDialog::UsbSign(_) => (
                "Ký số USB Token (PKCS#11)",
                580.0,
                self.render_usb_sign_body(window, cx),
            ),
            ActiveDialog::TextAnnot(st) => {
                let title = match st.kind {
                    TextAnnotKind::Typewriter => "Nhập văn bản (Typewriter)",
                    TextAnnotKind::TextBox => "Nhập hộp văn bản (TextBox)",
                    TextAnnotKind::StickyNote => "Thêm ghi chú (Sticky Note)",
                };
                (title, 440.0, self.render_text_annot_body(window, cx))
            }
            ActiveDialog::UnsavedClose(st) => (
                "Tài liệu chưa được lưu",
                400.0,
                self.render_unsaved_close_body(st.tab_idx, st.title.clone(), cx),
            ),
        };

        let _ = (muted, window);

        Some(
            div()
                .id("modal-backdrop")
                .absolute()
                .inset_0()
                .bg(rgba(0x00000088))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, |_, _, _| {
                    // Absorb clicks behind modal
                })
                .child(
                    div()
                        .w(px(max_w))
                        .max_h(px(680.0))
                        .bg(card_bg)
                        .border_1()
                        .border_color(border)
                        .rounded(px(10.0))
                        .shadow_lg()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(
                            div()
                                .w_full()
                                .h(px(42.0))
                                .px(px(14.0))
                                .border_b_1()
                                .border_color(border)
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .text_color(fg)
                                        .child(title.to_owned()),
                                )
                                .child(
                                    Button::new("modal-close-x")
                                        .icon(IconName::X)
                                        .ghost()
                                        .xsmall()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.active_dialog = None;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(div().p(px(14.0)).flex().flex_col().gap(px(10.0)).child(body)),
                ),
        )
    }

    fn render_page_op_body(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(ActiveDialog::PageOp(st)) = self.active_dialog.as_ref() else {
            return div().into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        let kind = st.kind;
        let rotate_deg = st.rotate_deg;
        let insert_count = st.insert_count;
        let insert_pos = st.insert_pos;
        let paper_preset = st.paper_preset;
        let src_pdf_label = st
            .source_pdf_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(Chưa chọn tệp PDF nguồn)".to_owned());

        let mut content = div().flex().flex_col().gap(px(10.0));

        match kind {
            PageOpKind::Rotate | PageOpKind::Delete | PageOpKind::Extract => {
                content = content
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("Phạm vi trang (VD: 1-3, 5 hoặc để trống cho tất cả):"),
                    )
                    .child(Input::new(&st.range_input).small());

                if kind == PageOpKind::Rotate {
                    content = content.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                Button::new("rot-90")
                                    .label("90° phải")
                                    .small()
                                    .when(rotate_deg == 90, |b| b.primary())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(ActiveDialog::PageOp(s)) =
                                            this.active_dialog.as_mut()
                                        {
                                            s.rotate_deg = 90;
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                Button::new("rot-270")
                                    .label("90° trái")
                                    .small()
                                    .when(rotate_deg == -90, |b| b.primary())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(ActiveDialog::PageOp(s)) =
                                            this.active_dialog.as_mut()
                                        {
                                            s.rotate_deg = -90;
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(
                                Button::new("rot-180")
                                    .label("180°")
                                    .small()
                                    .when(rotate_deg == 180, |b| b.primary())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(ActiveDialog::PageOp(s)) =
                                            this.active_dialog.as_mut()
                                        {
                                            s.rotate_deg = 180;
                                            cx.notify();
                                        }
                                    })),
                            ),
                    );
                }
            }
            PageOpKind::InsertEmpty => {
                content = content
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().text_xs().text_color(muted).child("Số lượng trang:"))
                            .child(
                                Button::new("ins-dec")
                                    .label("-")
                                    .xsmall()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(ActiveDialog::PageOp(s)) =
                                            this.active_dialog.as_mut()
                                        {
                                            s.insert_count = s.insert_count.saturating_sub(1).max(1);
                                            cx.notify();
                                        }
                                    })),
                            )
                            .child(div().text_sm().child(format!("{insert_count}")))
                            .child(
                                Button::new("ins-inc")
                                    .label("+")
                                    .xsmall()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(ActiveDialog::PageOp(s)) =
                                            this.active_dialog.as_mut()
                                        {
                                            s.insert_count = (s.insert_count + 1).min(50);
                                            cx.notify();
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().text_xs().text_color(muted).child("Khổ giấy:"))
                            .children([PaperPreset::A4, PaperPreset::Letter, PaperPreset::A3].map(
                                |preset| {
                                    Button::new(("paper-preset", preset as usize))
                                        .label(preset.label())
                                        .xsmall()
                                        .when(paper_preset == preset, |b| b.primary())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(ActiveDialog::PageOp(s)) =
                                                this.active_dialog.as_mut()
                                            {
                                                s.paper_preset = preset;
                                                cx.notify();
                                            }
                                        }))
                                },
                            )),
                    )
                    .child(self.render_insert_pos_selector(insert_pos, cx));
            }
            PageOpKind::InsertFromPdf => {
                content = content
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                Button::new("pick-src-pdf")
                                    .label("Chọn tệp PDF nguồn...")
                                    .small()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.pick_insert_source_pdf(window, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(muted)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(src_pdf_label),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("Phạm vi trang nguồn (VD: 1-3 hoặc để trống = tất cả):"),
                    )
                    .child(Input::new(&st.range_input).small())
                    .child(self.render_insert_pos_selector(insert_pos, cx));
            }
            PageOpKind::Crop => {
                content = content
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("Phạm vi trang cắt lề:"),
                    )
                    .child(Input::new(&st.range_input).small())
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("Lề cắt (mm) — Trên / Dưới / Trái / Phải:"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().flex_1().child(Input::new(&st.crop_top_mm).small()))
                            .child(div().flex_1().child(Input::new(&st.crop_bottom_mm).small()))
                            .child(div().flex_1().child(Input::new(&st.crop_left_mm).small()))
                            .child(div().flex_1().child(Input::new(&st.crop_right_mm).small())),
                    );
            }
        }

        content
            .child(
                div()
                    .pt(px(8.0))
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        Button::new("pageop-cancel")
                            .label("Hủy")
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_dialog = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("pageop-apply")
                            .label("Thực hiện")
                            .primary()
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.execute_page_op_dialog(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_insert_pos_selector(
        &self,
        current: InsertPosition,
        cx: &mut Context<Self>,
    ) -> Div {
        let muted = cx.theme().muted_foreground;
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(div().text_xs().text_color(muted).child("Vị trí:"))
            .children(
                [
                    (InsertPosition::BeforeCurrent, "Trước trang hiện tại"),
                    (InsertPosition::AfterCurrent, "Sau trang hiện tại"),
                    (InsertPosition::AtEnd, "Cuối tài liệu"),
                ]
                .map(|(pos, label)| {
                    Button::new(("ins-pos", pos as usize))
                        .label(label)
                        .xsmall()
                        .when(current == pos, |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(ActiveDialog::PageOp(s)) = this.active_dialog.as_mut() {
                                s.insert_pos = pos;
                                cx.notify();
                            }
                        }))
                }),
            )
    }

    fn render_print_body(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(ActiveDialog::Print(st)) = self.active_dialog.as_ref() else {
            return div().into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let cur_printer = st
            .printers
            .get(st.selected_printer_idx)
            .cloned()
            .unwrap_or_else(|| "(Không tìm thấy máy in)".to_owned());
        let range_mode = st.opts.range_mode;
        let scaling = st.opts.scaling;
        let orientation = st.opts.orientation;
        let duplex = st.opts.duplex;
        let copies = st.opts.copies;
        let grayscale = st.opts.grayscale;
        let is_printing = st.is_printing;
        let status = st.status.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            // Printer picker (cycle through printers + Properties button)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(76.0)).text_xs().text_color(muted).child("Máy in:"))
                    .child(
                        div()
                            .flex_1()
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(5.0))
                            .border_1()
                            .border_color(border)
                            .text_xs()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(cur_printer),
                    )
                    .child(
                        Button::new("printer-next")
                            .label("Đổi máy in")
                            .xsmall()
                            .disabled(st.printers.len() <= 1)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(ActiveDialog::Print(s)) = this.active_dialog.as_mut()
                                    && !s.printers.is_empty()
                                {
                                    s.selected_printer_idx =
                                        (s.selected_printer_idx + 1) % s.printers.len();
                                    s.opts.printer_name =
                                        s.printers[s.selected_printer_idx].clone();
                                    cx.notify();
                                }
                            })),
                    ),
            )
            // Page range
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(76.0)).text_xs().text_color(muted).child("Phạm vi:"))
                    .children(
                        [
                            PageRangeMode::All,
                            PageRangeMode::Current,
                            PageRangeMode::Custom,
                        ]
                        .map(|m| {
                            Button::new(("pr-range", m as usize))
                                .label(PrintDialogState::range_label(m))
                                .xsmall()
                                .when(range_mode == m, |b| b.primary())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(ActiveDialog::Print(s)) =
                                        this.active_dialog.as_mut()
                                    {
                                        s.opts.range_mode = m;
                                        cx.notify();
                                    }
                                }))
                        }),
                    ),
            )
            .when(range_mode == PageRangeMode::Custom, |el| {
                el.child(
                    div()
                        .pl(px(82.0))
                        .child(Input::new(&st.custom_range_input).small()),
                )
            })
            // Copies & Grayscale
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().w(px(76.0)).text_xs().text_color(muted).child("Số bản in:"))
                    .child(
                        Button::new("pr-copy-dec")
                            .label("-")
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(ActiveDialog::Print(s)) = this.active_dialog.as_mut() {
                                    s.opts.copies = s.opts.copies.saturating_sub(1).max(1);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(div().text_xs().child(format!("{copies}")))
                    .child(
                        Button::new("pr-copy-inc")
                            .label("+")
                            .xsmall()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(ActiveDialog::Print(s)) = this.active_dialog.as_mut() {
                                    s.opts.copies = (s.opts.copies + 1).min(99);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(div().w(px(16.0)))
                    .child(
                        Button::new("pr-gray")
                            .label(if grayscale {
                                "☑ In đen trắng"
                            } else {
                                "☐ In đen trắng"
                            })
                            .xsmall()
                            .when(grayscale, |b| b.primary())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(ActiveDialog::Print(s)) = this.active_dialog.as_mut() {
                                    s.opts.grayscale = !s.opts.grayscale;
                                    cx.notify();
                                }
                            })),
                    ),
            )
            // Scaling
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(76.0)).text_xs().text_color(muted).child("Tỷ lệ:"))
                    .children(
                        [
                            PrintScaling::FitToMargins,
                            PrintScaling::ActualSize,
                            PrintScaling::ShrinkOversized,
                        ]
                        .map(|sc| {
                            Button::new(("pr-scale", sc as usize))
                                .label(PrintDialogState::scaling_label(sc))
                                .xsmall()
                                .when(scaling == sc, |b| b.primary())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(ActiveDialog::Print(s)) =
                                        this.active_dialog.as_mut()
                                    {
                                        s.opts.scaling = sc;
                                        cx.notify();
                                    }
                                }))
                        }),
                    ),
            )
            // Orientation
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(76.0)).text_xs().text_color(muted).child("Hướng giấy:"))
                    .children(
                        [
                            PrintOrientation::Auto,
                            PrintOrientation::Portrait,
                            PrintOrientation::Landscape,
                        ]
                        .map(|ori| {
                            Button::new(("pr-ori", ori as usize))
                                .label(PrintDialogState::orientation_label(ori))
                                .xsmall()
                                .when(orientation == ori, |b| b.primary())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(ActiveDialog::Print(s)) =
                                        this.active_dialog.as_mut()
                                    {
                                        s.opts.orientation = ori;
                                        cx.notify();
                                    }
                                }))
                        }),
                    ),
            )
            // Duplex
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(76.0)).text_xs().text_color(muted).child("Hai mặt:"))
                    .children(
                        [PrintDuplex::Auto, PrintDuplex::None, PrintDuplex::LongEdge].map(|dup| {
                            Button::new(("pr-dup", dup as usize))
                                .label(PrintDialogState::duplex_label(dup))
                                .xsmall()
                                .when(duplex == dup, |b| b.primary())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(ActiveDialog::Print(s)) =
                                        this.active_dialog.as_mut()
                                    {
                                        s.opts.duplex = dup;
                                        cx.notify();
                                    }
                                }))
                        }),
                    ),
            )
            .when(!status.is_empty(), |el| {
                el.child(div().text_xs().text_color(muted).child(status))
            })
            .child(
                div()
                    .pt(px(8.0))
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        Button::new("pr-cancel")
                            .label("Đóng")
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_dialog = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("pr-submit")
                            .label(if is_printing { "Đang in..." } else { "In ngay" })
                            .primary()
                            .small()
                            .disabled(is_printing || st.printers.is_empty())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.execute_print_dialog(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_usb_sign_body(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(ActiveDialog::UsbSign(st)) = self.active_dialog.as_ref() else {
            return div().into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border;
        let lib_display = if st.lib_path.is_empty() {
            "(Chưa chọn DLL PKCS#11)".to_owned()
        } else {
            st.lib_path.clone()
        };
        let sig_img_display = if st.sig_image_path.is_empty() {
            "(Chưa chọn ảnh chữ ký PNG/JPG)".to_owned()
        } else {
            st.sig_image_path.clone()
        };
        let cert_display = st
            .certs
            .get(st.selected_cert_idx)
            .map(|c| c.display_name.clone())
            .unwrap_or_else(|| "(Chưa nạp chứng thư số)".to_owned());
        let token_display = st
            .tokens
            .get(st.selected_token_idx)
            .map(|t| t.display_name())
            .unwrap_or_else(|| "Tự động chọn khe cắm đầu tiên".to_owned());
        let placement_mode = st.placement_mode;
        let match_mode = st.match_mode;
        let manual_loc = st.manual_location;
        let is_busy = st.is_busy;
        let can_sign = !is_busy && !st.certs.is_empty() && !st.sig_image_path.is_empty();
        let status = st.status.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            // PKCS#11 library
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(90.0)).text_xs().text_color(muted).child("PKCS#11 DLL:"))
                    .child(
                        div()
                            .flex_1()
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(border)
                            .text_xs()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(lib_display),
                    )
                    .child(
                        Button::new("usb-pick-dll")
                            .label("Chọn DLL...")
                            .xsmall()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pick_pkcs11_dll(window, cx);
                            })),
                    )
                    .child(
                        Button::new("usb-scan-token")
                            .label("Quét Token")
                            .xsmall()
                            .disabled(is_busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.scan_usb_tokens(window, cx);
                            })),
                    ),
            )
            // Token slot info
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(90.0)).text_xs().text_color(muted).child("USB Token:"))
                    .child(div().flex_1().text_xs().child(token_display))
                    .when(st.tokens.len() > 1, |el| {
                        el.child(
                            Button::new("usb-next-token")
                                .label("Đổi Token")
                                .xsmall()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(ActiveDialog::UsbSign(s)) =
                                        this.active_dialog.as_mut()
                                        && !s.tokens.is_empty()
                                    {
                                        s.selected_token_idx =
                                            (s.selected_token_idx + 1) % s.tokens.len();
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            )
            // PIN & Load certs
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(90.0)).text_xs().text_color(muted).child("Mã PIN:"))
                    .child(div().flex_1().child(Input::new(&st.pin_input).small()))
                    .child(
                        Button::new("usb-load-certs")
                            .label("Nạp chứng thư")
                            .primary()
                            .xsmall()
                            .disabled(is_busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.load_usb_certificates(window, cx);
                            })),
                    ),
            )
            // Certificate selector
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(90.0)).text_xs().text_color(muted).child("Chứng thư:"))
                    .child(
                        div()
                            .flex_1()
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(border)
                            .text_xs()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(cert_display),
                    )
                    .when(st.certs.len() > 1, |el| {
                        el.child(
                            Button::new("usb-next-cert")
                                .label("Đổi CTS")
                                .xsmall()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(ActiveDialog::UsbSign(s)) =
                                        this.active_dialog.as_mut()
                                        && !s.certs.is_empty()
                                    {
                                        s.selected_cert_idx =
                                            (s.selected_cert_idx + 1) % s.certs.len();
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            )
            // Signature image
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(90.0)).text_xs().text_color(muted).child("Ảnh chữ ký:"))
                    .child(
                        div()
                            .flex_1()
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(border)
                            .text_xs()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(sig_img_display),
                    )
                    .child(
                        Button::new("usb-pick-img")
                            .label("Chọn ảnh...")
                            .xsmall()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pick_signature_image(window, cx);
                            })),
                    ),
            )
            // Placement mode
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(90.0)).text_xs().text_color(muted).child("Vị trí ký:"))
                    .children(
                        [
                            (SignPlacementMode::ManualClick, "Vẽ trên trang"),
                            (SignPlacementMode::Keyword, "Theo từ khóa"),
                            (SignPlacementMode::BottomRightLastPage, "Góc cuối trang"),
                        ]
                        .map(|(m, label)| {
                            Button::new(("usb-place", m as usize))
                                .label(label)
                                .xsmall()
                                .when(placement_mode == m, |b| b.primary())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(ActiveDialog::UsbSign(s)) =
                                        this.active_dialog.as_mut()
                                    {
                                        s.placement_mode = m;
                                        cx.notify();
                                    }
                                }))
                        }),
                    ),
            )
            .when(placement_mode == SignPlacementMode::ManualClick, |el| {
                let loc_label = match manual_loc {
                    Some((p, r)) => format!(
                        "Đã chọn: Trang {} ({:.0}×{:.0} pt)",
                        p + 1,
                        r.width(),
                        r.height()
                    ),
                    None => "Chưa chọn vùng ký — bấm nút bên phải để vẽ vùng ký trên PDF".to_owned(),
                };
                el.child(
                    div()
                        .pl(px(96.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().flex_1().text_xs().text_color(muted).child(loc_label))
                        .child(
                            Button::new("usb-draw-rect")
                                .label("Chọn vị trí trên PDF")
                                .xsmall()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.begin_place_signature_on_canvas(cx);
                                })),
                        ),
                )
            })
            .when(placement_mode == SignPlacementMode::Keyword, |el| {
                el.child(
                    div()
                        .pl(px(96.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(div().flex_1().child(Input::new(&st.keyword_input).small()))
                        .children(
                            [
                                (TextMatchMode::First, "Đầu"),
                                (TextMatchMode::Last, "Cuối"),
                                (TextMatchMode::All, "Tất cả"),
                            ]
                            .map(|(mm, label)| {
                                Button::new(("usb-kw-mode", mm as usize))
                                    .label(label)
                                    .xsmall()
                                    .when(match_mode == mm, |b| b.primary())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(ActiveDialog::UsbSign(s)) =
                                            this.active_dialog.as_mut()
                                        {
                                            s.match_mode = mm;
                                            cx.notify();
                                        }
                                    }))
                            }),
                        ),
                )
            })
            // Reason & Location
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().w(px(90.0)).text_xs().text_color(muted).child("Lý do / Nơi:"))
                    .child(div().flex_1().child(Input::new(&st.reason_input).small()))
                    .child(div().w(px(140.0)).child(Input::new(&st.location_input).small())),
            )
            .child(div().text_xs().text_color(muted).child(status))
            // Actions
            .child(
                div()
                    .pt(px(8.0))
                    .flex()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        Button::new("usb-batch-sign")
                            .label("Ký hàng loạt nhiều PDF...")
                            .small()
                            .disabled(!can_sign)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.execute_batch_usb_sign(window, cx);
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(
                                Button::new("usb-cancel")
                                    .label("Đóng")
                                    .small()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_dialog = None;
                                        if this.tool == ToolKind::PlaceSignature {
                                            this.tool = ToolKind::Select;
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("usb-sign-now")
                                    .label(if is_busy { "Đang ký..." } else { "Ký tài liệu này" })
                                    .primary()
                                    .small()
                                    .disabled(!can_sign)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.execute_single_usb_sign(window, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_text_annot_body(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(ActiveDialog::TextAnnot(st)) = self.active_dialog.as_ref() else {
            return div().into_any_element();
        };
        let muted = cx.theme().muted_foreground;
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(format!(
                        "Trang {} — Tọa độ ({:.0}, {:.0}) pt · Font: {} {}pt",
                        st.page_index + 1,
                        st.pt.0,
                        st.pt.1,
                        self.tool_style.font_family,
                        self.tool_style.font_size as u32
                    )),
            )
            .child(Input::new(&st.text_input).small())
            .child(
                div()
                    .pt(px(6.0))
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        Button::new("ta-cancel")
                            .label("Hủy")
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_dialog = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("ta-ok")
                            .label("Chèn vào PDF")
                            .primary()
                            .small()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.commit_text_annot_dialog(window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_unsaved_close_body(
        &self,
        tab_idx: usize,
        title: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(div().text_sm().child(format!(
                "Tài liệu \"{title}\" có thay đổi chưa được lưu. Bạn muốn làm gì?"
            )))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        Button::new("unsaved-cancel")
                            .label("Hủy")
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_dialog = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("unsaved-discard")
                            .label("Đóng không lưu")
                            .small()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.active_dialog = None;
                                this.force_close_tab(tab_idx, window, cx);
                            })),
                    )
                    .child(
                        Button::new("unsaved-save")
                            .label("Lưu")
                            .primary()
                            .small()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.active_dialog = None;
                                this.active_tab_idx = tab_idx;
                                this.save_active_tab(false, window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

pub fn default_signed_output_path(orig: Option<&PathBuf>) -> PathBuf {
    match orig {
        Some(p) => {
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document");
            let parent = p.parent().unwrap_or_else(|| std::path::Path::new("."));
            parent.join(format!("{stem}_signed.pdf"))
        }
        None => PathBuf::from("document_signed.pdf"),
    }
}
