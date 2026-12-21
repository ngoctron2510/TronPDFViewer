//! Core pure-Rust utilities ported directly from `V1.4`'s `rust-anything` crates:
//! - `parse_page_range` (from `dialogs-rs` & `print-dialog-rs`)
//! - `format_pdf_date` (from `signatures-rs`)
//! - `hex_to_rgb_f`, `hex_to_color32`, `color32_to_hex`, `get_system_font_path`,
//!   `get_pymupdf_fontname` (from `canvas-rs`)
//! - Plain URL detection regex (from `V1.5/canvas.py`)

use std::env;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use egui::Color32;
use regex::Regex;

use crate::qt_colors::QT_NAMED_COLORS;

// ============================================================================
// Page Range Parser (ported verbatim from V1.4/rust/dialogs-rs)
// ============================================================================

const ND_ZEROS: &[u32] = &[
    0x30, 0x660, 0x6f0, 0x7c0, 0x966, 0x9e6, 0xa66, 0xae6, 0xb66, 0xbe6, 0xc66, 0xce6, 0xd66,
    0xde6, 0xe50, 0xed0, 0xf20, 0x1040, 0x1090, 0x17e0, 0x1810, 0x1946, 0x19d0, 0x1a80, 0x1a90,
    0x1b50, 0x1bb0, 0x1c40, 0x1c50, 0xa620, 0xa8d0, 0xa900, 0xa9d0, 0xa9f0, 0xaa50, 0xabf0, 0xff10,
    0x104a0, 0x10d30, 0x11066, 0x110f0, 0x11136, 0x111d0, 0x112f0, 0x11450, 0x114d0, 0x11650,
    0x116c0, 0x11730, 0x118e0, 0x11950, 0x11c50, 0x11d50, 0x11da0, 0x11f50, 0x16a60, 0x16ac0,
    0x16b50, 0x1d7ce, 0x1d7d8, 0x1d7e2, 0x1d7ec, 0x1d7f6, 0x1e140, 0x1e2f0, 0x1e4f0, 0x1e950,
    0x1fbf0,
];

fn py_is_whitespace(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}

fn decimal_digit(c: char) -> Option<u64> {
    if c.is_ascii_digit() {
        return Some((c as u32 - b'0' as u32) as u64);
    }
    let cp = c as u32;
    let idx = ND_ZEROS.partition_point(|&z| z <= cp);
    if idx > 0 {
        let diff = cp - ND_ZEROS[idx - 1];
        if diff < 10 {
            return Some(diff as u64);
        }
    }
    None
}

fn parse_uint(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let mut acc: u64 = 0;
    for c in s.chars() {
        let d = decimal_digit(c)?;
        acc = acc.saturating_mul(10).saturating_add(d);
    }
    Some(acc)
}

/// Parse range string like `"1-3, 5, 8"` into a sorted, deduplicated 0-indexed `Vec<usize>`.
pub fn parse_page_range(range_str: &str, max_pages: usize) -> Vec<usize> {
    let max_u = max_pages as u64;
    if max_u == 0 {
        return Vec::new();
    }
    let mut intervals: Vec<(usize, usize)> = Vec::new();

    for raw_part in range_str.split(',') {
        let part = raw_part.trim_matches(py_is_whitespace);
        if part.is_empty() {
            continue;
        }
        if part.contains('-') {
            let mut sub = part.split('-');
            let first = sub.next().unwrap_or("");
            let second = sub.next().unwrap_or("");
            if sub.next().is_none()
                && let (Some(start), Some(end)) = (
                    parse_uint(first.trim_matches(py_is_whitespace)),
                    parse_uint(second.trim_matches(py_is_whitespace)),
                )
            {
                let lo = start.min(end).max(1);
                let hi = start.max(end).min(max_u);
                if lo <= hi {
                    intervals.push(((lo - 1) as usize, (hi - 1) as usize));
                }
            }
        } else if let Some(p) = parse_uint(part)
            && p >= 1
            && p <= max_u
        {
            let idx = (p - 1) as usize;
            intervals.push((idx, idx));
        }
    }

    if intervals.is_empty() {
        return Vec::new();
    }

    intervals.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(intervals.len());
    for (lo, hi) in intervals {
        if let Some(last) = merged.last_mut()
            && lo <= last.1.saturating_add(1)
        {
            if hi > last.1 {
                last.1 = hi;
            }
            continue;
        }
        merged.push((lo, hi));
    }

    let mut pages = Vec::new();
    for (lo, hi) in merged {
        pages.extend(lo..=hi);
    }
    pages
}

// ============================================================================
// PDF Date Formatter (ported verbatim from V1.4/rust/signatures-rs)
// ============================================================================

fn pdf_date_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^(\d{4})(\d{2})(\d{2})(?:(\d{2})(\d{2})(?:(\d{2}))?)?([+-Z].*)?\z")
            .expect("valid static PDF date regex")
    })
}

fn append_tz(res: &mut String, tz: &str) {
    if tz == "Z" {
        res.push_str(" UTC");
        return;
    }
    let mut chars = tz.chars();
    let Some(sign) = chars.next() else {
        return;
    };
    let rest = chars.as_str();
    let rest_len = rest.chars().count();
    if rest_len + 1 < 3 {
        return;
    }
    res.push(' ');
    if rest_len == 4 {
        let mut r = rest.chars();
        res.push(sign);
        if let (Some(c0), Some(c1)) = (r.next(), r.next()) {
            res.push(c0);
            res.push(c1);
            res.push('\'');
            res.push_str(r.as_str());
            res.push('\'');
        }
    } else if rest_len == 2 {
        res.push(sign);
        res.push_str(rest);
        res.push_str("'00'");
    } else {
        res.push_str(tz);
    }
}

/// Format PDF date string like `"D:20261008140815+07'00'"` -> `"2026/10/08 14:08:15 +07'00'"`.
pub fn format_pdf_date(d_str: &str) -> String {
    if d_str.is_empty() {
        return String::new();
    }
    let trimmed = d_str.trim_matches(py_is_whitespace);
    let without_prefix = trimmed.strip_prefix("D:").unwrap_or(trimmed);
    let cleaned_owned;
    let s = if without_prefix.contains('\'') {
        cleaned_owned = without_prefix.replace('\'', "");
        cleaned_owned.as_str()
    } else {
        without_prefix
    };

    if s.is_ascii() {
        let b = s.as_bytes();
        if b.len() < 8 || !b[..8].iter().all(u8::is_ascii_digit) {
            return d_str.to_owned();
        }
        let mut idx = 8;
        let mut hour = None;
        let mut minute = None;
        let mut second = None;
        if b.len() >= 12 && b[8..12].iter().all(u8::is_ascii_digit) {
            hour = Some(&s[8..10]);
            minute = Some(&s[10..12]);
            idx = 12;
            if b.len() >= 14 && b[12..14].iter().all(u8::is_ascii_digit) {
                second = Some(&s[12..14]);
                idx = 14;
            }
        }
        let mut tz = &s[idx..];
        if !tz.is_empty() && !(b'+'..=b'Z').contains(&tz.as_bytes()[0]) {
            if second.is_some() {
                second = None;
                idx = 12;
                tz = &s[idx..];
            } else if hour.is_some() {
                hour = None;
                minute = None;
                idx = 8;
                tz = &s[idx..];
            } else {
                return d_str.to_owned();
            }
        }
        if tz.as_bytes().contains(&b'\n') {
            return d_str.to_owned();
        }
        let mut res = String::with_capacity(s.len() + 8);
        res.push_str(&s[0..4]);
        res.push('/');
        res.push_str(&s[4..6]);
        res.push('/');
        res.push_str(&s[6..8]);
        if let (Some(h), Some(m)) = (hour, minute) {
            res.push(' ');
            res.push_str(h);
            res.push(':');
            res.push_str(m);
            if let Some(sec) = second {
                res.push(':');
                res.push_str(sec);
            }
        }
        if !tz.is_empty() {
            append_tz(&mut res, tz);
        }
        return res;
    }

    let Some(caps) = pdf_date_regex().captures(s) else {
        return d_str.to_owned();
    };
    let year = caps.get(1).map_or("", |m| m.as_str());
    let month = caps.get(2).map_or("", |m| m.as_str());
    let day = caps.get(3).map_or("", |m| m.as_str());
    let mut res = String::with_capacity(s.len() + 8);
    res.push_str(year);
    res.push('/');
    res.push_str(month);
    res.push('/');
    res.push_str(day);
    if let (Some(h), Some(m)) = (caps.get(4), caps.get(5)) {
        res.push(' ');
        res.push_str(h.as_str());
        res.push(':');
        res.push_str(m.as_str());
        if let Some(sec) = caps.get(6) {
            res.push(':');
            res.push_str(sec.as_str());
        }
    }
    if let Some(tz) = caps.get(7) {
        append_tz(&mut res, tz.as_str());
    }
    res
}

// ============================================================================
// Color & Font Helpers (ported verbatim from V1.4/rust/canvas-rs)
// ============================================================================

fn hex_val(b: u8) -> Option<u16> {
    match b {
        b'0'..=b'9' => Some((b - b'0') as u16),
        b'a'..=b'f' => Some((b - b'a' + 10) as u16),
        b'A'..=b'F' => Some((b - b'A' + 10) as u16),
        _ => None,
    }
}

fn parse_hex_chunk(bytes: &[u8]) -> Option<u16> {
    let mut v: u16 = 0;
    for &b in bytes {
        v = (v << 4) | hex_val(b)?;
    }
    Some(v)
}

fn parse_qcolor_rgb16(spec: &str) -> (u16, u16, u16) {
    if let Some(hex) = spec.strip_prefix('#') {
        if !hex.is_ascii() {
            return (0, 0, 0);
        }
        let b = hex.as_bytes();
        let parsed = match b.len() {
            3 => (|| {
                let r = hex_val(b[0])? * 0x1111;
                let g = hex_val(b[1])? * 0x1111;
                let bl = hex_val(b[2])? * 0x1111;
                Some((r, g, bl))
            })(),
            6 => (|| {
                let r = parse_hex_chunk(&b[0..2])? * 257;
                let g = parse_hex_chunk(&b[2..4])? * 257;
                let bl = parse_hex_chunk(&b[4..6])? * 257;
                Some((r, g, bl))
            })(),
            8 => (|| {
                let _a = parse_hex_chunk(&b[0..2])?;
                let r = parse_hex_chunk(&b[2..4])? * 257;
                let g = parse_hex_chunk(&b[4..6])? * 257;
                let bl = parse_hex_chunk(&b[6..8])? * 257;
                Some((r, g, bl))
            })(),
            9 => (|| {
                let r12 = parse_hex_chunk(&b[0..3])?;
                let g12 = parse_hex_chunk(&b[3..6])?;
                let b12 = parse_hex_chunk(&b[6..9])?;
                Some((
                    (r12 << 4) | (r12 >> 8),
                    (g12 << 4) | (g12 >> 8),
                    (b12 << 4) | (b12 >> 8),
                ))
            })(),
            12 => (|| {
                let r = parse_hex_chunk(&b[0..4])?;
                let g = parse_hex_chunk(&b[4..8])?;
                let bl = parse_hex_chunk(&b[8..12])?;
                Some((r, g, bl))
            })(),
            _ => None,
        };
        return parsed.unwrap_or((0, 0, 0));
    }

    if spec.is_empty() || !spec.is_ascii() {
        return (0, 0, 0);
    }
    let mut normalized = [0u8; 32];
    let mut len = 0usize;
    for &b in spec.as_bytes() {
        if b == b' ' {
            continue;
        }
        if len >= normalized.len() {
            return (0, 0, 0);
        }
        normalized[len] = b.to_ascii_lowercase();
        len += 1;
    }
    let key = std::str::from_utf8(&normalized[..len]).unwrap_or("");
    if let Ok(idx) = QT_NAMED_COLORS.binary_search_by_key(&key, |entry| entry.0) {
        let (_, r, g, b) = QT_NAMED_COLORS[idx];
        return (u16::from(r) * 257, u16::from(g) * 257, u16::from(b) * 257);
    }
    (0, 0, 0)
}

/// Convert hex/named CSS color into PDF `[0.0..=1.0]` RGB tuple.
pub fn hex_to_rgb_f(hex_color: &str) -> (f32, f32, f32) {
    let (r16, g16, b16) = parse_qcolor_rgb16(hex_color);
    (
        f32::from(r16) / 65535.0_f32,
        f32::from(g16) / 65535.0_f32,
        f32::from(b16) / 65535.0_f32,
    )
}

pub fn hex_to_color32(hex_color: &str) -> Color32 {
    if hex_color.eq_ignore_ascii_case("transparent") {
        return Color32::TRANSPARENT;
    }
    let (r16, g16, b16) = parse_qcolor_rgb16(hex_color);
    Color32::from_rgb((r16 >> 8) as u8, (g16 >> 8) as u8, (b16 >> 8) as u8)
}

pub fn color32_to_hex(c: Color32) -> String {
    if c.a() == 0 {
        return "transparent".to_owned();
    }
    format!("#{:02X}{:02X}{:02X}", c.r(), c.g(), c.b())
}

type FontCacheKey = (String, bool, bool);
type FontCacheEntry = (FontCacheKey, Option<String>);

fn font_path_cache() -> &'static Mutex<Vec<FontCacheEntry>> {
    static CACHE: OnceLock<Mutex<Vec<FontCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::with_capacity(64)))
}

fn is_valid_vietnamese_ttf(path: &std::path::Path) -> bool {
    if !path.is_file() {
        return false;
    }
    if path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("ttc"))
    {
        return false;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    let Ok(face) = ttf_parser::Face::parse(&bytes, 0) else {
        return false;
    };
    // PDF /FontFile2 (/CIDFontType2) requires TrueType (`glyf`) outlines, not CFF OTF.
    if face.tables().glyf.is_none() {
        return false;
    }
    ['ệ', 'ư', 'Đ', 'ơ', 'ă']
        .iter()
        .all(|&ch| face.glyph_index(ch).is_some())
}

fn fc_match_font(query: &str) -> Option<PathBuf> {
    let output = Command::new("fc-match")
        .args(["-f", "%{file}", query])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let font_path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if font_path.is_empty() {
        return None;
    }
    let pb = PathBuf::from(font_path);
    pb.is_file().then_some(pb)
}

fn resolve_system_font_path_uncached(family: &str, is_bold: bool, is_italic: bool) -> Option<String> {
    let windir = env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_owned());
    let fonts_dir = PathBuf::from(windir).join("Fonts");
    let fam = family.trim().to_lowercase();

    let fname = if fam.contains("times") || fam.contains("roman") {
        match (is_bold, is_italic) {
            (true, true) => "timesbi.ttf",
            (true, false) => "timesbd.ttf",
            (false, true) => "timesi.ttf",
            (false, false) => "times.ttf",
        }
    } else if fam.contains("courier") {
        match (is_bold, is_italic) {
            (true, true) => "courbi.ttf",
            (true, false) => "courbd.ttf",
            (false, true) => "couri.ttf",
            (false, false) => "cour.ttf",
        }
    } else if fam.contains("calibri") {
        match (is_bold, is_italic) {
            (true, true) => "calibriz.ttf",
            (true, false) => "calibrib.ttf",
            (false, true) => "calibrii.ttf",
            (false, false) => "calibri.ttf",
        }
    } else if fam.contains("tahoma") {
        if is_bold { "tahomabd.ttf" } else { "tahoma.ttf" }
    } else if fam.contains("segoe") {
        match (is_bold, is_italic) {
            (true, true) => "segoeuiz.ttf",
            (true, false) => "segoeuib.ttf",
            (false, true) => "segoeuii.ttf",
            (false, false) => "segoeui.ttf",
        }
    } else {
        match (is_bold, is_italic) {
            (true, true) => "arialbi.ttf",
            (true, false) => "arialbd.ttf",
            (false, true) => "ariali.ttf",
            (false, false) => "arial.ttf",
        }
    };

    let candidate = fonts_dir.join(fname);
    if candidate.exists() {
        return Some(candidate.to_string_lossy().into_owned());
    }
    let fallback = fonts_dir.join("times.ttf");
    if fallback.exists() {
        return Some(fallback.to_string_lossy().into_owned());
    }

    // Cross-platform Linux fallback: prefer metric-compatible TrueType fonts with Vietnamese glyphs
    let style = match (is_bold, is_italic) {
        (true, true) => "Bold Italic",
        (true, false) => "Bold",
        (false, true) => "Italic",
        (false, false) => "Regular",
    };

    let (candidates, direct_files): (Vec<&str>, Vec<&str>) =
        if fam.contains("times") || fam.contains("roman") {
            (
                vec!["Times New Roman", "Liberation Serif", "Noto Serif", "DejaVu Serif", "FreeSerif"],
                vec![
                    match (is_bold, is_italic) {
                        (true, true) => "msttcorefonts/Times_New_Roman_Bold_Italic.ttf",
                        (true, false) => "msttcorefonts/Times_New_Roman_Bold.ttf",
                        (false, true) => "msttcorefonts/Times_New_Roman_Italic.ttf",
                        (false, false) => "msttcorefonts/Times_New_Roman.ttf",
                    },
                    match (is_bold, is_italic) {
                        (true, true) => "liberation/LiberationSerif-BoldItalic.ttf",
                        (true, false) => "liberation/LiberationSerif-Bold.ttf",
                        (false, true) => "liberation/LiberationSerif-Italic.ttf",
                        (false, false) => "liberation/LiberationSerif-Regular.ttf",
                    },
                    match (is_bold, is_italic) {
                        (true, true) => "noto/NotoSerif-BoldItalic.ttf",
                        (true, false) => "noto/NotoSerif-Bold.ttf",
                        (false, true) => "noto/NotoSerif-Italic.ttf",
                        (false, false) => "noto/NotoSerif-Regular.ttf",
                    },
                    if is_bold { "dejavu/DejaVuSerif-Bold.ttf" } else { "dejavu/DejaVuSerif.ttf" },
                ],
            )
        } else if fam.contains("courier") || fam.contains("mono") {
            (
                vec!["Courier New", "Liberation Mono", "DejaVu Sans Mono", "Noto Sans Mono", "FreeMono"],
                vec![
                    match (is_bold, is_italic) {
                        (true, true) => "msttcorefonts/Courier_New_Bold_Italic.ttf",
                        (true, false) => "msttcorefonts/Courier_New_Bold.ttf",
                        (false, true) => "msttcorefonts/Courier_New_Italic.ttf",
                        (false, false) => "msttcorefonts/Courier_New.ttf",
                    },
                    match (is_bold, is_italic) {
                        (true, true) => "liberation/LiberationMono-BoldItalic.ttf",
                        (true, false) => "liberation/LiberationMono-Bold.ttf",
                        (false, true) => "liberation/LiberationMono-Italic.ttf",
                        (false, false) => "liberation/LiberationMono-Regular.ttf",
                    },
                    match (is_bold, is_italic) {
                        (true, true) => "dejavu/DejaVuSansMono-BoldOblique.ttf",
                        (true, false) => "dejavu/DejaVuSansMono-Bold.ttf",
                        (false, true) => "dejavu/DejaVuSansMono-Oblique.ttf",
                        (false, false) => "dejavu/DejaVuSansMono.ttf",
                    },
                ],
            )
        } else if fam.contains("calibri") {
            (
                vec!["Calibri", "Carlito", "Liberation Sans", "Noto Sans", "DejaVu Sans"],
                vec![
                    match (is_bold, is_italic) {
                        (true, true) => "crosextra/Carlito-BoldItalic.ttf",
                        (true, false) => "crosextra/Carlito-Bold.ttf",
                        (false, true) => "crosextra/Carlito-Italic.ttf",
                        (false, false) => "crosextra/Carlito-Regular.ttf",
                    },
                    match (is_bold, is_italic) {
                        (true, true) => "liberation/LiberationSans-BoldItalic.ttf",
                        (true, false) => "liberation/LiberationSans-Bold.ttf",
                        (false, true) => "liberation/LiberationSans-Italic.ttf",
                        (false, false) => "liberation/LiberationSans-Regular.ttf",
                    },
                ],
            )
        } else if fam.contains("tahoma") || fam.contains("segoe") || fam.contains("verdana") {
            (
                vec![family.trim(), "Noto Sans", "Liberation Sans", "DejaVu Sans", "Ubuntu"],
                vec![
                    match (is_bold, is_italic) {
                        (true, true) => "noto/NotoSans-BoldItalic.ttf",
                        (true, false) => "noto/NotoSans-Bold.ttf",
                        (false, true) => "noto/NotoSans-Italic.ttf",
                        (false, false) => "noto/NotoSans-Regular.ttf",
                    },
                    match (is_bold, is_italic) {
                        (true, true) => "liberation/LiberationSans-BoldItalic.ttf",
                        (true, false) => "liberation/LiberationSans-Bold.ttf",
                        (false, true) => "liberation/LiberationSans-Italic.ttf",
                        (false, false) => "liberation/LiberationSans-Regular.ttf",
                    },
                    if is_bold { "dejavu/DejaVuSans-Bold.ttf" } else { "dejavu/DejaVuSans.ttf" },
                ],
            )
        } else {
            let mut cands = Vec::with_capacity(6);
            if !family.trim().is_empty() && fam != "arial" {
                cands.push(family.trim());
            }
            cands.extend_from_slice(&["Arial", "Liberation Sans", "Noto Sans", "DejaVu Sans", "FreeSans"]);
            (
                cands,
                vec![
                    match (is_bold, is_italic) {
                        (true, true) => "msttcorefonts/Arial_Bold_Italic.ttf",
                        (true, false) => "msttcorefonts/Arial_Bold.ttf",
                        (false, true) => "msttcorefonts/Arial_Italic.ttf",
                        (false, false) => "msttcorefonts/Arial.ttf",
                    },
                    match (is_bold, is_italic) {
                        (true, true) => "liberation/LiberationSans-BoldItalic.ttf",
                        (true, false) => "liberation/LiberationSans-Bold.ttf",
                        (false, true) => "liberation/LiberationSans-Italic.ttf",
                        (false, false) => "liberation/LiberationSans-Regular.ttf",
                    },
                    match (is_bold, is_italic) {
                        (true, true) => "noto/NotoSans-BoldItalic.ttf",
                        (true, false) => "noto/NotoSans-Bold.ttf",
                        (false, true) => "noto/NotoSans-Italic.ttf",
                        (false, false) => "noto/NotoSans-Regular.ttf",
                    },
                    if is_bold { "dejavu/DejaVuSans-Bold.ttf" } else { "dejavu/DejaVuSans.ttf" },
                ],
            )
        };

    // 1. Query fontconfig with TrueType + Vietnamese constraints
    for cand in candidates {
        if cand.is_empty() {
            continue;
        }
        for q in [
            format!("{cand}:style={style}:lang=vi:fontformat=TrueType"),
            format!("{cand}:style={style}:lang=vi"),
            format!("{cand}:style={style}"),
        ] {
            if let Some(p) = fc_match_font(&q)
                && is_valid_vietnamese_ttf(&p)
            {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }

    // 2. Direct filesystem scan fallback (works even without fontconfig)
    let mut roots = vec![
        PathBuf::from("/usr/share/fonts/truetype"),
        PathBuf::from("/usr/local/share/fonts"),
        PathBuf::from("/usr/share/fonts"),
    ];
    if let Ok(home) = env::var("HOME") {
        roots.push(PathBuf::from(home).join(".local/share/fonts"));
    }
    for rel in direct_files {
        for root in &roots {
            let p = root.join(rel);
            if is_valid_vietnamese_ttf(&p) {
                return Some(p.to_string_lossy().into_owned());
            }
        }
    }

    // 3. Last resort: any Vietnamese TrueType font
    for generic in [
        format!("serif:style={style}:lang=vi:fontformat=TrueType"),
        format!("sans-serif:style={style}:lang=vi:fontformat=TrueType"),
    ] {
        if let Some(p) = fc_match_font(&generic)
            && is_valid_vietnamese_ttf(&p)
        {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

/// Resolve a system TrueType font path (cached) supporting full Vietnamese Unicode glyphs.
pub fn get_system_font_path(family: &str, is_bold: bool, is_italic: bool) -> Option<String> {
    if let Ok(mut cache) = font_path_cache().lock()
        && let Some(pos) = cache
            .iter()
            .position(|((f, b, i), _)| *b == is_bold && *i == is_italic && f == family)
    {
        let entry = cache.remove(pos);
        let result = entry.1.clone();
        cache.push(entry);
        return result;
    }

    let resolved = resolve_system_font_path_uncached(family, is_bold, is_italic);
    if let Ok(mut cache) = font_path_cache().lock() {
        if cache.len() >= 64 {
            cache.remove(0);
        }
        cache.push(((family.to_owned(), is_bold, is_italic), resolved.clone()));
    }
    resolved
}

/// Canonical `egui::FontFamily::Name` key for a UI font family + bold/italic variant.
pub fn egui_font_family_key(family: &str, is_bold: bool, is_italic: bool) -> String {
    let fam_lower = family.to_lowercase();
    let canon = if fam_lower.contains("times") || fam_lower.contains("roman") {
        "Times New Roman"
    } else if fam_lower.contains("courier") {
        "Courier New"
    } else if fam_lower.contains("calibri") {
        "Calibri"
    } else if fam_lower.contains("tahoma") {
        "Tahoma"
    } else if fam_lower.contains("segoe") {
        "Segoe UI"
    } else {
        "Arial"
    };
    match (is_bold, is_italic) {
        (true, true) => format!("{canon} Bold Italic"),
        (true, false) => format!("{canon} Bold"),
        (false, true) => format!("{canon} Italic"),
        (false, false) => canon.to_owned(),
    }
}

/// Map UI font family & weight/slant to standard PDF Base14 font name.
pub fn get_pdf_base14_fontname(family: &str, is_bold: bool, is_italic: bool) -> &'static str {
    let fam = family.to_lowercase();
    if fam.contains("times") || fam.contains("roman") {
        match (is_bold, is_italic) {
            (true, true) => "Times-BoldItalic",
            (true, false) => "Times-Bold",
            (false, true) => "Times-Italic",
            (false, false) => "Times-Roman",
        }
    } else if fam.contains("courier") {
        match (is_bold, is_italic) {
            (true, true) => "Courier-BoldOblique",
            (true, false) => "Courier-Bold",
            (false, true) => "Courier-Oblique",
            (false, false) => "Courier",
        }
    } else {
        match (is_bold, is_italic) {
            (true, true) => "Helvetica-BoldOblique",
            (true, false) => "Helvetica-Bold",
            (false, true) => "Helvetica-Oblique",
            (false, false) => "Helvetica",
        }
    }
}

/// Detect plain URLs inside PDF text words (V1.5 clickable plain URL feature).
pub fn plain_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:https?://\S+|www\.\S+|mailto:\S+)$").expect("valid URL regex")
    })
}

pub fn normalize_plain_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches(|c: char| ".,;:!?()[]{}<>\"'".contains(c));
    if plain_url_regex().is_match(trimmed) {
        if trimmed.to_ascii_lowercase().starts_with("www.") {
            Some(format!("https://{trimmed}"))
        } else {
            Some(trimmed.to_owned())
        }
    } else {
        None
    }
}

fn format_thousands(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// Format file size identically to Python V1.5 `DocumentPropertiesDialog`:
/// `f"{size:,} bytes ({size / 1024:,.1f} KB)"`, e.g. `856,574 bytes (836.5 KB)`.
pub fn format_file_size(bytes: u64) -> String {
    let kb_tenths = ((bytes as f64 / 1024.0) * 10.0).round() as u64;
    let kb_whole = kb_tenths / 10;
    let kb_frac = kb_tenths % 10;
    format!(
        "{} bytes ({}.{} KB)",
        format_thousands(bytes),
        format_thousands(kb_whole),
        kb_frac
    )
}

// ============================================================================
// Persistent OS Clipboard Helpers (keeps X11 selection owner alive on Linux)
// ============================================================================

static SHARED_CLIPBOARD: OnceLock<Mutex<Option<arboard::Clipboard>>> = OnceLock::new();

fn with_shared_clipboard<T>(
    mut f: impl FnMut(&mut arboard::Clipboard) -> Result<T, arboard::Error>,
) -> Result<T, String> {
    let mtx = SHARED_CLIPBOARD.get_or_init(|| Mutex::new(None));
    let mut guard = mtx.lock().map_err(|e| e.to_string())?;
    if guard.is_none() {
        *guard = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
    }
    match f(guard.as_mut().expect("clipboard initialized")) {
        Ok(val) => Ok(val),
        Err(first_err) => {
            // Re-initialize once in case X11/Wayland connection was reset
            if let Ok(mut fresh) = arboard::Clipboard::new() {
                let res = f(&mut fresh);
                *guard = Some(fresh);
                res.map_err(|e| e.to_string())
            } else {
                Err(first_err.to_string())
            }
        }
    }
}

pub fn clipboard_set_image(width: usize, height: usize, rgba: Vec<u8>) -> Result<(), String> {
    with_shared_clipboard(|cb| {
        cb.set_image(arboard::ImageData {
            width,
            height,
            bytes: std::borrow::Cow::Borrowed(&rgba),
        })
    })
}

pub fn clipboard_get_image() -> Option<(usize, usize, Vec<u8>)> {
    with_shared_clipboard(|cb| cb.get_image())
        .ok()
        .map(|img| (img.width, img.height, img.bytes.into_owned()))
}

pub fn clipboard_has_image() -> bool {
    with_shared_clipboard(|cb| cb.get_image()).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_range_parity_with_v14() {
        assert_eq!(parse_page_range("1-3, 5, 8", 10), vec![0, 1, 2, 4, 7]);
        assert_eq!(parse_page_range("5-2, 3, 1-1", 10), vec![0, 1, 2, 3, 4]);
        assert_eq!(parse_page_range("0-3, 8-15", 10), vec![0, 1, 2, 7, 8, 9]);
        assert_eq!(parse_page_range("1-5", 0), Vec::<usize>::new());
        assert_eq!(parse_page_range("١-٣, ٥", 10), vec![0, 1, 2, 4]);
    }

    #[test]
    fn pdf_date_parity_with_v14() {
        assert_eq!(format_pdf_date(""), "");
        assert_eq!(
            format_pdf_date("D:20261008140815+07'00'"),
            "2026/10/08 14:08:15 +07'00'"
        );
        assert_eq!(
            format_pdf_date("D:20261008140815Z"),
            "2026/10/08 14:08:15 UTC"
        );
        assert_eq!(format_pdf_date("D:20261008"), "2026/10/08");
        assert_eq!(format_pdf_date("not a date"), "not a date");
    }

    #[test]
    fn colors_and_urls() {
        let (r, g, b) = hex_to_rgb_f("#D32F2F");
        assert!((r - 0.827).abs() < 0.01 && (g - 0.184).abs() < 0.01 && (b - 0.184).abs() < 0.01);
        assert_eq!(hex_to_color32("red"), Color32::from_rgb(255, 0, 0));
        assert_eq!(
            normalize_plain_url("www.google.com."),
            Some("https://www.google.com".to_owned())
        );
        assert_eq!(
            normalize_plain_url("https://example.org/test?a=1"),
            Some("https://example.org/test?a=1".to_owned())
        );
        assert_eq!(format_file_size(856_574), "856,574 bytes (836.5 KB)");
        assert_eq!(format_file_size(1_572_864), "1,572,864 bytes (1,536.0 KB)");
    }
}
