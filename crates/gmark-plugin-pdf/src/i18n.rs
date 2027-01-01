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
        if language_id.trim().to_ascii_lowercase().starts_with("zh") {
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

/// Resolves the active [`PdfLocale`] strictly from `I18nManager::current_language_id()` (BUG-040).
#[must_use]
pub fn current_locale(cx: &App) -> PdfLocale {
    cx.try_global::<I18nManager>()
        .map(|manager| PdfLocale::from_language_id(manager.current_language_id()))
        .unwrap_or(PdfLocale::EnUs)
}

/// Locale-aware copy facade combining shared `I18nStrings` with PDF reader strings.
#[derive(Clone)]
pub struct PdfStrings {
    locale: PdfLocale,
    base: Arc<I18nStrings>,
}

macro_rules! pdf_pick_methods {
    ($( $(#[$meta:meta])* $name:ident => ($zh:literal, $en:literal) ),+ $(,)?) => {
        $(
            $(#[$meta])*
            #[must_use]
            pub fn $name(&self) -> SharedString {
                self.pick($zh, $en)
            }
        )+
    };
}

macro_rules! pdf_base_methods {
    ($( $(#[$meta:meta])* $name:ident => $field:ident ),+ $(,)?) => {
        $(
            $(#[$meta])*
            #[must_use]
            pub fn $name(&self) -> SharedString {
                self.base.$field.clone().into()
            }
        )+
    };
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

    #[inline]
    fn pick(&self, zh: &'static str, en: &'static str) -> SharedString {
        if self.locale.is_zh() { zh } else { en }.into()
    }

    #[inline]
    fn pick_str(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.locale.is_zh() { zh } else { en }
    }

    /// Status bar mode label for PDF reader tabs.
    #[must_use]
    pub fn mode_label(&self) -> SharedString {
        "PDF".into()
    }

    pdf_base_methods! {
        /// Context menu item: open with system default application.
        open_with_system_label => file_open_with_system,
        /// Context menu item: reveal in OS file manager.
        reveal_in_manager_label => file_reveal_in_manager,
        /// Retry button label on failure view.
        retry_label => export_retry,
    }

    pdf_pick_methods! {
        /// Status bar tooltip for page indicator.
        page_status_tooltip => ("当前页码", "Current page"),
        /// Status bar tooltip for zoom percentage.
        zoom_tooltip => ("缩放比例", "Zoom"),
        /// Status bar tooltip for file size.
        file_size_tooltip => ("文件大小", "File size"),
        /// Status bar badge when the backing PDF was deleted on disk.
        file_deleted_badge => ("文件已删除", "Deleted"),
        /// Status bar tooltip for the deleted file badge.
        file_deleted_tooltip => ("磁盘上的原文件已被删除", "The file was deleted on disk"),
        /// Previous page action label and tooltip.
        prev_page_label => ("上一页", "Previous Page"),
        /// Next page action label and tooltip.
        next_page_label => ("下一页", "Next Page"),
        /// Zoom in action label.
        zoom_in_label => ("放大", "Zoom In"),
        /// Zoom out action label.
        zoom_out_label => ("缩小", "Zoom Out"),
        /// Actual size (100%) action label.
        actual_size_label => ("实际大小 (100%)", "Actual Size (100%)"),
        /// Fit width action label.
        fit_width_label => ("适配宽度", "Fit Width"),
        /// Fit page action label.
        fit_page_label => ("适配整页", "Fit Page"),
        /// Short compact toolbar button text for Fit Width.
        fit_width_short => ("适宽", "Width"),
        /// Short compact toolbar button text for Fit Page.
        fit_page_short => ("整页", "Page"),
        /// Find bar input placeholder.
        find_placeholder => ("在 PDF 中查找...", "Find in PDF..."),
        /// Find bar previous match tooltip.
        find_prev_tooltip => ("上一个匹配 (Shift+F3)", "Previous match (Shift+F3)"),
        /// Find bar next match tooltip.
        find_next_tooltip => ("下一个匹配 (F3)", "Next match (F3)"),
        /// Context menu item: copy selected PDF text.
        copy_selection_label => ("复制选中文本", "Copy Selection"),
        /// Loading state prompt while PDFium opens the document.
        loading_message => ("正在加载 PDF 文档...", "Loading PDF document..."),
        /// Empty PDF document (0 pages) notice.
        empty_document_message => ("该 PDF 文档不包含任何页面。", "This PDF document contains no pages."),
        /// Title shown on the PDF load failure card.
        load_failed_title => ("无法打开 PDF 文档", "Unable to open PDF document"),
        /// Localized explanation when the PDF requires a password.
        error_password_protected => (
            "该 PDF 受密码保护，暂不支持在内置阅读器中解锁；可使用系统应用打开。",
            "This PDF is password-protected and cannot be unlocked here; try opening it with the system app."
        ),
    }

    fn shortcut_tooltip(&self, action: &str, zh: &'static str, en: &'static str) -> SharedString {
        let key = gmark_ui::actions::format_shortcut_for_display(action);
        format!("{} ({key})", self.pick_str(zh, en)).into()
    }

    /// Status bar page progress label (1-based display).
    #[must_use]
    pub fn page_status_label(&self, page_index: u32, page_count: u32) -> SharedString {
        let current = page_index.saturating_add(1).min(page_count.max(1));
        if self.locale.is_zh() {
            format!("第 {current} / {page_count} 页")
        } else {
            format!("Page {current} / {page_count}")
        }
        .into()
    }

    /// Floating toolbar tooltip for the interactive page-jump indicator.
    #[must_use]
    pub fn go_to_page_tooltip(&self) -> SharedString {
        self.shortcut_tooltip("secondary-g", "跳转到页码", "Go to page")
    }

    /// Find button tooltip.
    #[must_use]
    pub fn find_label(&self) -> SharedString {
        self.shortcut_tooltip("secondary-f", "查找", "Find")
    }

    /// Find bar close tooltip.
    #[must_use]
    pub fn close_find_tooltip(&self) -> SharedString {
        self.shortcut_tooltip("escape", "关闭查找", "Close find")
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
            return if searching {
                self.pick("查找中...", "Searching...")
            } else {
                self.pick("无结果", "No results")
            };
        }
        let current = active_index.map_or(1, |idx| idx.saturating_add(1).min(total));
        let suffix = if truncated { "+" } else { "" };
        format!("{current} / {total}{suffix}").into()
    }

    /// Localized explanation when the PDFium runtime library cannot be loaded.
    #[must_use]
    pub fn error_missing_library(&self, detail: &str) -> SharedString {
        format!(
            "{}{detail}",
            self.pick_str(
                "未找到 PDF 渲染引擎（pdfium）：",
                "PDF rendering runtime (pdfium) was not found: "
            )
        )
        .into()
    }

    /// Localized explanation when the PDF file is invalid or corrupted.
    #[must_use]
    pub fn error_corrupted(&self, detail: &str) -> SharedString {
        format!(
            "{}{detail}",
            self.pick_str(
                "PDF 文件格式无效或已损坏：",
                "The PDF file appears invalid or corrupted: "
            )
        )
        .into()
    }

    /// Localized explanation for filesystem/IO errors while opening the PDF.
    #[must_use]
    pub fn error_io(&self, detail: &str) -> SharedString {
        format!(
            "{}{detail}",
            self.pick_str("读取 PDF 文件失败：", "Failed to read PDF file: ")
        )
        .into()
    }

    /// Document info fallback labels when the PDF has no bookmarks.
    #[must_use]
    pub fn info_pages_label(&self, count: u32) -> SharedString {
        format!("{}{count}", self.pick_str("页数：", "Pages: ")).into()
    }

    /// Document info first-page dimensions label in points.
    #[must_use]
    pub fn info_page_size_label(&self, width_pt: f32, height_pt: f32) -> SharedString {
        let (w, h) = (width_pt.round() as i32, height_pt.round() as i32);
        format!("{}{w} × {h} pt", self.pick_str("首页尺寸：", "Page size: ")).into()
    }

    /// Document info file size entry.
    #[must_use]
    pub fn info_file_size_label(&self, bytes: u64) -> SharedString {
        let formatted = format_file_size(bytes);
        format!("{}{formatted}", self.pick_str("文件大小：", "File size: ")).into()
    }

    /// Notice shown when backing file was deleted from disk.
    #[must_use]
    pub fn file_deleted_notice(&self, path: &Path) -> SharedString {
        format!(
            "{}{}",
            self.pick_str("文件已从磁盘删除：", "File was deleted on disk: "),
            path.display()
        )
        .into()
    }

    /// Notice shown when opening an external URL fails.
    #[must_use]
    pub fn open_url_failed_notice(&self, detail: &str) -> SharedString {
        format!(
            "{}{detail}",
            self.pick_str("无法打开链接：", "Failed to open link: ")
        )
        .into()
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
