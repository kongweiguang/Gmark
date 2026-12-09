// @author kongweiguang

//! Locale-aware localization helpers for `gmark-plugin-pdf`.
//!
//! Reuses shared labels from `gmark_ui::i18n::I18nStrings` where available and
//! supplies concise Simplified Chinese / English copy for PDF navigation, zoom,
//! search, context menu, outline fallback info, and load-error diagnostics.

use std::path::Path;
use std::sync::Arc;

use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, SharedString};

/// Active display locale resolved from `I18nManager` for PDF-specific copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfLocale {
    EnUs,
    ZhCn,
}

impl PdfLocale {
    /// Resolves [`PdfLocale`] from a BCP-47 language tag (e.g. `"zh-CN"`, `"en-US"`).
    #[must_use]
    pub fn from_language_id(language_id: &str) -> Self {
        let lower = language_id.trim().to_ascii_lowercase();
        if lower.starts_with("zh") {
            Self::ZhCn
        } else {
            Self::EnUs
        }
    }

    /// Returns `true` when the active locale is Chinese.
    #[must_use]
    pub const fn is_zh(self) -> bool {
        matches!(self, Self::ZhCn)
    }
}

/// Returns the active global `I18nStrings` snapshot, falling back to `en-US` in minimal tests.
#[must_use]
pub fn current_strings(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}

/// Resolves the active [`PdfLocale`] from `I18nManager`.
#[must_use]
pub fn current_locale(cx: &App) -> PdfLocale {
    if let Some(manager) = cx.try_global::<I18nManager>() {
        let locale = PdfLocale::from_language_id(manager.current_language_id());
        if locale.is_zh() || manager.strings().menu_file == "文件" {
            return PdfLocale::ZhCn;
        }
        return PdfLocale::EnUs;
    }
    PdfLocale::EnUs
}

/// Locale-aware copy facade combining shared `I18nStrings` with PDF reader strings.
#[derive(Clone)]
pub struct PdfStrings {
    locale: PdfLocale,
    base: Arc<I18nStrings>,
}

impl PdfStrings {
    /// Builds a [`PdfStrings`] snapshot for the current GPUI `App` locale.
    #[must_use]
    pub fn for_app(cx: &App) -> Self {
        Self {
            locale: current_locale(cx),
            base: current_strings(cx),
        }
    }

    /// Builds a [`PdfStrings`] snapshot for an explicit locale and base string table.
    #[must_use]
    pub fn for_locale(locale: PdfLocale, base: Arc<I18nStrings>) -> Self {
        Self { locale, base }
    }

    /// Returns the resolved locale.
    #[must_use]
    pub const fn locale(&self) -> PdfLocale {
        self.locale
    }

    /// Returns the underlying global `I18nStrings` bundle.
    #[must_use]
    pub fn base(&self) -> &I18nStrings {
        &self.base
    }

    #[must_use]
    fn pick(&self, zh: &'static str, en: &'static str) -> SharedString {
        if self.locale.is_zh() {
            zh.into()
        } else {
            en.into()
        }
    }

    /// Status bar mode label for PDF reader tabs.
    #[must_use]
    pub fn mode_label(&self) -> SharedString {
        "PDF".into()
    }

    /// Status bar page progress label (1-based display).
    #[must_use]
    pub fn page_status_label(&self, page_index: u32, page_count: u32) -> SharedString {
        let current = page_index.saturating_add(1).min(page_count.max(1));
        if self.locale.is_zh() {
            format!("第 {current} / {page_count} 页").into()
        } else {
            format!("Page {current} / {page_count}").into()
        }
    }

    /// Status bar tooltip for page indicator.
    #[must_use]
    pub fn page_status_tooltip(&self) -> SharedString {
        self.pick("当前页码", "Current page")
    }

    /// Floating toolbar tooltip for the interactive page-jump indicator.
    #[must_use]
    pub fn go_to_page_tooltip(&self) -> SharedString {
        let key = gmark_ui::actions::format_shortcut_for_display("secondary-g");
        if self.locale.is_zh() {
            format!("跳转到页码 ({key})").into()
        } else {
            format!("Go to page ({key})").into()
        }
    }

    /// Status bar tooltip for zoom percentage.
    #[must_use]
    pub fn zoom_tooltip(&self) -> SharedString {
        self.pick("缩放比例", "Zoom")
    }

    /// Status bar tooltip for file size.
    #[must_use]
    pub fn file_size_tooltip(&self) -> SharedString {
        self.pick("文件大小", "File size")
    }

    /// Status bar badge when the backing PDF was deleted on disk.
    #[must_use]
    pub fn file_deleted_badge(&self) -> SharedString {
        self.pick("文件已删除", "Deleted")
    }

    /// Status bar tooltip for the deleted file badge.
    #[must_use]
    pub fn file_deleted_tooltip(&self) -> SharedString {
        self.pick("磁盘上的原文件已被删除", "The file was deleted on disk")
    }

    /// Previous page action label and tooltip.
    #[must_use]
    pub fn prev_page_label(&self) -> SharedString {
        self.pick("上一页", "Previous Page")
    }

    /// Next page action label and tooltip.
    #[must_use]
    pub fn next_page_label(&self) -> SharedString {
        self.pick("下一页", "Next Page")
    }

    /// Zoom in action label.
    #[must_use]
    pub fn zoom_in_label(&self) -> SharedString {
        self.pick("放大", "Zoom In")
    }

    /// Zoom out action label.
    #[must_use]
    pub fn zoom_out_label(&self) -> SharedString {
        self.pick("缩小", "Zoom Out")
    }

    /// Actual size (100%) action label.
    #[must_use]
    pub fn actual_size_label(&self) -> SharedString {
        self.pick("实际大小 (100%)", "Actual Size (100%)")
    }

    /// Fit width action label.
    #[must_use]
    pub fn fit_width_label(&self) -> SharedString {
        self.pick("适配宽度", "Fit Width")
    }

    /// Fit page action label.
    #[must_use]
    pub fn fit_page_label(&self) -> SharedString {
        self.pick("适配整页", "Fit Page")
    }

    /// Short compact toolbar button text for Fit Width.
    #[must_use]
    pub fn fit_width_short(&self) -> SharedString {
        self.pick("适宽", "Width")
    }

    /// Short compact toolbar button text for Fit Page.
    #[must_use]
    pub fn fit_page_short(&self) -> SharedString {
        self.pick("整页", "Page")
    }

    /// Find button tooltip.
    #[must_use]
    pub fn find_label(&self) -> SharedString {
        let key = gmark_ui::actions::format_shortcut_for_display("secondary-f");
        if self.locale.is_zh() {
            format!("查找 ({key})").into()
        } else {
            format!("Find ({key})").into()
        }
    }

    /// Find bar input placeholder.
    #[must_use]
    pub fn find_placeholder(&self) -> SharedString {
        self.pick("在 PDF 中查找...", "Find in PDF...")
    }

    /// Find bar previous match tooltip.
    #[must_use]
    pub fn find_prev_tooltip(&self) -> SharedString {
        self.pick("上一个匹配 (Shift+F3)", "Previous match (Shift+F3)")
    }

    /// Find bar next match tooltip.
    #[must_use]
    pub fn find_next_tooltip(&self) -> SharedString {
        self.pick("下一个匹配 (F3)", "Next match (F3)")
    }

    /// Find bar close tooltip.
    #[must_use]
    pub fn close_find_tooltip(&self) -> SharedString {
        let key = gmark_ui::actions::format_shortcut_for_display("escape");
        if self.locale.is_zh() {
            format!("关闭查找 ({key})").into()
        } else {
            format!("Close find ({key})").into()
        }
    }

    /// Find bar status counter label.
    #[must_use]
    pub fn find_counter(
        &self,
        has_query: bool,
        active_index: Option<usize>,
        total: usize,
        searching: bool,
        truncated: bool,
    ) -> SharedString {
        if !has_query {
            return SharedString::default();
        }
        if total == 0 {
            if searching {
                return self.pick("查找中...", "Searching...");
            }
            return self.pick("无结果", "No results");
        }
        let current = active_index.map_or(1, |idx| idx.saturating_add(1).min(total));
        let suffix = if truncated { "+" } else { "" };
        format!("{current} / {total}{suffix}").into()
    }

    /// Context menu item: copy selected PDF text.
    #[must_use]
    pub fn copy_selection_label(&self) -> SharedString {
        self.pick("复制选中文本", "Copy Selection")
    }

    /// Context menu item: open with system default application.
    #[must_use]
    pub fn open_with_system_label(&self) -> SharedString {
        self.base.file_open_with_system.clone().into()
    }

    /// Context menu item: reveal in OS file manager.
    #[must_use]
    pub fn reveal_in_manager_label(&self) -> SharedString {
        self.base.file_reveal_in_manager.clone().into()
    }

    /// Retry button label on failure view.
    #[must_use]
    pub fn retry_label(&self) -> SharedString {
        self.base.export_retry.clone().into()
    }

    /// Loading state prompt while PDFium opens the document.
    #[must_use]
    pub fn loading_message(&self) -> SharedString {
        self.pick("正在加载 PDF 文档...", "Loading PDF document...")
    }

    /// Empty PDF document (0 pages) notice.
    #[must_use]
    pub fn empty_document_message(&self) -> SharedString {
        self.pick(
            "该 PDF 文档不包含任何页面。",
            "This PDF document contains no pages.",
        )
    }

    /// Title shown on the PDF load failure card.
    #[must_use]
    pub fn load_failed_title(&self) -> SharedString {
        self.pick("无法打开 PDF 文档", "Unable to open PDF document")
    }

    /// Localized explanation when the PDFium runtime library cannot be loaded.
    #[must_use]
    pub fn error_missing_library(&self, detail: &str) -> SharedString {
        if self.locale.is_zh() {
            format!("未找到 PDF 渲染引擎（pdfium）：{detail}").into()
        } else {
            format!("PDF rendering runtime (pdfium) was not found: {detail}").into()
        }
    }

    /// Localized explanation when the PDF requires a password.
    #[must_use]
    pub fn error_password_protected(&self) -> SharedString {
        self.pick(
            "该 PDF 受密码保护，暂不支持在内置阅读器中解锁；可使用系统应用打开。",
            "This PDF is password-protected and cannot be unlocked here; try opening it with the system app.",
        )
    }

    /// Localized explanation when the PDF file is invalid or corrupted.
    #[must_use]
    pub fn error_corrupted(&self, detail: &str) -> SharedString {
        if self.locale.is_zh() {
            format!("PDF 文件格式无效或已损坏：{detail}").into()
        } else {
            format!("The PDF file appears invalid or corrupted: {detail}").into()
        }
    }

    /// Localized explanation for filesystem/IO errors while opening the PDF.
    #[must_use]
    pub fn error_io(&self, detail: &str) -> SharedString {
        if self.locale.is_zh() {
            format!("读取 PDF 文件失败：{detail}").into()
        } else {
            format!("Failed to read PDF file: {detail}").into()
        }
    }

    /// Document info fallback labels when the PDF has no bookmarks.
    #[must_use]
    pub fn info_pages_label(&self, count: u32) -> SharedString {
        if self.locale.is_zh() {
            format!("页数：{count}").into()
        } else {
            format!("Pages: {count}").into()
        }
    }

    /// Document info first-page dimensions label in points.
    #[must_use]
    pub fn info_page_size_label(&self, width_pt: f32, height_pt: f32) -> SharedString {
        let w = width_pt.round() as i32;
        let h = height_pt.round() as i32;
        if self.locale.is_zh() {
            format!("首页尺寸：{w} × {h} pt").into()
        } else {
            format!("Page size: {w} × {h} pt").into()
        }
    }

    /// Document info file size entry.
    #[must_use]
    pub fn info_file_size_label(&self, bytes: u64) -> SharedString {
        let formatted = format_file_size(bytes);
        if self.locale.is_zh() {
            format!("文件大小：{formatted}").into()
        } else {
            format!("File size: {formatted}").into()
        }
    }

    /// Notice shown when backing file was deleted from disk.
    #[must_use]
    pub fn file_deleted_notice(&self, path: &Path) -> SharedString {
        if self.locale.is_zh() {
            format!("文件已从磁盘删除：{}", path.display()).into()
        } else {
            format!("File was deleted on disk: {}", path.display()).into()
        }
    }

    /// Notice shown when opening an external URL fails.
    #[must_use]
    pub fn open_url_failed_notice(&self, detail: &str) -> SharedString {
        if self.locale.is_zh() {
            format!("无法打开链接：{detail}").into()
        } else {
            format!("Failed to open link: {detail}").into()
        }
    }

    /// Accessibility status summary for the PDF reader pane.
    #[must_use]
    pub fn accessibility_status(
        &self,
        page_index: u32,
        page_count: u32,
        zoom_pct: i32,
        deleted: bool,
    ) -> String {
        let mut status = if page_count > 0 {
            format!(
                "PDF · {} · {zoom_pct}%",
                self.page_status_label(page_index, page_count)
            )
        } else {
            format!("PDF · {zoom_pct}%")
        };
        if deleted {
            status.push_str(" · ");
            status.push_str(self.file_deleted_badge().as_ref());
        }
        status
    }
}

/// Formats a byte count into a concise human-readable file size string (`B`, `KB`, `MB`, `GB`).
#[must_use]
pub fn format_file_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    let value = bytes as f64;
    if value >= GB {
        format!("{:.2} GB", value / GB)
    } else if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}
