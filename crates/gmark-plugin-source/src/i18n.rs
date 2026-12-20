// @author kongweiguang

//! Locale-aware UI strings for `gmark-plugin-source`.
//!
//! Reuses `gmark_ui::i18n::I18nManager` / `I18nStrings` whenever a key already exists,
//! and provides concise Simplified Chinese / English fallbacks for source-specific labels.

use std::path::Path;
use std::sync::Arc;

use gmark_document_core::{FormatId, TextEncoding};
use gmark_source_tools::SourceLanguage;
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, SharedString};

use crate::window::text_encoding_label;

/// Returns the current global `I18nStrings` snapshot, falling back to `en-US` in headless tests.
#[must_use]
pub fn current_strings(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}

/// Returns `true` when `language_id` selects a Chinese locale (`zh`, `zh-CN`, `zh-Hans`, etc.).
#[must_use]
pub fn is_chinese_language_id(language_id: &str) -> bool {
    language_id.trim().to_ascii_lowercase().starts_with("zh")
}

/// Returns `true` when the active global `I18nManager` locale is Chinese.
#[must_use]
pub fn is_chinese(cx: &App) -> bool {
    if let Some(manager) = cx.try_global::<I18nManager>() {
        return is_chinese_language_id(manager.current_language_id())
            || manager.strings().menu_file == "文件";
    }
    false
}

/// Maps `format_id` and detected `source_language` to a clean human-readable status-bar label.
///
/// Ensures CSV/TSV/JSONL/JSON/SVG never degrade to raw `"text"`, `"html"`, or internal `"json_lines"`.
#[must_use]
pub fn format_language_label(format_id: FormatId, source_language: SourceLanguage) -> &'static str {
    if format_id == FormatId::SVG {
        return "SVG";
    }
    if format_id == FormatId::CSV {
        return "CSV";
    }
    if format_id == FormatId::TSV {
        return "TSV";
    }
    if format_id == FormatId::JSON_LINES {
        return "JSONL";
    }
    if format_id == FormatId::JSON {
        return "JSON";
    }
    match source_language {
        SourceLanguage::Json => "JSON",
        SourceLanguage::JsonLines => "JSONL",
        _ => source_language.display_name(),
    }
}

/// Path-aware variant of [`format_language_label`] so `.svg`/`.csv`/`.tsv`/`.json`/`.jsonl`
/// files opened in Paged or plain source mode still display their true language label.
#[must_use]
pub fn format_language_label_for_path(
    format_id: FormatId,
    file_path: Option<&Path>,
    source_language: SourceLanguage,
) -> &'static str {
    if let Some(ext) = file_path
        .and_then(Path::extension)
        .and_then(|ext| ext.to_str())
    {
        match ext.to_ascii_lowercase().as_str() {
            "svg" => return "SVG",
            "csv" => return "CSV",
            "tsv" | "tab" => return "TSV",
            "jsonl" | "ndjson" => return "JSONL",
            "json" | "jsonc" | "geojson" => return "JSON",
            _ => {}
        }
    }
    format_language_label(format_id, source_language)
}

/// Localized top banner notice shown when a file is opened in Large-File Paged Source mode.
#[must_use]
pub fn paged_mode_banner(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(
            "大文件分页源码模式：按视口流式加载，已禁用实时渲染、代码折叠与格式化以保持流畅。",
        )
    } else {
        SharedString::from(
            "Large-file Paged Source mode: streaming viewport only; live preview, folding, and formatting are disabled.",
        )
    }
}

/// Localized placeholder for the Find input box.
#[must_use]
pub fn find_placeholder(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).find_query_placeholder.clone())
}

/// Localized placeholder for the Replace input box.
#[must_use]
pub fn replace_placeholder(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).find_replace_placeholder.clone())
}

/// Localized placeholder for the Go-To-Line / Go-To-Byte input box.
#[must_use]
pub fn go_to_placeholder(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("行[:列] 或 :字节偏移…")
    } else {
        SharedString::from("Line[:Column] or :Byte…")
    }
}

/// Localized untitled tab title.
#[must_use]
pub fn untitled_title(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("未命名")
    } else {
        SharedString::from("Untitled")
    }
}

/// Localized read-only non-UTF-8 top banner message.
#[must_use]
pub fn read_only_encoding_banner(cx: &App, encoding_label: &str) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("只读（{encoding_label}）：转换为 UTF-8 后可编辑。"))
    } else {
        SharedString::from(format!(
            "Read-only ({encoding_label}): convert to UTF-8 to enable editing."
        ))
    }
}

/// Localized "Convert to UTF-8" button label.
#[must_use]
pub fn convert_to_utf8_button(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).encoding_convert_utf8.clone())
}

/// Localized status text shown after converting encoding to UTF-8.
#[must_use]
pub fn converted_utf8_status(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("已转换为 UTF-8（未保存）")
    } else {
        SharedString::from("Converted encoding to UTF-8 (unsaved)")
    }
}

/// Localized error notice when converting encoding to UTF-8 fails.
#[must_use]
pub fn convert_utf8_failed_message(cx: &App, error: &str) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("转换为 UTF-8 失败：{error}"))
    } else {
        SharedString::from(format!("Failed to convert encoding to UTF-8: {error}"))
    }
}

/// Localized external conflict top banner message.
#[must_use]
pub fn external_conflict_banner(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("磁盘上的文件已被外部修改，请选择重新加载或覆盖保存。")
    } else {
        SharedString::from("File changed externally on disk. Reload from disk or overwrite.")
    }
}

/// Localized external conflict modal title.
#[must_use]
pub fn external_conflict_modal_title(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).external_change_title.clone())
}

/// Localized external conflict modal detail text.
#[must_use]
pub fn external_conflict_modal_detail(cx: &App, path: Option<&Path>) -> SharedString {
    let target = path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| untitled_title(cx).to_string());
    if is_chinese(cx) {
        SharedString::from(format!("磁盘上的文件已发生外部变更：{target}"))
    } else {
        SharedString::from(format!("External changes detected on disk: {target}"))
    }
}

/// Localized button label for reloading from disk.
#[must_use]
pub fn reload_from_disk_button(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).external_change_reload.clone())
}

/// Localized button label for overwriting disk file.
#[must_use]
pub fn overwrite_disk_button(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).external_change_overwrite.clone())
}

/// Localized "Searching…" text for Find panel.
#[must_use]
pub fn searching_label(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).large_document_text("searching"))
}

/// Localized "No results" text for Find panel.
#[must_use]
pub fn no_results_label(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).find_no_results.clone())
}

/// Localized "Replace" button label.
#[must_use]
pub fn replace_button(cx: &App) -> SharedString {
    SharedString::from(current_strings(cx).find_replace.clone())
}

/// Localized "Replace All" button label.
#[must_use]
pub fn replace_all_button(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("全部替换")
    } else {
        SharedString::from("All")
    }
}

/// Localized Go-To mode toggle label (`"字节"` / `"Byte"` or `"行"` / `"Line"`).
#[must_use]
pub fn go_to_mode_label(cx: &App, is_byte: bool) -> SharedString {
    let strings = current_strings(cx);
    if is_byte {
        SharedString::from(strings.large_document_text("byte"))
    } else {
        SharedString::from(strings.large_document_text("line"))
    }
}

/// Localized formatting error when document is read-only.
#[must_use]
pub fn cannot_format_read_only(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("只读文档无法格式化。")
    } else {
        SharedString::from("Cannot format read-only document.")
    }
}

/// Localized formatting error in paged large-file mode.
#[must_use]
pub fn formatting_unavailable_paged(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("大文件分页模式下暂不支持格式化。")
    } else {
        SharedString::from("Formatting is unavailable in Paged large-file mode.")
    }
}

/// Localized formatting error when selection is empty.
#[must_use]
pub fn select_text_to_format(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("请先选中需要格式化的文本。")
    } else {
        SharedString::from("Select text to format.")
    }
}

/// Localized active formatting status label.
#[must_use]
pub fn formatting_status(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("正在格式化…")
    } else {
        SharedString::from("Formatting…")
    }
}

/// Localized warning when non-UTF-8 encoding confirmation is needed before saving.
#[must_use]
pub fn confirm_encoding_before_save(cx: &App, encoding: &TextEncoding) -> SharedString {
    let label = text_encoding_label(encoding);
    if is_chinese(cx) {
        SharedString::from(format!("保存前请先确认 {label} 编码转换策略。"))
    } else {
        SharedString::from(format!(
            "Confirm encoding conversion for {label} before saving."
        ))
    }
}

/// Localized modal title when saving a non-UTF-8 file requires encoding confirmation.
#[must_use]
pub fn encoding_conversion_modal_title(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("确认非 UTF-8 编码保存")
    } else {
        SharedString::from("Confirm Non-UTF-8 Encoding Conversion")
    }
}

/// Localized modal detail when saving a non-UTF-8 file requires encoding confirmation.
#[must_use]
pub fn encoding_conversion_modal_detail(
    cx: &App,
    path: Option<&Path>,
    encoding: &TextEncoding,
) -> SharedString {
    let label = text_encoding_label(encoding);
    let target = path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| untitled_title(cx).to_string());
    if is_chinese(cx) {
        SharedString::from(format!(
            "文件「{target}」当前编码为 {label}，请先转换为 UTF-8 后保存或取消本次保存。"
        ))
    } else {
        SharedString::from(format!(
            "File \"{target}\" uses {label}. Convert to UTF-8 before saving or cancel."
        ))
    }
}

/// Localized warning when saving is blocked by an external file conflict.
#[must_use]
pub fn external_conflict_save_warning(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("磁盘上的文件已发生外部变更，请重新加载、覆盖保存或另存为。")
    } else {
        SharedString::from("File changed externally on disk; reload, overwrite, or save as.")
    }
}

/// Localized info notice when an untitled document requires a Save As path.
#[must_use]
pub fn untitled_requires_save_as(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("未命名文档请先通过「另存为」选择保存路径。")
    } else {
        SharedString::from("Untitled document requires a Save As path.")
    }
}

/// Localized info notice when a Save As path payload is empty or invalid.
#[must_use]
pub fn invalid_save_as_path(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("另存为路径无效。")
    } else {
        SharedString::from("Invalid Save As target path.")
    }
}

/// Localized info notice after saving a document to `path`.
#[must_use]
pub fn saved_document_notice(cx: &App, path: &Path) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("已保存到 {}", path.display()))
    } else {
        SharedString::from(format!("Saved to {}", path.display()))
    }
}

/// Localized info notice after reloading a document from disk.
#[must_use]
pub fn reloaded_from_disk_notice(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("已从磁盘重新加载文档。")
    } else {
        SharedString::from("Reloaded document from disk.")
    }
}

/// Localized warning notice when the bound file was deleted in the workspace.
#[must_use]
pub fn file_deleted_on_disk_warning(cx: &App, path: &Path) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("磁盘上的文件已被删除：{}", path.display()))
    } else {
        SharedString::from(format!("File was deleted on disk: {}", path.display()))
    }
}

/// Localized warning when recovery checkpoint fails after save or reload.
#[must_use]
pub fn recovery_checkpoint_failed_message(cx: &App, error: &str) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("崩溃恢复检查点写入失败：{error}"))
    } else {
        SharedString::from(format!("Failed to write recovery checkpoint: {error}"))
    }
}

/// Localized warning when enqueuing a recovery edit record fails.
#[must_use]
pub fn recovery_record_failed_message(cx: &App, error: &str) -> SharedString {
    if is_chinese(cx) {
        SharedString::from(format!("崩溃恢复日志写入失败：{error}"))
    } else {
        SharedString::from(format!("Failed to write recovery journal entry: {error}"))
    }
}

/// Localized error when editing a read-only non-UTF-8 file.
#[must_use]
pub fn read_only_edit_error(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("非 UTF-8 文件处于只读保护，请先转换为 UTF-8 后再编辑。")
    } else {
        SharedString::from("Non-UTF-8 file is read-only. Convert to UTF-8 before editing.")
    }
}

/// Localized error when replacing inside a read-only non-UTF-8 file.
#[must_use]
pub fn read_only_replace_error(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("非 UTF-8 文件处于只读保护，请先转换为 UTF-8 后再替换。")
    } else {
        SharedString::from("Non-UTF-8 file is read-only. Convert to UTF-8 before replacing.")
    }
}

/// Localized error when the native clipboard refuses a cut/copy write.
#[must_use]
pub fn clipboard_copy_failed_error(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("访问系统剪贴板失败，请重试。")
    } else {
        SharedString::from("System clipboard operation failed; please try again.")
    }
}

/// Localized error when selection exceeds system clipboard limit.
#[must_use]
pub fn selection_clipboard_limit_error(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("所选内容超出系统剪贴板大小限制。")
    } else {
        SharedString::from("Selection exceeds clipboard limit.")
    }
}

/// Localized error when clipboard payload exceeds safe paste limit.
#[must_use]
pub fn clipboard_paste_limit_error(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("剪贴板内容超出安全粘贴大小限制。")
    } else {
        SharedString::from("Clipboard payload exceeds safe paste limit.")
    }
}

/// Localized error when Go-To input is empty.
#[must_use]
pub fn go_to_empty_error(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("请输入行号或字节偏移")
    } else {
        SharedString::from("Enter a line number or byte offset")
    }
}

/// Localized error when Go-To byte offset is invalid.
#[must_use]
pub fn go_to_invalid_byte_error(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("字节偏移无效")
    } else {
        SharedString::from("Invalid byte offset")
    }
}

/// Localized error when Go-To line number is invalid.
#[must_use]
pub fn go_to_invalid_line_error(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("行号无效")
    } else {
        SharedString::from("Invalid line number")
    }
}

/// Localized error when Go-To column number is invalid.
#[must_use]
pub fn go_to_invalid_column_error(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("列号无效")
    } else {
        SharedString::from("Invalid column number")
    }
}

/// Localized explanation when a Paged large file keeps unwrapped rendering.
#[must_use]
pub fn soft_wrap_unavailable_paged(cx: &App) -> SharedString {
    if is_chinese(cx) {
        SharedString::from("大文件分页模式暂不支持自动换行")
    } else {
        SharedString::from("Soft wrap is unavailable in paged large-file mode")
    }
}
