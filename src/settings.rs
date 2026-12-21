//! Persistent user preferences (language, recent files, zoom, view mode, toolbar visibility, formatting).

use std::fs;
use std::path::PathBuf;

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::translations::Language;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    Continuous,
    Single,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolbarId {
    Standard,
    Annotations,
    Formatting,
}

impl ToolbarId {
    pub fn translation_key(self) -> &'static str {
        match self {
            ToolbarId::Standard => "Standard Toolbar",
            ToolbarId::Annotations => "Annotations Toolbar",
            ToolbarId::Formatting => "Text Formatting Toolbar",
        }
    }
}

pub fn default_toolbar_rows() -> Vec<Vec<ToolbarId>> {
    vec![
        vec![ToolbarId::Standard, ToolbarId::Annotations],
        vec![ToolbarId::Formatting],
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub language: Language,
    pub recent_files: Vec<String>,
    pub last_dir: String,
    pub view_mode: ViewMode,
    pub preferred_zoom: String,
    pub show_standard_toolbar: bool,
    pub show_annotations_toolbar: bool,
    pub show_formatting_toolbar: bool,
    pub toolbar_rows: Vec<Vec<ToolbarId>>,
    pub font_family: String,
    pub font_size: u16,
    pub is_bold: bool,
    pub is_italic: bool,
    pub is_underline: bool,
    pub is_strikeout: bool,
    pub text_align: u8, // 0 = Left, 1 = Center, 2 = Right
    pub text_color: String,
    pub text_border_color: String,
    pub stroke_color: String,
    pub fill_color: String,
    pub highlight_color: String,
    pub underline_color: String,
    pub strikeout_color: String,
    pub line_width: f32,
    pub stamp_name: String,
    pub last_pkcs11_lib: String,
    pub last_signature_image: String,
    pub window_maximized: bool,
    pub warn_on_close_multiple_tabs: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            language: Language::Vi,
            recent_files: Vec::new(),
            last_dir: String::new(),
            view_mode: ViewMode::Continuous,
            preferred_zoom: "125%".to_owned(),
            show_standard_toolbar: true,
            show_annotations_toolbar: true,
            show_formatting_toolbar: true,
            toolbar_rows: default_toolbar_rows(),
            font_family: "Times New Roman".to_owned(),
            font_size: 12,
            is_bold: false,
            is_italic: false,
            is_underline: false,
            is_strikeout: false,
            text_align: 0,
            text_color: "#D32F2F".to_owned(),
            text_border_color: "#000000".to_owned(),
            stroke_color: "#D32F2F".to_owned(),
            fill_color: "transparent".to_owned(),
            highlight_color: "#FFFF00".to_owned(),
            underline_color: "#D32F2F".to_owned(),
            strikeout_color: "#D32F2F".to_owned(),
            line_width: 2.0,
            stamp_name: "DRAFT".to_owned(),
            last_pkcs11_lib: String::new(),
            last_signature_image: String::new(),
            window_maximized: false,
            warn_on_close_multiple_tabs: true,
        }
    }
}

impl AppSettings {
    fn config_path() -> Option<PathBuf> {
        ProjectDirs::from("com", "Tron", "TronPDFViewer")
            .map(|d| d.config_dir().join("settings.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::config_path() else {
            return Self::default();
        };
        let Ok(content) = fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut s: Self = serde_json::from_str(&content).unwrap_or_default();
        s.normalize_toolbar_rows();
        s
    }

    pub fn is_toolbar_visible(&self, id: ToolbarId) -> bool {
        match id {
            ToolbarId::Standard => self.show_standard_toolbar,
            ToolbarId::Annotations => self.show_annotations_toolbar,
            ToolbarId::Formatting => self.show_formatting_toolbar,
        }
    }

    pub fn normalize_toolbar_rows(&mut self) {
        let mut seen = Vec::new();
        for row in &mut self.toolbar_rows {
            row.retain(|id| {
                if seen.contains(id) {
                    false
                } else {
                    seen.push(*id);
                    true
                }
            });
        }
        self.toolbar_rows.retain(|r| !r.is_empty());
        for required in [ToolbarId::Standard, ToolbarId::Annotations, ToolbarId::Formatting] {
            if !seen.contains(&required) {
                self.toolbar_rows.push(vec![required]);
            }
        }
    }

    pub fn reset_toolbar_layout(&mut self) {
        self.show_standard_toolbar = true;
        self.show_annotations_toolbar = true;
        self.show_formatting_toolbar = true;
        self.toolbar_rows = default_toolbar_rows();
        self.save();
    }

    pub fn save(&self) {
        let Some(path) = Self::config_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    pub fn add_recent_file(&mut self, path: &str) {
        let normalized = path.trim().to_owned();
        if normalized.is_empty() {
            return;
        }
        self.recent_files.retain(|p| !p.eq_ignore_ascii_case(&normalized));
        self.recent_files.insert(0, normalized);
        self.recent_files.truncate(12);
        self.save();
    }

    pub fn clear_recent_files(&mut self) {
        self.recent_files.clear();
        self.save();
    }
}
