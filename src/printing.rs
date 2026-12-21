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
    /// Full driver-validated `DEVMODEW` buffer (`dmSize + dmDriverExtra`) captured from
    /// the printer's native `Thuộc tính...` (`DocumentPropertiesW`) dialog for `(printer_name, bytes)`.
    /// Preserves vendor-specific private settings (Canon UFR II/PCL6, Ricoh, HP, etc.).
    pub driver_devmode: Option<(String, Vec<u8>)>,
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
            driver_devmode: None,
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

/// Eight-byte aligned buffer holding a Win32 `DEVMODEW` plus its driver-private `dmDriverExtra` tail.
#[cfg(windows)]
struct AlignedDevMode {
    words: Vec<u64>,
    byte_len: usize,
}

#[cfg(windows)]
impl AlignedDevMode {
    fn zeroed(byte_len: usize) -> Self {
        let word_len = byte_len.div_ceil(8).max(1);
        Self {
            words: vec![0u64; word_len],
            byte_len,
        }
    }

    fn from_bytes(bytes: &[u8]) -> Self {
        let mut s = Self::zeroed(bytes.len());
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), s.words.as_mut_ptr() as *mut u8, bytes.len());
        }
        s
    }

    fn as_ptr(&self) -> *const windows_sys::Win32::Graphics::Gdi::DEVMODEW {
        self.words.as_ptr() as *const windows_sys::Win32::Graphics::Gdi::DEVMODEW
    }

    fn as_mut_ptr(&mut self) -> *mut windows_sys::Win32::Graphics::Gdi::DEVMODEW {
        self.words.as_mut_ptr() as *mut windows_sys::Win32::Graphics::Gdi::DEVMODEW
    }

    fn to_bytes(&self) -> Vec<u8> {
        unsafe {
            std::slice::from_raw_parts(self.words.as_ptr() as *const u8, self.byte_len).to_vec()
        }
    }
}

#[cfg(windows)]
fn paper_size_to_dmpaper(paper_size: &str) -> Option<i16> {
    match paper_size.trim().to_ascii_lowercase().as_str() {
        "letter" => Some(1), // DMPAPER_LETTER
        "legal" => Some(5),  // DMPAPER_LEGAL
        "a3" => Some(8),     // DMPAPER_A3
        "a4" => Some(9),     // DMPAPER_A4
        "a5" => Some(11),    // DMPAPER_A5
        _ => None,
    }
}

#[cfg(windows)]
fn dmpaper_to_paper_size(code: i16) -> String {
    match code {
        1 => "Letter".to_owned(),
        5 => "Legal".to_owned(),
        8 => "A3".to_owned(),
        9 => "A4".to_owned(),
        11 => "A5".to_owned(),
        _ => "auto".to_owned(),
    }
}

#[cfg(windows)]
unsafe fn apply_opts_to_devmode(
    dm: &mut windows_sys::Win32::Graphics::Gdi::DEVMODEW,
    opts: &PrintOptions,
    resolved_orient: Option<PrintOrientation>,
    force_single_copy: bool,
) {
    use windows_sys::Win32::Graphics::Gdi::{
        DM_COLLATE, DM_COLOR, DM_COPIES, DM_DUPLEX, DM_ORIENTATION, DM_PAPERLENGTH, DM_PAPERSIZE,
        DM_PAPERWIDTH,
    };
    const DMORIENT_PORTRAIT_VAL: i16 = 1;
    const DMORIENT_LANDSCAPE_VAL: i16 = 2;
    const DMDUP_SIMPLEX_VAL: i16 = 1;
    const DMDUP_VERTICAL_VAL: i16 = 2;
    const DMDUP_HORIZONTAL_VAL: i16 = 3;
    const DMCOLOR_MONOCHROME_VAL: i16 = 1;

    // 1. Duplex (1 = Simplex, 2 = Long-Edge / Vertical, 3 = Short-Edge / Horizontal)
    match opts.duplex {
        PrintDuplex::None => {
            dm.dmDuplex = DMDUP_SIMPLEX_VAL;
            dm.dmFields |= DM_DUPLEX;
        }
        PrintDuplex::LongEdge => {
            dm.dmDuplex = DMDUP_VERTICAL_VAL;
            dm.dmFields |= DM_DUPLEX;
        }
        PrintDuplex::ShortEdge => {
            dm.dmDuplex = DMDUP_HORIZONTAL_VAL;
            dm.dmFields |= DM_DUPLEX;
        }
        PrintDuplex::Auto => {}
    }

    // 2. Orientation
    match resolved_orient.unwrap_or(opts.orientation) {
        PrintOrientation::Portrait => {
            dm.Anonymous1.Anonymous1.dmOrientation = DMORIENT_PORTRAIT_VAL;
            dm.dmFields |= DM_ORIENTATION;
        }
        PrintOrientation::Landscape => {
            dm.Anonymous1.Anonymous1.dmOrientation = DMORIENT_LANDSCAPE_VAL;
            dm.dmFields |= DM_ORIENTATION;
        }
        PrintOrientation::Auto => {}
    }

    // 3. Paper size (clear custom length/width flags so driver honors standard paper code)
    if let Some(paper_code) = paper_size_to_dmpaper(&opts.paper_size) {
        dm.Anonymous1.Anonymous1.dmPaperSize = paper_code;
        dm.Anonymous1.Anonymous1.dmPaperLength = 0;
        dm.Anonymous1.Anonymous1.dmPaperWidth = 0;
        dm.dmFields = (dm.dmFields & !(DM_PAPERLENGTH | DM_PAPERWIDTH)) | DM_PAPERSIZE;
    }

    // 4. Grayscale / Monochrome hardware hint
    if opts.grayscale {
        dm.dmColor = DMCOLOR_MONOCHROME_VAL;
        dm.dmFields |= DM_COLOR;
    }

    // 5. Copies & Collate
    let target_copies = if force_single_copy {
        1i16
    } else {
        opts.copies.clamp(1, 999) as i16
    };
    dm.Anonymous1.Anonymous1.dmCopies = target_copies;
    dm.dmFields |= DM_COPIES;
    dm.dmCollate = if opts.collate { 1 } else { 0 };
    dm.dmFields |= DM_COLLATE;
}

/// Read the selected printer's current default paper size and duplex setting from Windows
/// so the Print Dialog starts synchronized with the printer's Printing Preferences.
pub fn sync_printer_defaults(opts: &mut PrintOptions) {
    #[cfg(windows)]
    {
        if opts.printer_name.trim().is_empty() {
            return;
        }
        use windows_sys::Win32::Graphics::Gdi::{DEVMODEW, DM_DUPLEX, DM_PAPERSIZE};
        use windows_sys::Win32::Graphics::Printing::{
            ClosePrinter, DocumentPropertiesW, OpenPrinterW,
        };
        const DM_OUT_BUFFER: u32 = 0x0000_0002;

        let wide_name = to_wide(&opts.printer_name);
        unsafe {
            let mut handle = std::ptr::null_mut();
            if OpenPrinterW(wide_name.as_ptr(), &mut handle, std::ptr::null()) == 0
                || handle.is_null()
            {
                return;
            }
            let size = DocumentPropertiesW(
                std::ptr::null_mut(),
                handle,
                wide_name.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
            );
            if size >= std::mem::size_of::<DEVMODEW>() as i32 {
                let mut aligned = AlignedDevMode::zeroed(size as usize);
                (*aligned.as_mut_ptr()).dmSize = std::mem::size_of::<DEVMODEW>() as u16;
                if DocumentPropertiesW(
                    std::ptr::null_mut(),
                    handle,
                    wide_name.as_ptr(),
                    aligned.as_mut_ptr(),
                    std::ptr::null(),
                    DM_OUT_BUFFER,
                ) >= 0
                {
                    let dm = &*aligned.as_ptr();
                    if (dm.dmFields & DM_DUPLEX) != 0 {
                        opts.duplex = match dm.dmDuplex {
                            1 => PrintDuplex::None,
                            2 => PrintDuplex::LongEdge,
                            3 => PrintDuplex::ShortEdge,
                            _ => PrintDuplex::Auto,
                        };
                    }
                    if (dm.dmFields & DM_PAPERSIZE) != 0 {
                        let ps = dmpaper_to_paper_size(dm.Anonymous1.Anonymous1.dmPaperSize);
                        if ps != "auto" {
                            opts.paper_size = ps;
                        }
                    }
                }
            }
            ClosePrinter(handle);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = opts;
    }
}

/// Build a full driver-validated `DEVMODEW` buffer (`dmSize + dmDriverExtra`) for `opts`.
///
/// Crucially calls `DocumentPropertiesW(..., DM_IN_BUFFER | DM_OUT_BUFFER)` after modifying
/// `dmDuplex` / `dmOrientation` / `dmPaperSize` / `dmColor` so enterprise printer drivers
/// (Canon UFR II / PCL6, Ricoh, Konica Minolta, HP UPD, etc.) synchronize the public duplex
/// setting into their private `dmDriverExtra` bytes before `CreateDCW` is invoked.
#[cfg(windows)]
fn build_printer_devmode_windows(
    opts: &PrintOptions,
    resolved_orient: Option<PrintOrientation>,
    force_single_copy: bool,
) -> Option<AlignedDevMode> {
    use windows_sys::Win32::Graphics::Gdi::{DEVMODEW, DM_DUPLEX};
    use windows_sys::Win32::Graphics::Printing::{
        ClosePrinter, DocumentPropertiesW, OpenPrinterW,
    };
    const DM_OUT_BUFFER: u32 = 0x0000_0002;
    const DM_IN_BUFFER: u32 = 0x0000_0008;

    let wide_name = to_wide(&opts.printer_name);
    unsafe {
        let mut handle = std::ptr::null_mut();
        if OpenPrinterW(wide_name.as_ptr(), &mut handle, std::ptr::null()) == 0 || handle.is_null()
        {
            return None;
        }
        let size = DocumentPropertiesW(
            std::ptr::null_mut(),
            handle,
            wide_name.as_ptr(),
            std::ptr::null_mut(),
            std::ptr::null(),
            0,
        );
        if size < std::mem::size_of::<DEVMODEW>() as i32 {
            ClosePrinter(handle);
            return None;
        }
        let byte_len = size as usize;

        // Start from the user's `Thuộc tính...` DEVMODEW buffer if it belongs to the same printer;
        // otherwise fetch the printer's full default DEVMODEW (public + private dmDriverExtra).
        let mut aligned = if let Some((ref saved_printer, ref saved_bytes)) = opts.driver_devmode
            && saved_printer.eq_ignore_ascii_case(&opts.printer_name)
            && saved_bytes.len() == byte_len
        {
            AlignedDevMode::from_bytes(saved_bytes)
        } else {
            let mut fresh = AlignedDevMode::zeroed(byte_len);
            (*fresh.as_mut_ptr()).dmSize = std::mem::size_of::<DEVMODEW>() as u16;
            if DocumentPropertiesW(
                std::ptr::null_mut(),
                handle,
                wide_name.as_ptr(),
                fresh.as_mut_ptr(),
                std::ptr::null(),
                DM_OUT_BUFFER,
            ) < 0
            {
                ClosePrinter(handle);
                return None;
            }
            fresh
        };

        apply_opts_to_devmode(
            &mut *aligned.as_mut_ptr(),
            opts,
            resolved_orient,
            force_single_copy,
        );

        // Ask the printer driver to validate and sync public fields (especially dmDuplex!)
        // into its private dmDriverExtra structure.
        let mut merged = AlignedDevMode::from_bytes(&aligned.to_bytes());
        let merge_rc = DocumentPropertiesW(
            std::ptr::null_mut(),
            handle,
            wide_name.as_ptr(),
            merged.as_mut_ptr(),
            aligned.as_ptr(),
            DM_IN_BUFFER | DM_OUT_BUFFER,
        );
        ClosePrinter(handle);

        let mut final_dm = if merge_rc >= 0 { merged } else { aligned };
        // Ensure explicit duplex choice stays set on public DEVMODEW as well
        match opts.duplex {
            PrintDuplex::None => {
                (*final_dm.as_mut_ptr()).dmDuplex = 1;
                (*final_dm.as_mut_ptr()).dmFields |= DM_DUPLEX;
            }
            PrintDuplex::LongEdge => {
                (*final_dm.as_mut_ptr()).dmDuplex = 2;
                (*final_dm.as_mut_ptr()).dmFields |= DM_DUPLEX;
            }
            PrintDuplex::ShortEdge => {
                (*final_dm.as_mut_ptr()).dmDuplex = 3;
                (*final_dm.as_mut_ptr()).dmFields |= DM_DUPLEX;
            }
            PrintDuplex::Auto => {}
        }
        Some(final_dm)
    }
}

/// Open the native Windows printer driver preferences dialog (`DocumentPropertiesW`)
/// pre-populated with `opts`, preserve the returned full `DEVMODEW` (`dmSize + dmDriverExtra`),
/// and mirror changed orientation / paper size / duplex / copies / grayscale back into `opts`.
pub fn open_printer_properties(opts: &mut PrintOptions) -> bool {
    #[cfg(windows)]
    {
        if opts.printer_name.trim().is_empty() {
            return false;
        }
        use windows_sys::Win32::Graphics::Gdi::{
            DEVMODEW, DM_COLLATE, DM_COLOR, DM_COPIES, DM_DUPLEX, DM_ORIENTATION, DM_PAPERSIZE,
        };
        use windows_sys::Win32::Graphics::Printing::{
            ClosePrinter, DocumentPropertiesW, OpenPrinterW,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
        const DM_OUT_BUFFER: u32 = 0x0000_0002;
        const DM_IN_PROMPT: u32 = 0x0000_0004;
        const DM_IN_BUFFER: u32 = 0x0000_0008;

        let wide_name = to_wide(&opts.printer_name);
        unsafe {
            let parent_hwnd = GetForegroundWindow();
            let mut handle = std::ptr::null_mut();
            if OpenPrinterW(wide_name.as_ptr(), &mut handle, std::ptr::null()) == 0
                || handle.is_null()
            {
                return false;
            }
            let size = DocumentPropertiesW(
                parent_hwnd,
                handle,
                wide_name.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
            );
            let mut updated = false;
            if size >= std::mem::size_of::<DEVMODEW>() as i32 {
                let byte_len = size as usize;
                let mut in_dm = if let Some((ref saved_printer, ref saved_bytes)) = opts.driver_devmode
                    && saved_printer.eq_ignore_ascii_case(&opts.printer_name)
                    && saved_bytes.len() == byte_len
                {
                    AlignedDevMode::from_bytes(saved_bytes)
                } else {
                    let mut fresh = AlignedDevMode::zeroed(byte_len);
                    (*fresh.as_mut_ptr()).dmSize = std::mem::size_of::<DEVMODEW>() as u16;
                    if DocumentPropertiesW(
                        parent_hwnd,
                        handle,
                        wide_name.as_ptr(),
                        fresh.as_mut_ptr(),
                        std::ptr::null(),
                        DM_OUT_BUFFER,
                    ) < 0
                    {
                        ClosePrinter(handle);
                        return false;
                    }
                    fresh
                };

                // Pre-apply current dialog options into `in_dm` and let driver merge before prompting
                apply_opts_to_devmode(&mut *in_dm.as_mut_ptr(), opts, None, false);
                let mut merged_in = AlignedDevMode::from_bytes(&in_dm.to_bytes());
                if DocumentPropertiesW(
                    parent_hwnd,
                    handle,
                    wide_name.as_ptr(),
                    merged_in.as_mut_ptr(),
                    in_dm.as_ptr(),
                    DM_IN_BUFFER | DM_OUT_BUFFER,
                ) >= 0
                {
                    in_dm = merged_in;
                }

                let mut out_dm = AlignedDevMode::from_bytes(&in_dm.to_bytes());
                let res = DocumentPropertiesW(
                    parent_hwnd,
                    handle,
                    wide_name.as_ptr(),
                    out_dm.as_mut_ptr(),
                    in_dm.as_ptr(),
                    DM_IN_BUFFER | DM_IN_PROMPT | DM_OUT_BUFFER,
                );
                if res == 1 {
                    // IDOK: mirror public fields AND store full private DEVMODEW buffer for printing!
                    let dm = &*out_dm.as_ptr();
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
                        opts.paper_size = dmpaper_to_paper_size(dm.Anonymous1.Anonymous1.dmPaperSize);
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
                    if (fields & DM_COLLATE) != 0 {
                        opts.collate = dm.dmCollate != 0;
                    }
                    if (fields & DM_COLOR) != 0 {
                        opts.grayscale = dm.dmColor == 1;
                    }
                    opts.driver_devmode = Some((opts.printer_name.clone(), out_dm.to_bytes()));
                    updated = true;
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

#[cfg(windows)]
fn rotate_bgra_90_cw(src: &[u8], w: usize, h: usize) -> (Vec<u8>, usize, usize) {
    let nw = h;
    let nh = w;
    let mut dst = vec![0u8; nw * nh * 4];
    for y in 0..h {
        for x in 0..w {
            let nx = h - 1 - y;
            let ny = x;
            let si = (y * w + x) * 4;
            let di = (ny * nw + nx) * 4;
            dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
        }
    }
    (dst, nw, nh)
}

#[cfg(windows)]
fn print_pdf_windows(pdf_bytes: &[u8], pages: &[usize], opts: &PrintOptions) -> Result<usize> {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateDCW, DIB_RGB_COLORS, DeleteDC, GetDeviceCaps,
        HORZRES, LOGPIXELSX, LOGPIXELSY, SRCCOPY, StretchDIBits, VERTRES,
    };
    use windows_sys::Win32::Storage::Xps::{DOCINFOW, EndDoc, EndPage, StartDocW, StartPage};

    let driver = to_wide("WINSPOOL");
    let device = to_wide(&opts.printer_name);
    let doc_name = to_wide("Tron PDF Viewer Document");

    let page_infos = pdf_engine::get_page_infos(pdf_bytes)?;

    // When Orientation is Auto and Auto-Rotate is enabled, if ALL selected pages share the same
    // orientation (e.g. all landscape), orient the printer DEVMODEW to match so duplex binding
    // (LongEdge / ShortEdge) matches the document naturally; mixed documents rotate per page bitmap.
    let resolved_orient = if opts.orientation == PrintOrientation::Auto && opts.auto_rotate {
        let all_landscape = pages
            .iter()
            .filter_map(|&p| page_infos.get(p))
            .all(|pi| pi.width_pt > pi.height_pt);
        let all_portrait = pages
            .iter()
            .filter_map(|&p| page_infos.get(p))
            .all(|pi| pi.width_pt <= pi.height_pt);
        if all_landscape {
            Some(PrintOrientation::Landscape)
        } else if all_portrait {
            Some(PrintOrientation::Portrait)
        } else {
            None
        }
    } else {
        Some(opts.orientation)
    };

    let devmode_buf = build_printer_devmode_windows(opts, resolved_orient, true);

    unsafe {
        let dm_ptr = devmode_buf
            .as_ref()
            .map(|b| b.as_ptr())
            .unwrap_or(std::ptr::null());
        let mut hdc = CreateDCW(driver.as_ptr(), device.as_ptr(), std::ptr::null(), dm_ptr);
        if hdc.is_null() && !dm_ptr.is_null() {
            hdc = CreateDCW(
                driver.as_ptr(),
                device.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
            );
        }
        if hdc.is_null() {
            bail!(
                "Không thể kết nối tới máy in '{}'.",
                opts.printer_name
            );
        }

        let dev_w = GetDeviceCaps(hdc, HORZRES as i32).max(100);
        let dev_h = GetDeviceCaps(hdc, VERTRES as i32).max(100);
        let dpi_x = GetDeviceCaps(hdc, LOGPIXELSX as i32).max(72) as f32;
        let dpi_y = GetDeviceCaps(hdc, LOGPIXELSY as i32).max(72) as f32;
        let dc_is_landscape = dev_w > dev_h;

        let di = DOCINFOW {
            cbSize: std::mem::size_of::<DOCINFOW>() as i32,
            lpszDocName: doc_name.as_ptr(),
            lpszOutput: std::ptr::null(),
            lpszDatatype: std::ptr::null(),
            fwType: 0,
        };

        let mut printed_count = 0usize;
        let copies = opts.copies.max(1);

        let print_one = |pno: usize| -> Result<()> {
            let pinfo = page_infos
                .get(pno)
                .ok_or_else(|| anyhow!("Page {pno} missing"))?;
            // Render at crisp ~288 DPI print resolution (capped at 3600px to keep memory fast)
            let render_scale = 4.0_f32;
            let rw = ((pinfo.width_pt * render_scale).round() as u32).clamp(200, 3600);
            let rh = ((pinfo.height_pt * render_scale).round() as u32).clamp(200, 3600);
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

            let mut img_w = rendered.width;
            let mut img_h = rendered.height;
            let mut eff_w_pt = pinfo.width_pt;
            let mut eff_h_pt = pinfo.height_pt;

            // Auto-rotate mismatched pages in mixed-orientation documents without calling ResetDCW
            // mid-job (calling ResetDCW between front & back ejects duplex sheets single-sided).
            let page_is_landscape = pinfo.width_pt > pinfo.height_pt;
            if opts.orientation == PrintOrientation::Auto
                && opts.auto_rotate
                && page_is_landscape != dc_is_landscape
            {
                let (rot_bgra, nw, nh) = rotate_bgra_90_cw(&bgra, img_w, img_h);
                bgra = rot_bgra;
                img_w = nw;
                img_h = nh;
                std::mem::swap(&mut eff_w_pt, &mut eff_h_pt);
            }

            // Compute destination rectangle on printer DC
            let (dest_w, dest_h) = match opts.scaling {
                PrintScaling::ActualSize => (
                    (eff_w_pt / 72.0 * dpi_x).round() as i32,
                    (eff_h_pt / 72.0 * dpi_y).round() as i32,
                ),
                PrintScaling::CustomPercent => {
                    let f = opts.custom_scale_pct.clamp(10, 400) as f32 / 100.0;
                    (
                        (eff_w_pt / 72.0 * dpi_x * f).round() as i32,
                        (eff_h_pt / 72.0 * dpi_y * f).round() as i32,
                    )
                }
                PrintScaling::ShrinkOversized => {
                    let nat_w = eff_w_pt / 72.0 * dpi_x;
                    let nat_h = eff_h_pt / 72.0 * dpi_y;
                    let s = (dev_w as f32 / nat_w).min(dev_h as f32 / nat_h).min(1.0);
                    ((nat_w * s).round() as i32, (nat_h * s).round() as i32)
                }
                PrintScaling::FitToMargins => {
                    let s = (dev_w as f32 / img_w as f32).min(dev_h as f32 / img_h as f32);
                    (
                        (img_w as f32 * s).round() as i32,
                        (img_h as f32 * s).round() as i32,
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
                    biWidth: img_w as i32,
                    biHeight: -(img_h as i32), // top-down DIB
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
                img_w as i32,
                img_h as i32,
                bgra.as_ptr() as *const _,
                &bmi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            if EndPage(hdc) <= 0 {
                bail!("EndPage thất bại ở trang {}", pno + 1);
            }
            Ok(())
        };

        // Run a separate StartDocW..EndDoc per collated copy when copies > 1 so Copy 2's Page 1
        // never prints on the back side of Copy 1's odd last page on duplex printers!
        if opts.collate {
            for _ in 0..copies {
                let job_id = StartDocW(hdc, &di);
                if job_id <= 0 {
                    DeleteDC(hdc);
                    bail!("Không thể khởi tạo lệnh in tới '{}'.", opts.printer_name);
                }
                for &pno in pages {
                    if let Err(e) = print_one(pno) {
                        EndDoc(hdc);
                        DeleteDC(hdc);
                        return Err(e);
                    }
                    printed_count += 1;
                }
                EndDoc(hdc);
            }
        } else {
            let job_id = StartDocW(hdc, &di);
            if job_id <= 0 {
                DeleteDC(hdc);
                bail!("Không thể khởi tạo lệnh in tới '{}'.", opts.printer_name);
            }
            for &pno in pages {
                for _ in 0..copies {
                    if let Err(e) = print_one(pno) {
                        EndDoc(hdc);
                        DeleteDC(hdc);
                        return Err(e);
                    }
                    printed_count += 1;
                }
            }
            EndDoc(hdc);
        }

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
    match opts.orientation {
        PrintOrientation::Portrait => {
            cmd.arg("-o").arg("portrait");
        }
        PrintOrientation::Landscape => {
            cmd.arg("-o").arg("landscape");
        }
        PrintOrientation::Auto => {}
    }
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
    fn native_list_printers_runs_without_console() {
        let (printers, def) = list_printers();
        if let Some(d) = def {
            assert!(
                printers.iter().any(|p| p.eq_ignore_ascii_case(&d)),
                "default printer {d:?} should be present in printer list"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn devmode_duplex_orientation_and_paper_apply_to_real_printer_dc() {
        use windows_sys::Win32::Graphics::Gdi::{
            CreateDCW, DM_DUPLEX, DM_ORIENTATION, DM_PAPERSIZE, DeleteDC, GetDeviceCaps, HORZRES,
            VERTRES,
        };

        let (printers, def) = list_printers();
        let Some(printer_name) = def.or_else(|| printers.into_iter().next()) else {
            return;
        };

        let mut opts = PrintOptions {
            printer_name: printer_name.clone(),
            duplex: PrintDuplex::LongEdge,
            orientation: PrintOrientation::Landscape,
            paper_size: "A4".to_owned(),
            copies: 3,
            collate: true,
            grayscale: true,
            ..PrintOptions::default()
        };

        let dm_buf = build_printer_devmode_windows(&opts, Some(PrintOrientation::Landscape), true)
            .expect("should build driver-validated DEVMODEW for installed printer");
        unsafe {
            let dm = &*dm_buf.as_ptr();
            assert_ne!(dm.dmFields & DM_DUPLEX, 0);
            assert_eq!(dm.dmDuplex, 2, "LongEdge must map to DMDUP_VERTICAL (2)");
            assert_ne!(dm.dmFields & DM_ORIENTATION, 0);
            assert_eq!(dm.Anonymous1.Anonymous1.dmOrientation, 2);
            assert_ne!(dm.dmFields & DM_PAPERSIZE, 0);
            assert_eq!(dm.Anonymous1.Anonymous1.dmPaperSize, 9);
            assert_eq!(dm.Anonymous1.Anonymous1.dmCopies, 1);

            let driver = to_wide("WINSPOOL");
            let device = to_wide(&printer_name);
            let hdc = CreateDCW(
                driver.as_ptr(),
                device.as_ptr(),
                std::ptr::null(),
                dm_buf.as_ptr(),
            );
            assert!(!hdc.is_null(), "CreateDCW with validated DEVMODEW must succeed");
            let w_land = GetDeviceCaps(hdc, HORZRES as i32);
            let h_land = GetDeviceCaps(hdc, VERTRES as i32);
            DeleteDC(hdc);
            assert!(
                w_land > h_land,
                "Landscape DEVMODEW DC must have HORZRES ({w_land}) > VERTRES ({h_land})"
            );
        }

        // Verify ShortEdge (3) and Simplex/None (1) as well
        opts.duplex = PrintDuplex::ShortEdge;
        let dm_short = build_printer_devmode_windows(&opts, Some(PrintOrientation::Portrait), true)
            .expect("ShortEdge DEVMODEW");
        unsafe {
            assert_eq!((*dm_short.as_ptr()).dmDuplex, 3);
        }

        opts.duplex = PrintDuplex::None;
        let dm_simplex =
            build_printer_devmode_windows(&opts, Some(PrintOrientation::Portrait), true)
                .expect("Simplex DEVMODEW");
        unsafe {
            assert_eq!((*dm_simplex.as_ptr()).dmDuplex, 1);
        }
    }
}
