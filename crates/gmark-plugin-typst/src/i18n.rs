// @author kongweiguang

//! Locale-aware UI strings (`zh-CN` / `en-US`) for `gmark-plugin-typst`.

use std::path::Path;
use std::sync::Arc;

use crate::preview::diagnostics::PackageGuidance;
use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, SharedString};

/// Returns the active global `I18nStrings`, falling back to `en-US` in headless tests.
#[must_use]
pub fn current_i18n(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}

/// Matches BCP-47 Chinese language identifiers (`"zh"`, `"zh-CN"`, `"zh-TW"`, `"zh_Hans"`, etc.)
/// without comparing against translated UI display text.
#[must_use]
fn is_chinese_language_id(language_id: &str) -> bool {
    let bytes = language_id.trim().as_bytes();
    if bytes.len() == 2 {
        return bytes[0].eq_ignore_ascii_case(&b'z') && bytes[1].eq_ignore_ascii_case(&b'h');
    }
    bytes.len() >= 3
        && bytes[0].eq_ignore_ascii_case(&b'z')
        && bytes[1].eq_ignore_ascii_case(&b'h')
        && matches!(bytes[2], b'-' | b'_')
}

/// Compact bilingual string table for Typst preview controls, diagnostics, status bar, and menus.
#[derive(Clone)]
pub struct TypstStrings {
    base: Arc<I18nStrings>,
    zh: bool,
}

macro_rules! typst_pick_methods {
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

impl TypstStrings {
    /// Resolves localized Typst strings from the current GPUI `App` locale identifier
    /// instead of matching translated menu text.
    #[must_use]
    pub fn for_app(cx: &App) -> Self {
        let (base, zh) = cx
            .try_global::<I18nManager>()
            .map(|manager| {
                (
                    manager.strings_arc(),
                    is_chinese_language_id(manager.current_language_id()),
                )
            })
            .unwrap_or_else(|| (Arc::new(I18nStrings::en_us()), false));
        Self { base, zh }
    }

    /// Returns the underlying shared `I18nStrings`.
    #[must_use]
    pub fn base(&self) -> &I18nStrings {
        &self.base
    }

    /// Returns `true` when the active locale is Simplified Chinese.
    #[must_use]
    pub const fn is_zh(&self) -> bool {
        self.zh
    }

    #[inline]
    fn pick(&self, zh: &'static str, en: &'static str) -> SharedString {
        if self.zh { zh } else { en }.into()
    }

    #[inline]
    fn pick_str(&self, zh: &'static str, en: &'static str) -> &'static str {
        if self.zh { zh } else { en }
    }

    /// Keep the recovery steps concise, so that even in a narrow preview, the entire operation path can be displayed clearly.
    pub(crate) fn package_guidance(&self, guidance: PackageGuidance) -> SharedString {
        match guidance {
            PackageGuidance::EnableDownloads => self.pick(
                "在设置 → Typst 中打开“下载缺失的包”",
                "Enable “Download Missing Packages” in Settings → Typst",
            ),
            PackageGuidance::SaveDocument => self.pick("请先保存文档", "Save the document first"),
            PackageGuidance::WorkspaceSandbox => self.pick(
                "在设置 → Typst 中选择“工作区目录”",
                "Select “Workspace Folder” in Settings → Typst",
            ),
        }
    }

    /// Separate missing packages from restricted access, and reuse them in the empty heading and bottom summary.
    pub(crate) fn package_error_title(&self, guidance: PackageGuidance) -> SharedString {
        match guidance {
            PackageGuidance::EnableDownloads => self.pick("缺少 Typst 包", "Missing Typst package"),
            _ => self.pick("无法加载 Typst 包", "Typst package unavailable"),
        }
    }

    #[must_use]
    pub fn mode_source_label(&self) -> SharedString {
        self.base.status_bar_mode_source.clone().into()
    }

    #[must_use]
    pub fn mode_preview_label(&self) -> SharedString {
        self.base.status_bar_mode_preview.clone().into()
    }

    #[must_use]
    pub fn menu_export_selection(&self) -> SharedString {
        self.base.shell.menu_export_selection.clone().into()
    }

    typst_pick_methods! {
        mode_split_label => ("分屏", "Split"),
        prev_page_label => ("上一页", "Previous Page"),
        next_page_label => ("下一页", "Next Page"),
        page_status_tooltip => ("Typst 当前页 / 总页数", "Current Typst page / total pages"),
        zoom_out_label => ("缩小", "Zoom Out"),
        zoom_in_label => ("放大", "Zoom In"),
        actual_size_label => ("实际大小 (100%)", "Actual Size (100%)"),
        fit_width_label => ("适应宽度", "Fit Width"),
        fit_page_label => ("适应页面", "Fit Page"),
        fit_width_short => ("适宽", "Width"),
        fit_page_short => ("整页", "Page"),
        compiling_label => ("编译中…", "Compiling…"),
        recompile_label => ("重新编译", "Recompile"),
        jump_to_preview_label => ("定位到预览位置", "Jump to Preview"),
        next_error_label => ("下一个错误", "Next Error"),
        empty_preview_label => ("开始输入 Typst 源码以实时预览", "Start typing Typst source to preview"),
        empty_preview_subtitle => (
            "支持实时排版、数学公式与源码/预览双向跳转",
            "Live typesetting, math equations, and bidirectional source-preview sync"
        ),
        compile_error_empty_label => (
            "存在编译错误，请查看下方诊断信息",
            "Compilation failed — check diagnostics below"
        ),
        diagnostics_tooltip => (
            "点击展开或收起 Typst 编译诊断",
            "Click to expand or collapse Typst diagnostics"
        ),
        diagnostics_jump_tooltip => (
            "点击跳转到对应源码位置",
            "Click to jump to source location"
        ),
        switch_to_split_tooltip => ("切换到分屏预览", "Switch to Split Preview"),
        source_error_pill_tooltip => (
            "存在 Typst 诊断，点击在分屏中查看",
            "Typst diagnostics present — click to inspect in Split view"
        ),
        menu_insert_submenu => ("插入", "Insert"),
        /// Localized label for the Typst zoom, fit, and page-navigation submenu.
        ///
        /// Kept distinct from [`Self::mode_preview_label`] (`"Preview"` and its localized label) so the top-level
        /// Typst menu never shows two identically named entries.
        menu_preview_submenu => ("缩放与翻页", "Zoom & Page"),
        menu_insert_heading => ("标题 (= )", "Heading (= )"),
        menu_insert_bold => ("加粗 (*…*)", "Bold (*…*)"),
        menu_insert_italic => ("斜体 (_…_)", "Italic (_…_)"),
        menu_insert_inline_math => ("行内公式 ($…$)", "Inline Math ($…$)"),
        menu_insert_display_math => ("块级公式 ($ … $)", "Display Math ($ … $)"),
        menu_insert_code_block => ("代码块", "Code Block"),
        menu_insert_table => ("表格 (#table)", "Table (#table)"),
        menu_insert_image => ("图片 (#image)", "Image (#image)"),
        menu_insert_outline => ("目录 (#outline)", "Table of Contents (#outline)"),
        menu_insert_pagebreak => ("分页符 (#pagebreak)", "Page Break (#pagebreak)"),
        menu_export_markdown => ("导出为 Markdown (.md)…", "Export Markdown (.md)…"),
        menu_export_pdf => ("导出为 PDF…", "Export PDF…"),
        menu_export_png => ("导出为 PNG…", "Export PNG…"),
        menu_export_svg => ("导出为 SVG…", "Export SVG…"),
    }

    #[must_use]
    pub fn page_of_label(&self, current_1_based: usize, total: usize) -> SharedString {
        if self.zh {
            format!("第 {current_1_based} / {total} 页")
        } else {
            format!("Page {current_1_based} of {total}")
        }
        .into()
    }

    #[must_use]
    pub fn page_compact_label(&self, current_1_based: usize, total: usize) -> SharedString {
        format!("{current_1_based} / {total}").into()
    }

    #[must_use]
    pub fn page_count_status(&self, current_1_based: usize, total: usize) -> SharedString {
        if self.zh {
            format!("{current_1_based}/{total} 页")
        } else if total == 1 {
            "1 page".to_owned()
        } else {
            format!("{current_1_based}/{total} pages")
        }
        .into()
    }

    #[must_use]
    pub fn error_count_badge(&self, errors: usize, warnings: usize) -> SharedString {
        if self.zh {
            match (errors, warnings) {
                (e, 0) => format!("{e} 个错误"),
                (0, w) => format!("{w} 个警告"),
                (e, w) => format!("{e} 错误 · {w} 警告"),
            }
        } else {
            match (errors, warnings) {
                (1, 0) => "1 error".to_owned(),
                (e, 0) => format!("{e} errors"),
                (0, 1) => "1 warning".to_owned(),
                (0, w) => format!("{w} warnings"),
                (e, w) => format!("{e} err · {w} warn"),
            }
        }
        .into()
    }

    #[must_use]
    pub fn diagnostics_external_file_tooltip(&self, path: &str) -> SharedString {
        format!(
            "{}{path}",
            self.pick_str("来自引用文件：", "From included file: ")
        )
        .into()
    }

    #[must_use]
    pub fn saved_as_notice(&self, path: &Path) -> SharedString {
        format!(
            "{}{}",
            self.pick_str("已保存至 ", "Saved as "),
            path.display()
        )
        .into()
    }

    #[must_use]
    pub fn save_failed_notice(&self, err: &str) -> SharedString {
        format!("{}{err}", self.pick_str("保存失败：", "Save failed: ")).into()
    }

    #[must_use]
    pub fn file_deleted_notice(&self, path: &Path) -> SharedString {
        format!(
            "{}{}",
            self.pick_str("磁盘上的文件已被删除：", "File was deleted from disk: "),
            path.display()
        )
        .into()
    }

    #[must_use]
    pub fn info_pages_label(&self, count: usize) -> String {
        format!("{}{count}", self.pick_str("页数: ", "Pages: "))
    }
}

#[cfg(test)]
#[path = "../tests/unit/i18n_package_guidance.rs"]
mod package_guidance_tests;
