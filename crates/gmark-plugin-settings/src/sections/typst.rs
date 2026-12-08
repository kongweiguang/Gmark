// @author kongweiguang

//! Typst 一等设置分区：
//! - 默认打开方式（与「文件与打开方式」中的 `default_view_modes.typst` 严格同步）；
//! - 默认纸张规格（用于 Markdown -> Typst PDF 导出与默认页面设置）；
//! - 预览默认缩放适应方式；
//! - 实时编译防抖频率；
//! - 外部文件引用安全沙箱边界。

use std::rc::Rc;

use gmark_config::{
    FormatDefaultModes, TypstCompileMode, TypstPaperSize, TypstPreviewAppearance,
    TypstPreviewFitPreference, TypstSandboxMode,
};
use gmark_ui::theme::{Theme, workbench::ResolvedVisualPreferences};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::model::matches_query;
use crate::state::SettingsView;
use crate::ui::{SegmentedOption, segmented_selector, settings_block, settings_row};

/// 渲染「Typst」设置分区。
pub(crate) fn render(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let mut blocks = Vec::new();

    let document_rows = render_document_preview_rows(view, query, theme, visual_prefs, i18n, cx);
    if !document_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_typst_document_preview"),
            None,
            document_rows,
            theme,
            visual_prefs,
        ));
    }

    let compile_rows = render_compile_sandbox_rows(view, query, theme, visual_prefs, i18n, cx);
    if !compile_rows.is_empty() {
        blocks.push(settings_block(
            i18n.text("group_typst_compile_sandbox"),
            None,
            compile_rows,
            theme,
            visual_prefs,
        ));
    }

    blocks
}

fn render_document_preview_rows(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let group_title = i18n.text("group_typst_document_preview");
    let typst = view.preferences.typst;
    let mut rows = Vec::new();

    // 1. Default open mode for .typ (synced with default_view_modes.typst)
    let mode_label = i18n.text("label_typst_default_mode");
    let mode_desc = i18n.text("desc_typst_default_mode");
    let opt_split = i18n.text("opt_view_mode_split");
    let opt_source = i18n.text("opt_view_mode_source");
    let opt_preview = i18n.text("opt_view_mode_preview");
    if matches_query(
        query,
        &[
            &group_title,
            &mode_label,
            &mode_desc,
            &opt_split,
            &opt_source,
            &opt_preview,
            "typst typ open default mode split source preview 排版 默认打开方式 默认打开模式 分屏 源码 预览",
        ],
    ) {
        let current_mode =
            FormatDefaultModes::normalize_typst_mode(&view.preferences.default_view_modes.typst);
        let weak_mode = cx.entity().downgrade();
        rows.push(settings_row(
            "settings-row-typst-default-mode",
            Some("icon/ui/split.svg"),
            mode_label,
            Some(mode_desc.into()),
            segmented_selector(
                "settings-typst-default-mode",
                vec![
                    SegmentedOption {
                        value: "split",
                        label: opt_split.into(),
                        slug: "split",
                    },
                    SegmentedOption {
                        value: "source",
                        label: opt_source.into(),
                        slug: "source",
                    },
                    SegmentedOption {
                        value: "preview",
                        label: opt_preview.into(),
                        slug: "preview",
                    },
                ],
                current_mode,
                Rc::new(move |next, _window, cx| {
                    let _ = weak_mode.update(cx, |this, cx| {
                        this.set_format_default_mode("typst", next, cx);
                    });
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    // 2. Default paper size
    let paper_label = i18n.text("label_typst_paper_size");
    let paper_desc = i18n.text("desc_typst_paper_size");
    let opt_a4 = i18n.text("opt_typst_paper_a4");
    let opt_letter = i18n.text("opt_typst_paper_letter");
    let opt_a5 = i18n.text("opt_typst_paper_a5");
    if matches_query(
        query,
        &[
            &group_title,
            &paper_label,
            &paper_desc,
            &opt_a4,
            &opt_letter,
            &opt_a5,
            "typst paper size page a4 letter a5 pdf export setup 纸张 尺寸 规格 页面 导出",
        ],
    ) {
        let weak_paper = cx.entity().downgrade();
        rows.push(settings_row(
            "settings-row-typst-paper-size",
            Some("icon/ui/file.svg"),
            paper_label,
            Some(paper_desc.into()),
            segmented_selector(
                "settings-typst-paper-size",
                vec![
                    SegmentedOption {
                        value: TypstPaperSize::A4,
                        label: opt_a4.into(),
                        slug: "a4",
                    },
                    SegmentedOption {
                        value: TypstPaperSize::Letter,
                        label: opt_letter.into(),
                        slug: "letter",
                    },
                    SegmentedOption {
                        value: TypstPaperSize::A5,
                        label: opt_a5.into(),
                        slug: "a5",
                    },
                ],
                typst.paper_size,
                Rc::new(move |next, _window, cx| {
                    let _ = weak_paper.update(cx, |this, cx| {
                        this.mutate_preferences(|prefs| prefs.typst.paper_size = next, cx);
                    });
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    // 3. Preview default fit
    let fit_label = i18n.text("label_typst_preview_fit");
    let fit_desc = i18n.text("desc_typst_preview_fit");
    let opt_fit_width = i18n.text("opt_typst_fit_width");
    let opt_fit_page = i18n.text("opt_typst_fit_page");
    let opt_fit_actual = i18n.text("opt_typst_fit_actual");
    if matches_query(
        query,
        &[
            &group_title,
            &fit_label,
            &fit_desc,
            &opt_fit_width,
            &opt_fit_page,
            &opt_fit_actual,
            "typst preview fit width page actual size 100% zoom scale 预览 缩放 适应宽度 适应整页 实际大小",
        ],
    ) {
        let weak_fit = cx.entity().downgrade();
        rows.push(settings_row(
            "settings-row-typst-preview-fit",
            Some("icon/ui/preview.svg"),
            fit_label,
            Some(fit_desc.into()),
            segmented_selector(
                "settings-typst-preview-fit",
                vec![
                    SegmentedOption {
                        value: TypstPreviewFitPreference::FitWidth,
                        label: opt_fit_width.into(),
                        slug: "fit-width",
                    },
                    SegmentedOption {
                        value: TypstPreviewFitPreference::FitPage,
                        label: opt_fit_page.into(),
                        slug: "fit-page",
                    },
                    SegmentedOption {
                        value: TypstPreviewFitPreference::ActualSize,
                        label: opt_fit_actual.into(),
                        slug: "actual-size",
                    },
                ],
                typst.preview_fit_mode,
                Rc::new(move |next, _window, cx| {
                    let _ = weak_fit.update(cx, |this, cx| {
                        this.mutate_preferences(|prefs| prefs.typst.preview_fit_mode = next, cx);
                    });
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    // 4. Preview paper tone (preview-only eye comfort; never alters PDF/PNG/SVG exports)
    let tone_label = i18n.text("label_typst_preview_appearance");
    let tone_desc = i18n.text("desc_typst_preview_appearance");
    let opt_paper = i18n.text("opt_typst_tone_paper");
    let opt_soft = i18n.text("opt_typst_tone_soft");
    let opt_dark_invert = i18n.text("opt_typst_tone_dark_invert");
    if matches_query(
        query,
        &[
            &group_title,
            &tone_label,
            &tone_desc,
            &opt_paper,
            &opt_soft,
            &opt_dark_invert,
            "typst preview paper tone appearance eye comfort soft warm dark invert night 预览 纸面 外观 护眼 暖纸 夜间 反色",
        ],
    ) {
        let weak_tone = cx.entity().downgrade();
        rows.push(settings_row(
            "settings-row-typst-preview-appearance",
            Some("icon/ui/palette.svg"),
            tone_label,
            Some(tone_desc.into()),
            segmented_selector(
                "settings-typst-preview-appearance",
                vec![
                    SegmentedOption {
                        value: TypstPreviewAppearance::Paper,
                        label: opt_paper.into(),
                        slug: "paper",
                    },
                    SegmentedOption {
                        value: TypstPreviewAppearance::SoftPaper,
                        label: opt_soft.into(),
                        slug: "soft-paper",
                    },
                    SegmentedOption {
                        value: TypstPreviewAppearance::DarkInvert,
                        label: opt_dark_invert.into(),
                        slug: "dark-invert",
                    },
                ],
                typst.preview_appearance,
                Rc::new(move |next, _window, cx| {
                    let _ = weak_tone.update(cx, |this, cx| {
                        this.mutate_preferences(|prefs| prefs.typst.preview_appearance = next, cx);
                    });
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    rows
}

fn render_compile_sandbox_rows(
    view: &SettingsView,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    let group_title = i18n.text("group_typst_compile_sandbox");
    let typst = view.preferences.typst;
    let mut rows = Vec::new();

    // 4. Live compilation cadence
    let compile_label = i18n.text("label_typst_compile_mode");
    let compile_desc = i18n.text("desc_typst_compile_mode");
    let opt_realtime = i18n.text("opt_typst_compile_realtime");
    let opt_balanced = i18n.text("opt_typst_compile_balanced");
    let opt_on_save = i18n.text("opt_typst_compile_on_save");
    if matches_query(
        query,
        &[
            &group_title,
            &compile_label,
            &compile_desc,
            &opt_realtime,
            &opt_balanced,
            &opt_on_save,
            "typst compile live realtime balanced on save cadence debounce 120ms 350ms 编译 实时 均衡 仅保存时 频率 防抖",
        ],
    ) {
        let weak_compile = cx.entity().downgrade();
        rows.push(settings_row(
            "settings-row-typst-compile-mode",
            Some("icon/ui/refresh.svg"),
            compile_label,
            Some(compile_desc.into()),
            segmented_selector(
                "settings-typst-compile-mode",
                vec![
                    SegmentedOption {
                        value: TypstCompileMode::Realtime,
                        label: opt_realtime.into(),
                        slug: "realtime",
                    },
                    SegmentedOption {
                        value: TypstCompileMode::Balanced,
                        label: opt_balanced.into(),
                        slug: "balanced",
                    },
                    SegmentedOption {
                        value: TypstCompileMode::OnSave,
                        label: opt_on_save.into(),
                        slug: "on-save",
                    },
                ],
                typst.compile_mode,
                Rc::new(move |next, _window, cx| {
                    let _ = weak_compile.update(cx, |this, cx| {
                        this.mutate_preferences(|prefs| prefs.typst.compile_mode = next, cx);
                    });
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    // 5. External file reference sandbox
    let sandbox_label = i18n.text("label_typst_sandbox_mode");
    let sandbox_desc = i18n.text("desc_typst_sandbox_mode");
    let opt_workspace = i18n.text("opt_typst_sandbox_workspace");
    let opt_current_file = i18n.text("opt_typst_sandbox_current_file");
    if matches_query(
        query,
        &[
            &group_title,
            &sandbox_label,
            &sandbox_desc,
            &opt_workspace,
            &opt_current_file,
            "typst sandbox security external file reference workspace folder offline safe current file only 沙箱 安全 外部文件 引用 工作区 离线 仅当前文件",
        ],
    ) {
        let weak_sandbox = cx.entity().downgrade();
        rows.push(settings_row(
            "settings-row-typst-sandbox-mode",
            Some("icon/ui/shield.svg"),
            sandbox_label,
            Some(sandbox_desc.into()),
            segmented_selector(
                "settings-typst-sandbox-mode",
                vec![
                    SegmentedOption {
                        value: TypstSandboxMode::Workspace,
                        label: opt_workspace.into(),
                        slug: "workspace",
                    },
                    SegmentedOption {
                        value: TypstSandboxMode::CurrentFileOnly,
                        label: opt_current_file.into(),
                        slug: "current-file-only",
                    },
                ],
                typst.sandbox_mode,
                Rc::new(move |next, _window, cx| {
                    let _ = weak_sandbox.update(cx, |this, cx| {
                        this.mutate_preferences(|prefs| prefs.typst.sandbox_mode = next, cx);
                    });
                }),
                theme,
                visual_prefs,
            ),
            theme,
        ));
    }

    rows
}
