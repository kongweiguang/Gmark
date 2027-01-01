// @author kongweiguang

//! Logic for matching the icons in the status bar selector with the activated items (split from `overlay/render.rs` to keep the single-file structure concise).

use gmark_ui::i18n::I18nStrings;

const MODE_LIVE_ICON: &str = "icon/ui/live.svg";
const MODE_SOURCE_ICON: &str = "icon/ui/source.svg";
const MODE_SPLIT_ICON: &str = "icon/ui/split.svg";
const MODE_PREVIEW_ICON: &str = "icon/ui/preview.svg";

/// Returns the 15px vector icon path corresponding to the selected option in the view mode selector.
#[must_use]
pub fn mode_picker_icon_for_item_id(item_id: &str) -> &'static str {
    match item_id {
        "mode-source" => MODE_SOURCE_ICON,
        "mode-split" => MODE_SPLIT_ICON,
        "mode-preview" => MODE_PREVIEW_ICON,
        _ => MODE_LIVE_ICON,
    }
}

/// Determine whether the options displayed in the status bar correspond to the currently active view mode or line wrap (compatible with Chinese-English text localization mode).
pub fn is_status_picker_entry_active(
    category: &str,
    item_id: &str,
    active_mode: Option<&str>,
    active_line_ending: Option<&str>,
    strings: &I18nStrings,
) -> bool {
    match category {
        "view_mode" => {
            let Some(mode) = active_mode else {
                return false;
            };
            let trimmed = mode.trim();
            let lower = trimmed.to_ascii_lowercase();
            let matches_i18n = |s: &str| trimmed.eq_ignore_ascii_case(s.trim());
            match item_id {
                "mode-live" => {
                    matches!(
                        lower.as_str(),
                        "live" | "rendered" | "table" | "json graph" | "jsonl" | "structure"
                    ) || matches!(
                        trimmed,
                        "实时"
                            | "实时编辑"
                            | "实时预览"
                            | "表格"
                            | "JSON 图谱"
                            | "json 图谱"
                            | "结构化"
                    ) || matches_i18n(&strings.status_bar_mode_rendered)
                        || matches_i18n(&strings.view_mode_rendered)
                }
                "mode-source" => {
                    matches!(lower.as_str(), "source" | "paged source")
                        || matches!(trimmed, "源码" | "分页源码")
                        || matches_i18n(&strings.status_bar_mode_source)
                        || matches_i18n(&strings.view_mode_source)
                }
                "mode-split" => {
                    matches!(lower.as_str(), "split" | "source & preview")
                        || matches!(trimmed, "分屏" | "源码与预览")
                        || matches_i18n(&strings.status_bar_mode_split)
                }
                "mode-preview" => {
                    matches!(lower.as_str(), "preview" | "svg preview" | "image")
                        || matches!(trimmed, "预览" | "SVG 预览" | "svg 预览" | "图片")
                        || matches_i18n(&strings.status_bar_mode_preview)
                }
                "mode-structure" => {
                    matches!(
                        lower.as_str(),
                        "table" | "json graph" | "jsonl" | "structure"
                    ) || matches!(trimmed, "表格" | "JSON 图谱" | "json 图谱" | "结构化")
                }
                _ => false,
            }
        }
        "line_ending" => {
            let Some(eol) = active_line_ending else {
                return false;
            };
            let lower = eol.trim().to_ascii_lowercase();
            match item_id {
                "line-ending-lf" => lower == "lf",
                "line-ending-crlf" => lower == "crlf",
                "line-ending-cr" => lower == "cr",
                _ => false,
            }
        }
        _ => false,
    }
}
