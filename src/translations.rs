//! Localization engine for Tron PDF Viewer v1.5 (Vietnamese default & English).
//! Ported from `V1.4/rust/translations-rs` and expanded with all `V1.5` keys.

use std::sync::RwLock;

use crate::translations_table::TRANSLATIONS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Vi,
    En,
}

impl Language {
    pub fn as_code(self) -> &'static str {
        match self {
            Language::Vi => "vi",
            Language::En => "en",
        }
    }

    pub fn from_code(code: &str) -> Self {
        match code.trim().to_ascii_lowercase().as_str() {
            "en" => Language::En,
            _ => Language::Vi,
        }
    }
}

static CURRENT_LANG: RwLock<Language> = RwLock::new(Language::Vi);

pub fn get_current_lang() -> Language {
    *CURRENT_LANG.read().unwrap_or_else(|e| e.into_inner())
}

pub fn set_current_lang(lang: Language) {
    if let Ok(mut guard) = CURRENT_LANG.write() {
        *guard = lang;
    }
}

/// Look up a translation key in the active language, stripping Qt `&` mnemonics for egui labels.
pub fn tr(key: &str) -> String {
    tr_lang(key, get_current_lang()).replace('&', "")
}

/// Raw lookup preserving `&` mnemonics (exact parity with V1.4 `translations-rs`).
pub fn tr_raw(key: &str, lang: Language) -> &'static str {
    if key.is_empty() {
        return "";
    }
    if let Ok(idx) = TRANSLATIONS.binary_search_by_key(&key, |entry| entry.0) {
        let (_, vi, en) = TRANSLATIONS[idx];
        return match lang {
            Language::En => en,
            Language::Vi => vi,
        };
    }
    ""
}

pub fn tr_lang(key: &str, lang: Language) -> String {
    if key.is_empty() {
        return String::new();
    }
    if let Ok(idx) = TRANSLATIONS.binary_search_by_key(&key, |entry| entry.0) {
        let (_, vi, en) = TRANSLATIONS[idx];
        return match lang {
            Language::En => en.to_owned(),
            Language::Vi => vi.to_owned(),
        };
    }
    key.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_unique() {
        for pair in TRANSLATIONS.windows(2) {
            assert!(pair[0].0 < pair[1].0, "unsorted key: {:?}", pair[0].0);
        }
    }

    #[test]
    fn translates_v15_keys() {
        assert_eq!(tr_lang("&File", Language::Vi), "&Tệp");
        assert_eq!(tr_lang("&File", Language::En), "&File");
        assert_eq!(tr_lang("Save Anyway", Language::Vi), "Vẫn lưu");
        assert_eq!(tr_lang("Open Link", Language::Vi), "Mở liên kết");
        assert_eq!(tr_lang("Copy Link Address", Language::Vi), "Sao chép địa chỉ liên kết");
        assert_eq!(
            tr_lang("The document has been altered or corrupted since the signature was applied.", Language::Vi),
            "Tài liệu đã bị sửa đổi hoặc hư hỏng kể từ khi áp dụng chữ ký."
        );
        assert_eq!(
            tr_lang("Signer's certificate is valid.", Language::Vi),
            "Chứng thư số của người ký hợp lệ."
        );
        assert_eq!(
            tr_lang("Signer's certificate is valid.", Language::En),
            "Signer's certificate is valid."
        );
        assert_eq!(tr_lang("INVALID", Language::Vi), "KHÔNG HỢP LỆ");
        assert_eq!(tr_lang("INVALID", Language::En), "INVALID");
    }
}
