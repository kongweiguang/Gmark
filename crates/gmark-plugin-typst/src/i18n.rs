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

/// Compact bilingual string table for Typst preview controls, diagnostics, status bar, and menus.
#[derive(Clone)]
pub struct TypstStrings {
    base: Arc<I18nStrings>,
    zh: bool,
}

impl TypstStrings {
    /// 保持恢复步骤简短，让窄预览也能展示完整操作路径。
    pub(crate) fn package_guidance(&self, guidance: PackageGuidance) -> SharedString {
        match (self.zh, guidance) {
            (true, PackageGuidance::EnableDownloads) => "在设置 → Typst 中打开“下载缺失的包”",
            (false, PackageGuidance::EnableDownloads) => {
                "Enable “Download Missing Packages” in Settings → Typst"
            }
            (true, PackageGuidance::SaveDocument) => "请先保存文档",
            (false, PackageGuidance::SaveDocument) => "Save the document first",
            (true, PackageGuidance::WorkspaceSandbox) => "在设置 → Typst 中选择“工作区目录”",
            (false, PackageGuidance::WorkspaceSandbox) => {
                "Select “Workspace Folder” in Settings → Typst"
            }
        }
        .into()
    }

    /// 将缺包与访问受限区分开，并复用于空态标题和底部摘要。
    pub(crate) fn package_error_title(&self, guidance: PackageGuidance) -> SharedString {
        match (self.zh, guidance) {
            (true, PackageGuidance::EnableDownloads) => "缺少 Typst 包",
            (false, PackageGuidance::EnableDownloads) => "Missing Typst package",
            (true, _) => "无法加载 Typst 包",
            (false, _) => "Typst package unavailable",
        }
        .into()
    }
    /// Resolves localized Typst strings from the current GPUI `App` locale.
    #[must_use]
    pub fn for_app(cx: &App) -> Self {
        let base = current_i18n(cx);
        let zh = base.menu_file == "文件";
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

    #[must_use]
    pub fn mode_source_label(&self) -> SharedString {
        self.base.status_bar_mode_source.clone().into()
    }

    #[must_use]
    pub fn mode_split_label(&self) -> SharedString {
        if self.zh { "分屏" } else { "Split" }.into()
    }

    #[must_use]
    pub fn mode_preview_label(&self) -> SharedString {
        self.base.status_bar_mode_preview.clone().into()
    }

    #[must_use]
    pub fn prev_page_label(&self) -> SharedString {
        if self.zh {
            "上一页"
        } else {
            "Previous Page"
        }
        .into()
    }

    #[must_use]
    pub fn next_page_label(&self) -> SharedString {
        if self.zh { "下一页" } else { "Next Page" }.into()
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
    pub fn page_status_tooltip(&self) -> SharedString {
        if self.zh {
            "Typst 当前页 / 总页数"
        } else {
            "Current Typst page / total pages"
        }
        .into()
    }

    #[must_use]
    pub fn zoom_out_label(&self) -> SharedString {
        if self.zh { "缩小" } else { "Zoom Out" }.into()
    }

    #[must_use]
    pub fn zoom_in_label(&self) -> SharedString {
        if self.zh { "放大" } else { "Zoom In" }.into()
    }

    #[must_use]
    pub fn actual_size_label(&self) -> SharedString {
        if self.zh {
            "实际大小 (100%)"
        } else {
            "Actual Size (100%)"
        }
        .into()
    }

    #[must_use]
    pub fn fit_width_label(&self) -> SharedString {
        if self.zh { "适应宽度" } else { "Fit Width" }.into()
    }

    #[must_use]
    pub fn fit_page_label(&self) -> SharedString {
        if self.zh { "适应页面" } else { "Fit Page" }.into()
    }

    #[must_use]
    pub fn fit_width_short(&self) -> SharedString {
        if self.zh { "适宽" } else { "Width" }.into()
    }

    #[must_use]
    pub fn fit_page_short(&self) -> SharedString {
        if self.zh { "整页" } else { "Page" }.into()
    }

    #[must_use]
    pub fn compiling_label(&self) -> SharedString {
        if self.zh {
            "编译中…"
        } else {
            "Compiling…"
        }
        .into()
    }

    #[must_use]
    pub fn recompile_label(&self) -> SharedString {
        if self.zh { "重新编译" } else { "Recompile" }.into()
    }

    #[must_use]
    pub fn jump_to_preview_label(&self) -> SharedString {
        if self.zh {
            "定位到预览位置"
        } else {
            "Jump to Preview"
        }
        .into()
    }

    #[must_use]
    pub fn next_error_label(&self) -> SharedString {
        if self.zh {
            "下一个错误"
        } else {
            "Next Error"
        }
        .into()
    }

    #[must_use]
    pub fn empty_preview_label(&self) -> SharedString {
        if self.zh {
            "开始输入 Typst 源码以实时预览"
        } else {
            "Start typing Typst source to preview"
        }
        .into()
    }

    #[must_use]
    pub fn empty_preview_subtitle(&self) -> SharedString {
        if self.zh {
            "支持实时排版、数学公式与点击反跳源码"
        } else {
            "Live typesetting, math equations, and click-to-source sync"
        }
        .into()
    }

    #[must_use]
    pub fn compile_error_empty_label(&self) -> SharedString {
        if self.zh {
            "存在编译错误，请查看下方诊断信息"
        } else {
            "Compilation failed — check diagnostics below"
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
    pub fn diagnostics_tooltip(&self) -> SharedString {
        if self.zh {
            "点击展开或收起 Typst 编译诊断"
        } else {
            "Click to expand or collapse Typst diagnostics"
        }
        .into()
    }

    #[must_use]
    pub fn diagnostics_jump_tooltip(&self) -> SharedString {
        if self.zh {
            "点击跳转到对应源码位置"
        } else {
            "Click to jump to source location"
        }
        .into()
    }

    #[must_use]
    pub fn diagnostics_external_file_tooltip(&self, path: &str) -> SharedString {
        if self.zh {
            format!("来自引用文件：{path}")
        } else {
            format!("From included file: {path}")
        }
        .into()
    }

    #[must_use]
    pub fn switch_to_split_tooltip(&self) -> SharedString {
        if self.zh {
            "切换到分屏预览"
        } else {
            "Switch to Split Preview"
        }
        .into()
    }

    #[must_use]
    pub fn source_error_pill_tooltip(&self) -> SharedString {
        if self.zh {
            "存在 Typst 诊断，点击在分屏中查看"
        } else {
            "Typst diagnostics present — click to inspect in Split view"
        }
        .into()
    }

    #[must_use]
    pub fn menu_insert_submenu(&self) -> SharedString {
        if self.zh { "插入" } else { "Insert" }.into()
    }

    /// Localized label for the Typst zoom, fit, and page-navigation submenu.
    ///
    /// Kept distinct from [`Self::mode_preview_label`] (`"Preview"` / `"预览"`) so the top-level
    /// Typst menu never shows two identically named entries.
    #[must_use]
    pub fn menu_preview_submenu(&self) -> SharedString {
        if self.zh {
            "缩放与翻页"
        } else {
            "Zoom & Page"
        }
        .into()
    }

    #[must_use]
    pub fn menu_insert_heading(&self) -> SharedString {
        if self.zh {
            "标题 (= )"
        } else {
            "Heading (= )"
        }
        .into()
    }

    #[must_use]
    pub fn menu_insert_bold(&self) -> SharedString {
        if self.zh {
            "加粗 (*…*)"
        } else {
            "Bold (*…*)"
        }
        .into()
    }

    #[must_use]
    pub fn menu_insert_italic(&self) -> SharedString {
        if self.zh {
            "斜体 (_…_)"
        } else {
            "Italic (_…_)"
        }
        .into()
    }

    #[must_use]
    pub fn menu_insert_inline_math(&self) -> SharedString {
        if self.zh {
            "行内公式 ($…$)"
        } else {
            "Inline Math ($…$)"
        }
        .into()
    }

    #[must_use]
    pub fn menu_insert_display_math(&self) -> SharedString {
        if self.zh {
            "块级公式 ($ … $)"
        } else {
            "Display Math ($ … $)"
        }
        .into()
    }

    #[must_use]
    pub fn menu_insert_code_block(&self) -> SharedString {
        if self.zh { "代码块" } else { "Code Block" }.into()
    }

    #[must_use]
    pub fn menu_insert_table(&self) -> SharedString {
        if self.zh {
            "表格 (#table)"
        } else {
            "Table (#table)"
        }
        .into()
    }

    #[must_use]
    pub fn menu_insert_image(&self) -> SharedString {
        if self.zh {
            "图片 (#image)"
        } else {
            "Image (#image)"
        }
        .into()
    }

    #[must_use]
    pub fn menu_insert_outline(&self) -> SharedString {
        if self.zh {
            "目录 (#outline)"
        } else {
            "Table of Contents (#outline)"
        }
        .into()
    }

    #[must_use]
    pub fn menu_insert_pagebreak(&self) -> SharedString {
        if self.zh {
            "分页符 (#pagebreak)"
        } else {
            "Page Break (#pagebreak)"
        }
        .into()
    }

    #[must_use]
    pub fn menu_export_markdown(&self) -> SharedString {
        if self.zh {
            "导出为 Markdown (.md)…"
        } else {
            "Export Markdown (.md)…"
        }
        .into()
    }

    #[must_use]
    pub fn menu_export_pdf(&self) -> SharedString {
        if self.zh {
            "导出为 PDF…"
        } else {
            "Export PDF…"
        }
        .into()
    }

    #[must_use]
    pub fn menu_export_png(&self) -> SharedString {
        if self.zh {
            "导出为 PNG…"
        } else {
            "Export PNG…"
        }
        .into()
    }

    #[must_use]
    pub fn menu_export_svg(&self) -> SharedString {
        if self.zh {
            "导出为 SVG…"
        } else {
            "Export SVG…"
        }
        .into()
    }

    #[must_use]
    pub fn menu_export_selection(&self) -> SharedString {
        self.base.shell.menu_export_selection.clone().into()
    }

    #[must_use]
    pub fn saved_as_notice(&self, path: &Path) -> SharedString {
        if self.zh {
            format!("已保存至 {}", path.display())
        } else {
            format!("Saved as {}", path.display())
        }
        .into()
    }

    #[must_use]
    pub fn save_failed_notice(&self, err: &str) -> SharedString {
        if self.zh {
            format!("保存失败：{err}")
        } else {
            format!("Save failed: {err}")
        }
        .into()
    }

    #[must_use]
    pub fn file_deleted_notice(&self, path: &Path) -> SharedString {
        if self.zh {
            format!("磁盘上的文件已被删除：{}", path.display())
        } else {
            format!("File was deleted from disk: {}", path.display())
        }
        .into()
    }

    #[must_use]
    pub fn info_pages_label(&self, count: usize) -> String {
        if self.zh {
            format!("页数: {count}")
        } else {
            format!("Pages: {count}")
        }
    }
}

#[cfg(test)]
mod package_guidance_tests {
    use super::*;

    /// 两种语言均提供可执行且相互区分的恢复说明。
    #[test]
    fn package_guidance_is_localized() {
        let zh = TypstStrings {
            base: Arc::new(I18nStrings::zh_cn()),
            zh: true,
        };
        let en = TypstStrings {
            base: Arc::new(I18nStrings::en_us()),
            zh: false,
        };
        assert_eq!(
            zh.package_error_title(PackageGuidance::EnableDownloads)
                .as_ref(),
            "缺少 Typst 包"
        );
        assert_eq!(
            zh.package_error_title(PackageGuidance::SaveDocument)
                .as_ref(),
            "无法加载 Typst 包"
        );
        assert_eq!(
            zh.package_error_title(PackageGuidance::WorkspaceSandbox)
                .as_ref(),
            "无法加载 Typst 包"
        );
        assert!(
            zh.package_guidance(PackageGuidance::EnableDownloads)
                .contains("下载缺失的包")
        );
        assert!(
            zh.package_guidance(PackageGuidance::SaveDocument)
                .contains("保存")
        );
        assert!(
            zh.package_guidance(PackageGuidance::WorkspaceSandbox)
                .contains("工作区")
        );
        assert_eq!(
            en.package_error_title(PackageGuidance::EnableDownloads)
                .as_ref(),
            "Missing Typst package"
        );
        assert_eq!(
            en.package_error_title(PackageGuidance::SaveDocument)
                .as_ref(),
            "Typst package unavailable"
        );
        assert_eq!(
            en.package_error_title(PackageGuidance::WorkspaceSandbox)
                .as_ref(),
            "Typst package unavailable"
        );
        assert!(
            en.package_guidance(PackageGuidance::EnableDownloads)
                .contains("Download Missing Packages")
        );
        assert!(
            en.package_guidance(PackageGuidance::SaveDocument)
                .contains("Save")
        );
        assert!(
            en.package_guidance(PackageGuidance::WorkspaceSandbox)
                .contains("Workspace Folder")
        );
    }
}
