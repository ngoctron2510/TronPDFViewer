//! Cross-platform PDF printing engine (Windows native Win32 GDI/winspool + Linux CUPS `lp`).

#[cfg(not(windows))]
use std::fs;
#[cfg(not(windows))]
use std::path::PathBuf;
#[cfg(not(windows))]
use std::process::Command;

#[cfg(not(windows))]
use anyhow::Context;
use anyhow::{Result, anyhow, bail};

use crate::pdf_engine;
use crate::utils::parse_page_range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageRangeMode {
    All,
    Current,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageSubset {
    All,
    OddOnly,
    EvenOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintScaling {
    FitToMargins,
    ActualSize,
    ShrinkOversized,
    CustomPercent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintOrientation {
    Auto,
    Portrait,
    Landscape,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintDuplex {
    Auto,
    None,
    LongEdge,
    ShortEdge,
}

#[derive(Debug, Clone)]
pub struct PrintOptions {
    pub printer_name: String,
    pub range_mode: PageRangeMode,
    pub custom_range: String,
    pub subset: PageSubset,
    pub reverse_order: bool,
    pub copies: u32,
    pub collate: bool,
    pub scaling: PrintScaling,
    pub custom_scale_pct: u32,
    pub orientation: PrintOrientation,
    pub paper_size: String,
    pub duplex: PrintDuplex,
    pub auto_rotate: bool,
    pub auto_center: bool,
    pub print_as_image: bool,
    pub grayscale: bool,
}

impl Default for PrintOptions {
    fn default() -> Self {
        Self {
            printer_name: String::new(),
            range_mode: PageRangeMode::All,
            custom_range: String::new(),
            subset: PageSubset::All,
            reverse_order: false,
            copies: 1,
            collate: true,
            scaling: PrintScaling::FitToMargins,
            custom_scale_pct: 100,
            orientation: PrintOrientation::Auto,
            paper_size: "A4".to_owned(),
            duplex: PrintDuplex::Auto,
            auto_rotate: true,
            auto_center: true,
            print_as_image: false,
            grayscale: false,
        }
    }
}

/// Resolve the final ordered list of 0-based page indices to print.
pub fn resolve_print_pages(
    opts: &PrintOptions,
    current_page: usize,
    total_pages: usize,
) -> Vec<usize> {
    if total_pages == 0 {
        return Vec::new();
    }
    let mut pages: Vec<usize> = match opts.range_mode {
        PageRangeMode::All => (0..total_pages).collect(),
        PageRangeMode::Current => vec![current_page.min(total_pages - 1)],
        PageRangeMode::Custom => parse_page_range(&opts.custom_range, total_pages),
    };
    pages.retain(|&idx| {
        let p1 = idx + 1;
        match opts.subset {
            PageSubset::All => true,
            PageSubset::OddOnly => p1 % 2 == 1,
            PageSubset::EvenOnly => p1 % 2 == 0,
        }
    });
    if opts.reverse_order {
        pages.reverse();
    }
    pages
}

/// List available system printers and the default printer name.
pub fn list_printers() -> (Vec<String>, Option<String>) {
    #[cfg(windows)]
    {
        list_printers_windows()
    }
    #[cfg(not(windows))]
    {
        list_printers_linux()
    }
}

#[cfg(windows)]
unsafe fn wide_ptr_to_string(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len))
    }
}

#[cfg(windows)]
fn list_printers_windows() -> (Vec<String>, Option<String>) {
    use windows_sys::Win32::Graphics::Printing::{
        EnumPrintersW, GetDefaultPrinterW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL,
        PRINTER_INFO_4W,
    };

    let mut printers: Vec<String> = Vec::new();
    let mut default_printer = None;

    // Pure native Win32 EnumPrintersW (level 4) — instant, zero PowerShell/console flash!
    unsafe {
        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        let mut needed: u32 = 0;
        let mut returned: u32 = 0;
        EnumPrintersW(
            flags,
            std::ptr::null(),
            4,
            std::ptr::null_mut(),
            0,
            &mut needed,
            &mut returned,
        );
        if needed > 0 {
            let mut buf = vec![0u8; needed as usize];
            if EnumPrintersW(
                flags,
                std::ptr::null(),
                4,
                buf.as_mut_ptr(),
                needed,
                &mut needed,
                &mut returned,
            ) != 0
            {
                let infos = std::slice::from_raw_parts(
                    buf.as_ptr() as *const PRINTER_INFO_4W,
                    returned as usize,
                );
                for info in infos {
                    let name = wide_ptr_to_string(info.pPrinterName);
                    if !name.is_empty() && !printers.iter().any(|p| p.eq_ignore_ascii_case(&name)) {
                        printers.push(name);
                    }
                }
            }
        }

        // Get default printer via Win32 GetDefaultPrinterW
        let mut def_needed: u32 = 0;
        GetDefaultPrinterW(std::ptr::null_mut(), &mut def_needed);
        if def_needed > 0 {
            let mut buf = vec![0u16; def_needed as usize];
            if GetDefaultPrinterW(buf.as_mut_ptr(), &mut def_needed) != 0 {
                let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let name = String::from_utf16_lossy(&buf[..len]);
                if !name.is_empty() {
                    if !printers.iter().any(|p| p.eq_ignore_ascii_case(&name)) {
                        printers.insert(0, name.clone());
                    }
                    default_printer = Some(name);
                }
            }
        }
    }

    if default_printer.is_none() {
        default_printer = printers.first().cloned();
    }
    (printers, default_printer)
}

/// Open the native Windows printer driver preferences dialog (`DocumentPropertiesW`)
/// and mirror changed orientation / paper size / duplex / copies back into `opts`.
pub fn open_printer_properties(opts: &mut PrintOptions) -> bool {
    #[cfg(windows)]
    {
        if opts.printer_name.trim().is_empty() {
            return false;
        }
        use windows_sys::Win32::Graphics::Gdi::{
            DEVMODEW, DM_COPIES, DM_DUPLEX, DM_ORIENTATION, DM_PAPERSIZE,
        };
        use windows_sys::Win32::Graphics::Printing::{
            ClosePrinter, DocumentPropertiesW, OpenPrinterW,
        };
        const DM_OUT_BUFFER: u32 = 0x0000_0002;
        const DM_IN_PROMPT: u32 = 0x0000_0004;
        let wide_name = to_wide(&opts.printer_name);
        unsafe {
            let mut handle = std::ptr::null_mut();
            if OpenPrinterW(wide_name.as_ptr(), &mut handle, std::ptr::null()) == 0
                || handle.is_null()
            {
                return false;
            }
            let size = DocumentPropertiesW(
                std::ptr::null_mut(),
                handle,
                wide_name.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
            );
            let mut updated = false;
            if size >= std::mem::size_of::<DEVMODEW>() as i32 {
                let mut buf = vec![0u8; size as usize];
                let dm_ptr = buf.as_mut_ptr() as *mut DEVMODEW;
                (*dm_ptr).dmSize = std::mem::size_of::<DEVMODEW>() as u16;
                if DocumentPropertiesW(
                    std::ptr::null_mut(),
                    handle,
                    wide_name.as_ptr(),
                    dm_ptr,
                    std::ptr::null(),
                    DM_OUT_BUFFER,
                ) >= 0
                {
                    let res = DocumentPropertiesW(
                        std::ptr::null_mut(),
                        handle,
                        wide_name.as_ptr(),
                        dm_ptr,
                        dm_ptr as *const DEVMODEW,
                        DM_IN_PROMPT | DM_OUT_BUFFER,
                    );
                    if res == 1 {
                        // IDOK
                        let dm = &*dm_ptr;
                        let fields = dm.dmFields;
                        if (fields & DM_ORIENTATION) != 0 {
                            let orient = dm.Anonymous1.Anonymous1.dmOrientation;
                            opts.orientation = if orient == 2 {
                                PrintOrientation::Landscape
                            } else {
                                PrintOrientation::Portrait
                            };
                        }
                        if (fields & DM_PAPERSIZE) != 0 {
                            opts.paper_size = match dm.Anonymous1.Anonymous1.dmPaperSize {
                                1 => "Letter".to_owned(),
                                5 => "Legal".to_owned(),
                                8 => "A3".to_owned(),
                                9 => "A4".to_owned(),
                                11 => "A5".to_owned(),
                                _ => "auto".to_owned(),
                            };
                        }
                        if (fields & DM_DUPLEX) != 0 {
                            opts.duplex = match dm.dmDuplex {
                                1 => PrintDuplex::None,
                                2 => PrintDuplex::LongEdge,
                                3 => PrintDuplex::ShortEdge,
                                _ => PrintDuplex::Auto,
                            };
                        }
                        if (fields & DM_COPIES) != 0 {
                            opts.copies = (dm.Anonymous1.Anonymous1.dmCopies.max(1)) as u32;
                        }
                        updated = true;
                    }
                }
            }
            ClosePrinter(handle);
            updated
        }
    }
    #[cfg(not(windows))]
    {
        let _ = opts;
        false
    }
}

#[cfg(not(windows))]
fn list_printers_linux() -> (Vec<String>, Option<String>) {
    let mut printers: Vec<String> = Vec::new();
    let mut default_printer = None;

    if let Ok(out) = Command::new("lpstat").arg("-a").output()
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some(name) = line.split_whitespace().next() {
                printers.push(name.to_owned());
            }
        }
    }
    if let Ok(out) = Command::new("lpstat").arg("-d").output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        if let Some(after) = text.split(':').nth(1) {
            let name = after.trim();
            if !name.is_empty() {
                default_printer = Some(name.to_owned());
            }
        }
    }
    if default_printer.is_none() {
        default_printer = printers.first().cloned();
    }
    (printers, default_printer)
}

/// Execute print job on Windows (GDI StretchDIBits) or Linux (CUPS `lp`).
pub fn print_pdf(
    pdf_bytes: &[u8],
    current_page: usize,
    total_pages: usize,
    opts: &PrintOptions,
) -> Result<usize> {
    let pages = resolve_print_pages(opts, current_page, total_pages);
    if pages.is_empty() {
        bail!("Không có trang hợp lệ để in.");
    }
    if opts.printer_name.trim().is_empty() {
        bail!("Vui lòng chọn máy in.");
    }

    #[cfg(windows)]
    {
        print_pdf_windows(pdf_bytes, &pages, opts)
    }
    #[cfg(not(windows))]
    {
        print_pdf_linux(pdf_bytes, &pages, opts)
    }
}

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Whether the physical sheet must be landscape for a page of this size.
/// This is the single source of truth shared by the print dialog preview and the
/// real print job, so both can never disagree.
pub fn target_landscape(page_w: f32, page_h: f32, orientation: PrintOrientation) -> bool {
    match orientation {
        PrintOrientation::Portrait => false,
        PrintOrientation::Landscape => true,
        // Auto: follow the page itself (wide page -> wide sheet).
        PrintOrientation::Auto => page_w > page_h,
    }
}

#[cfg(windows)]
fn paper_dm_id(paper: &str) -> Option<i16> {
    // DMPAPER_* identifiers understood by every Windows printer driver.
    match paper.trim().to_ascii_lowercase().as_str() {
        "letter" => Some(1),
        "legal" => Some(5),
        "a3" => Some(8),
        "a4" => Some(9),
        "a5" => Some(11),
        _ => None, // "auto" -> keep the driver default paper
    }
}

/// Build a driver-validated DEVMODE with the requested paper size and orientation.
#[cfg(windows)]
fn devmode_for(printer: &str, paper: &str, landscape: bool) -> Option<Vec<u8>> {
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, DM_IN_BUFFER, DM_ORIENTATION, DM_OUT_BUFFER, DM_PAPERSIZE, DMORIENT_LANDSCAPE,
        DMORIENT_PORTRAIT,
    };
    use windows_sys::Win32::Graphics::Printing::{
        ClosePrinter, DocumentPropertiesW, OpenPrinterW,
    };

    let device = to_wide(printer);
    unsafe {
        let mut handle = std::ptr::null_mut();
        if OpenPrinterW(device.as_ptr(), &mut handle, std::ptr::null()) == 0 || handle.is_null() {
            return None;
        }
        let size = DocumentPropertiesW(
            std::ptr::null_mut(),
            handle,
            device.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null(),
            0,
        );
        let mut result = None;
        if size >= std::mem::size_of::<DEVMODEW>() as i32 {
            let mut buf = vec![0u8; size as usize];
            let dm_ptr = buf.as_mut_ptr() as *mut DEVMODEW;
            (*dm_ptr).dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            // 1. Fill the driver's current defaults.
            if DocumentPropertiesW(
                std::ptr::null_mut(),
                handle,
                device.as_ptr(),
                dm_ptr,
                std::ptr::null(),
                DM_OUT_BUFFER,
            ) >= 0
            {
                // 2. Apply the requested orientation (and paper size when not Auto).
                (*dm_ptr).dmFields |= DM_ORIENTATION;
                (*dm_ptr).Anonymous1.Anonymous1.dmOrientation = if landscape {
                    DMORIENT_LANDSCAPE as i16
                } else {
                    DMORIENT_PORTRAIT as i16
                };
                if let Some(paper_id) = paper_dm_id(paper) {
                    (*dm_ptr).dmFields |= DM_PAPERSIZE;
                    (*dm_ptr).Anonymous1.Anonymous1.dmPaperSize = paper_id;
                }
                // 3. Let the driver validate/merge the result for this device.
                if DocumentPropertiesW(
                    std::ptr::null_mut(),
                    handle,
                    device.as_ptr(),
                    dm_ptr,
                    dm_ptr as *const DEVMODEW,
                    DM_IN_BUFFER | DM_OUT_BUFFER,
                ) >= 0
                {
                    result = Some(buf);
                }
            }
        }
        ClosePrinter(handle);
        result
    }
}

#[cfg(windows)]
fn print_pdf_windows(pdf_bytes: &[u8], pages: &[usize], opts: &PrintOptions) -> Result<usize> {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDCW, DEVMODEW, DIB_RGB_COLORS, DeleteDC,
        GetDeviceCaps, HORZRES, LOGPIXELSX, LOGPIXELSY, ResetDCW, SRCCOPY, StretchDIBits, VERTRES,
    };
    use windows_sys::Win32::Storage::Xps::{DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};

    let driver = to_wide("WINSPOOL");
    let device = to_wide(&opts.printer_name);
    let doc_name = to_wide("Tron PDF Viewer Document");

    let page_infos = pdf_engine::get_page_infos(pdf_bytes)?;
    let copies = opts.copies.max(1);

    // Resolve the full print order up-front so the sheet orientation can follow each page.
    let mut order: Vec<usize> = Vec::with_capacity(pages.len() * copies as usize);
    if opts.collate {
        for _ in 0..copies {
            order.extend(pages.iter().copied());
        }
    } else {
        for &pno in pages {
            for _ in 0..copies {
                order.push(pno);
            }
        }
    }

    // Create the printer DC already configured for the first page's paper + orientation,
    // instead of silently using the driver's default (usually portrait) setup.
    let first_pno = order.first().copied().unwrap_or(0);
    let first_land = page_infos
        .get(first_pno)
        .map(|p| target_landscape(p.width_pt, p.height_pt, opts.orientation))
        .unwrap_or(false);
    let devmode = devmode_for(&opts.printer_name, &opts.paper_size, first_land);
    let init_dm = devmode
        .as_ref()
        .map(|b| b.as_ptr() as *const DEVMODEW)
        .unwrap_or(std::ptr::null());

    unsafe {
        let mut hdc = CreateDCW(driver.as_ptr(), device.as_ptr(), std::ptr::null(), init_dm);
        if hdc.is_null() {
            bail!(
                "Không thể kết nối tới máy in '{}'.",
                opts.printer_name
            );
        }
        let mut orientation_supported = devmode.is_some();
        let mut current_land = if orientation_supported {
            Some(first_land)
        } else {
            None
        };

        let di = DOCINFOW {
            cbSize: std::mem::size_of::<DOCINFOW>() as i32,
            lpszDocName: doc_name.as_ptr(),
            lpszOutput: std::ptr::null(),
            lpszDatatype: std::ptr::null(),
            fwType: 0,
        };

        let job_id = StartDocW(hdc, &di);
        if job_id <= 0 {
            DeleteDC(hdc);
            bail!("Không thể khởi tạo lệnh in tới '{}'.", opts.printer_name);
        }

        let mut printed_count = 0usize;

        for pno in order {
            let pinfo = page_infos
                .get(pno)
                .ok_or_else(|| anyhow!("Page {pno} missing"))?;

            // Switch the physical sheet orientation when it differs from the previous page.
            let want_land = target_landscape(pinfo.width_pt, pinfo.height_pt, opts.orientation);
            if orientation_supported && current_land != Some(want_land) {
                if let Some(dm) = devmode_for(&opts.printer_name, &opts.paper_size, want_land) {
                    let new_hdc = ResetDCW(hdc, dm.as_ptr() as *const DEVMODEW);
                    if !new_hdc.is_null() {
                        hdc = new_hdc;
                        current_land = Some(want_land);
                    }
                } else {
                    orientation_supported = false;
                }
            }

            // Device metrics must be re-read after a ResetDC (sheet W/H swap).
            let dev_w = GetDeviceCaps(hdc, HORZRES as i32).max(100);
            let dev_h = GetDeviceCaps(hdc, VERTRES as i32).max(100);
            let dpi_x = GetDeviceCaps(hdc, LOGPIXELSX as i32).max(72) as f32;
            let dpi_y = GetDeviceCaps(hdc, LOGPIXELSY as i32).max(72) as f32;
            // Render at crisp print resolution: one shared scale factor keeps the page
            // aspect ratio intact (independent per-axis clamps would distort large pages).
            const RENDER_SCALE: f32 = 2.5;
            const MAX_RENDER_SIDE: f32 = 2400.0;
            let pw_pt = pinfo.width_pt.max(1.0);
            let ph_pt = pinfo.height_pt.max(1.0);
            let fit = (MAX_RENDER_SIDE / pw_pt)
                .min(MAX_RENDER_SIDE / ph_pt)
                .min(RENDER_SCALE);
            let rw = ((pw_pt * fit).round() as u32).max(200);
            let rh = ((ph_pt * fit).round() as u32).max(200);
            let rendered = pdf_engine::render_page_rgba(pdf_bytes, pno, rw, rh)?;

            // Convert RGBA -> BGRA for Windows DIB (with optional grayscale conversion)
            let mut bgra = rendered.rgba;
            for px in bgra.chunks_exact_mut(4) {
                if opts.grayscale {
                    let gray = ((0.299 * px[0] as f32)
                        + (0.587 * px[1] as f32)
                        + (0.114 * px[2] as f32))
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    px[0] = gray;
                    px[1] = gray;
                    px[2] = gray;
                } else {
                    px.swap(0, 2);
                }
            }

            // Compute destination rectangle on printer DC
            let (dest_w, dest_h) = match opts.scaling {
                PrintScaling::ActualSize => (
                    (pinfo.width_pt / 72.0 * dpi_x).round() as i32,
                    (pinfo.height_pt / 72.0 * dpi_y).round() as i32,
                ),
                PrintScaling::CustomPercent => {
                    let f = opts.custom_scale_pct.clamp(10, 400) as f32 / 100.0;
                    (
                        (pinfo.width_pt / 72.0 * dpi_x * f).round() as i32,
                        (pinfo.height_pt / 72.0 * dpi_y * f).round() as i32,
                    )
                }
                PrintScaling::ShrinkOversized => {
                    let nat_w = pinfo.width_pt / 72.0 * dpi_x;
                    let nat_h = pinfo.height_pt / 72.0 * dpi_y;
                    let s = (dev_w as f32 / nat_w).min(dev_h as f32 / nat_h).min(1.0);
                    ((nat_w * s).round() as i32, (nat_h * s).round() as i32)
                }
                PrintScaling::FitToMargins => {
                    let s = (dev_w as f32 / rendered.width as f32)
                        .min(dev_h as f32 / rendered.height as f32);
                    (
                        (rendered.width as f32 * s).round() as i32,
                        (rendered.height as f32 * s).round() as i32,
                    )
                }
            };
            let dest_x = if opts.auto_center {
                (dev_w - dest_w) / 2
            } else {
                0
            };
            let dest_y = if opts.auto_center {
                (dev_h - dest_h) / 2
            } else {
                0
            };

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: rendered.width as i32,
                    biHeight: -(rendered.height as i32), // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed()],
            };

            if StartPage(hdc) <= 0 {
                bail!("StartPage thất bại ở trang {}", pno + 1);
            }
            StretchDIBits(
                hdc,
                dest_x,
                dest_y,
                dest_w,
                dest_h,
                0,
                0,
                rendered.width as i32,
                rendered.height as i32,
                bgra.as_ptr() as *const _,
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            EndPage(hdc);
            printed_count += 1;
        }

        EndDoc(hdc);
        DeleteDC(hdc);
        Ok(printed_count)
    }
}

#[cfg(not(windows))]
fn print_pdf_linux(pdf_bytes: &[u8], pages: &[usize], opts: &PrintOptions) -> Result<usize> {
    let subset_pdf = pdf_engine::extract_pages(pdf_bytes, pages)?;
    let tmp: PathBuf = std::env::temp_dir().join(format!(
        "tron_print_{}.pdf",
        uuid::Uuid::new_v4().simple()
    ));
    fs::write(&tmp, &subset_pdf).context("Không thể tạo tệp tạm để in")?;

    let mut cmd = Command::new("lp");
    cmd.arg("-d").arg(&opts.printer_name);
    cmd.arg("-n").arg(opts.copies.max(1).to_string());
    if opts.collate {
        cmd.arg("-o").arg("Collate=True");
    }
    // Auto follows the first printed page so a landscape PDF is not forced onto a
    // portrait sheet (which used to shrink the content into the middle of the page).
    let auto_landscape = pdf_engine::get_page_infos(&subset_pdf)
        .ok()
        .and_then(|infos| infos.first().map(|p| p.width_pt > p.height_pt))
        .unwrap_or(false);
    let landscape = match opts.orientation {
        PrintOrientation::Portrait => false,
        PrintOrientation::Landscape => true,
        PrintOrientation::Auto => auto_landscape,
    };
    cmd.arg("-o").arg(if landscape { "landscape" } else { "portrait" });
    match opts.duplex {
        PrintDuplex::None => {
            cmd.arg("-o").arg("sides=one-sided");
        }
        PrintDuplex::LongEdge => {
            cmd.arg("-o").arg("sides=two-sided-long-edge");
        }
        PrintDuplex::ShortEdge => {
            cmd.arg("-o").arg("sides=two-sided-short-edge");
        }
        PrintDuplex::Auto => {}
    }
    if !opts.paper_size.eq_ignore_ascii_case("auto") && !opts.paper_size.trim().is_empty() {
        cmd.arg("-o").arg(format!("media={}", opts.paper_size.trim()));
    }
    if opts.grayscale {
        cmd.arg("-o").arg("ColorModel=Gray");
    }
    match opts.scaling {
        PrintScaling::FitToMargins | PrintScaling::ShrinkOversized => {
            cmd.arg("-o").arg("fit-to-page");
        }
        PrintScaling::CustomPercent => {
            let pct = opts.custom_scale_pct.clamp(10, 400);
            cmd.arg("-o").arg(format!("scaling={pct}"));
        }
        PrintScaling::ActualSize => {}
    }
    cmd.arg(&tmp);

    let output = cmd.output().context("Không thể gọi lệnh in `lp` (CUPS)")?;
    let _ = fs::remove_file(&tmp);
    if !output.status.success() {
        bail!(
            "Lệnh in `lp` báo lỗi: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(pages.len() * (opts.copies.max(1) as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orientation_auto_follows_the_page_being_printed() {
        // Auto: a wide page must go onto a wide sheet (this was the portrait-print bug).
        assert!(target_landscape(841.89, 595.28, PrintOrientation::Auto));
        assert!(!target_landscape(595.28, 841.89, PrintOrientation::Auto));
        // Large custom media boxes (e.g. 84.96 x 60.62 cm) are detected as landscape too.
        assert!(target_landscape(2408.0, 1718.0, PrintOrientation::Auto));
        // Explicit user choices always win over the page shape.
        assert!(!target_landscape(841.89, 595.28, PrintOrientation::Portrait));
        assert!(target_landscape(595.28, 841.89, PrintOrientation::Landscape));
    }

    #[test]
    fn native_list_printers_runs_without_console() {
        let (printers, def) = list_printers();
        if let Some(d) = def {
            assert!(
                printers.iter().any(|p| p.eq_ignore_ascii_case(&d)),
                "default printer {d:?} should be present in printer list"
            );
        }
    }
}
