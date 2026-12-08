// @author kongweiguang

//! 各文档格式默认打开视图模式偏好（`FormatDefaultModes`）与安全归一化逻辑。

use serde::{Deserialize, Serialize};

/// 常规四模式文档（Markdown / JSON / JSONL / CSV·TSV）的默认打开模式。
pub const DEFAULT_FOUR_MODE_OPEN: &str = "live";
/// SVG 文档的默认打开模式（严禁 `"live"`，非法值安全回退 `"preview"`）。
pub const DEFAULT_SVG_OPEN: &str = "preview";
/// Typst 文档的默认打开模式（严禁 `"live"`，非法值安全回退 `"split"`）。
pub const DEFAULT_TYPST_OPEN: &str = "split";

/// 各类文档首次打开时的默认视图模式配置；缺失或非法字段各自独立回退安全默认值。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FormatDefaultModes {
    /// Markdown 默认打开模式（`"live" | "source" | "split" | "preview"`，默认 `"live"`）。
    pub markdown: String,
    /// JSON 默认打开模式（`"live" | "source" | "split" | "preview"`，默认 `"live"`）。
    pub json: String,
    /// JSONL / NDJSON 默认打开模式（`"live" | "source" | "split" | "preview"`，默认 `"live"`）。
    pub jsonl: String,
    /// CSV / TSV 默认打开模式（`"live" | "source" | "split" | "preview"`，默认 `"live"`）。
    pub csv_tsv: String,
    /// SVG 默认打开模式（`"preview" | "source" | "split"`，默认 `"preview"`，严禁 `"live"`）。
    pub svg: String,
    /// Typst 默认打开模式（`"split" | "source" | "preview"`，默认 `"split"`，严禁 `"live"`）。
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
    /// 归一化四模式格式配置值，非法值回退 `"live"`。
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

    /// 归一化 SVG 格式配置值：仅允许 `"preview" | "source" | "split"`，拒绝 `"live"` 并安全回退 `"preview"`。
    #[must_use]
    pub fn normalize_svg_mode(raw: &str) -> &'static str {
        match raw.trim().to_ascii_lowercase().as_str() {
            "source" => "source",
            "split" => "split",
            "preview" => "preview",
            _ => DEFAULT_SVG_OPEN,
        }
    }

    /// 归一化 Typst 格式配置值：仅允许 `"split" | "source" | "preview"`，拒绝 `"live"` 并安全回退 `"split"`。
    #[must_use]
    pub fn normalize_typst_mode(raw: &str) -> &'static str {
        match raw.trim().to_ascii_lowercase().as_str() {
            "source" => "source",
            "split" => "split",
            "preview" => "preview",
            _ => DEFAULT_TYPST_OPEN,
        }
    }

    /// 返回全部字段经独立安全归一化后的新实例（用于序列化落盘与运行态快照）。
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

    /// 按开放 `FormatId` 字符串返回该格式的规范默认打开模式（含非法字段独立安全回退）。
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
