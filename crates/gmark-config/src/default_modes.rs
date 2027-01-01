// @author kongweiguang

//! Default open view mode preferences per document format (`FormatDefaultModes`) and safe normalization logic.

use serde::{Deserialize, Serialize};

/// Default open mode for regular four-mode documents (Markdown / JSON / JSONL / CSV / TSV).
pub const DEFAULT_FOUR_MODE_OPEN: &str = "live";
/// Default open mode for SVG documents (`"live"` is forbidden; invalid values fall back safely to `"preview"`).
pub const DEFAULT_SVG_OPEN: &str = "preview";
/// Default open mode for Typst documents (`"live"` is forbidden; invalid values fall back safely to `"split"`).
pub const DEFAULT_TYPST_OPEN: &str = "split";

/// Default view mode configuration for each document type on first open; missing or invalid fields fall back independently to safe defaults.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FormatDefaultModes {
    /// Markdown default open mode (`"live" | "source" | "split" | "preview"`, default `"live"`).
    pub markdown: String,
    /// JSON default open mode (`"live" | "source" | "split" | "preview"`, default `"live"`).
    pub json: String,
    /// JSONL / NDJSON default open mode (`"live" | "source" | "split" | "preview"`, default `"live"`).
    pub jsonl: String,
    /// CSV / TSV default open mode (`"live" | "source" | "split" | "preview"`, default `"live"`).
    pub csv_tsv: String,
    /// SVG default open mode (`"preview" | "source" | "split"`, default `"preview"`, `"live"` forbidden).
    pub svg: String,
    /// Typst default open mode (`"split" | "source" | "preview"`, default `"split"`, `"live"` forbidden).
    pub typst: String,
}

impl Default for FormatDefaultModes {
    fn default() -> Self {
        Self {
            markdown: DEFAULT_FOUR_MODE_OPEN.to_owned(),
            json: DEFAULT_FOUR_MODE_OPEN.to_owned(),
            jsonl: DEFAULT_FOUR_MODE_OPEN.to_owned(),
            csv_tsv: DEFAULT_FOUR_MODE_OPEN.to_owned(),
            svg: DEFAULT_SVG_OPEN.to_owned(),
            typst: DEFAULT_TYPST_OPEN.to_owned(),
        }
    }
}

impl FormatDefaultModes {
    /// Normalizes a four-mode format config value; invalid values fall back to `"live"`.
    #[must_use]
    pub fn normalize_four_mode(raw: &str) -> &'static str {
        match raw.trim().to_ascii_lowercase().as_str() {
            "live" => "live",
            "source" => "source",
            "split" => "split",
            "preview" => "preview",
            _ => DEFAULT_FOUR_MODE_OPEN,
        }
    }

    /// Normalizes an SVG format config value: only `"preview" | "source" | "split"` allowed, rejecting `"live"` with safe fallback to `"preview"`.
    #[must_use]
    pub fn normalize_svg_mode(raw: &str) -> &'static str {
        match raw.trim().to_ascii_lowercase().as_str() {
            "source" => "source",
            "split" => "split",
            "preview" => "preview",
            _ => DEFAULT_SVG_OPEN,
        }
    }

    /// Normalizes a Typst format config value: only `"split" | "source" | "preview"` allowed, rejecting `"live"` with safe fallback to `"split"`.
    #[must_use]
    pub fn normalize_typst_mode(raw: &str) -> &'static str {
        match raw.trim().to_ascii_lowercase().as_str() {
            "source" => "source",
            "split" => "split",
            "preview" => "preview",
            _ => DEFAULT_TYPST_OPEN,
        }
    }

    /// Returns a new instance with all fields independently and safely normalized (used for serialization to disk and runtime snapshots).
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self {
            markdown: Self::normalize_four_mode(&self.markdown).to_owned(),
            json: Self::normalize_four_mode(&self.json).to_owned(),
            jsonl: Self::normalize_four_mode(&self.jsonl).to_owned(),
            csv_tsv: Self::normalize_four_mode(&self.csv_tsv).to_owned(),
            svg: Self::normalize_svg_mode(&self.svg).to_owned(),
            typst: Self::normalize_typst_mode(&self.typst).to_owned(),
        }
    }

    /// Returns the canonical default open mode for an open `FormatId` string (including independent safe fallback for invalid fields).
    #[must_use]
    pub fn default_mode_for_format(&self, format_id: &str) -> &'static str {
        match format_id.trim().to_ascii_lowercase().as_str() {
            "markdown" => Self::normalize_four_mode(&self.markdown),
            "json" => Self::normalize_four_mode(&self.json),
            "json_lines" | "jsonl" => Self::normalize_four_mode(&self.jsonl),
            "csv" | "tsv" | "csv_tsv" => Self::normalize_four_mode(&self.csv_tsv),
            "svg" => Self::normalize_svg_mode(&self.svg),
            "typst" | "typ" => Self::normalize_typst_mode(&self.typst),
            "image" => "preview",
            "plain_text" => "source",
            _ => "source",
        }
    }
}
