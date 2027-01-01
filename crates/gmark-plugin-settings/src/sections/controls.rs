// @author kongweiguang

//! Declarative schema row control renderers: segmented radio, dropdowns, stepper presets, and the large-file resident threshold row.

use std::rc::Rc;

use gmark_application::settings::{
    EDITOR_CONTENT_WIDTH_STEP, EDITOR_FONT_SIZE_STEP, EDITOR_LINE_HEIGHT_STEP,
    MAX_EDITOR_CONTENT_WIDTH, MAX_EDITOR_FONT_SIZE, MAX_EDITOR_LINE_HEIGHT_PERCENT,
    MIN_EDITOR_CONTENT_WIDTH, MIN_EDITOR_FONT_SIZE, MIN_EDITOR_LINE_HEIGHT_PERCENT,
};
use gmark_config::{
    AccessibilityOverride, AppPreferences, AttachmentDisplayMode, ExportEnginePreference,
    ImageDisplayMode, ImagePasteBehavior, NewFileFormatPreference, StartupOpenPreference,
    ThemeAppearance, TypstCompileMode, TypstPaperSize, TypstPreviewAppearance,
    TypstPreviewFitPreference, TypstSandboxMode,
};
use gmark_ui::{
    controls::ButtonVariant,
    extensions::ExportTemplateManager,
    i18n::I18nManager,
    theme::{SurfaceKind, Theme, workbench::ResolvedVisualPreferences},
};
use gpui::{prelude::FluentBuilder, *};

use crate::i18n::SettingsI18n;
use crate::search_index::{DropdownKind, SegmentedKind, SettingRowSchema, StepperKind};
use crate::state::SettingsView;
use crate::ui::{
    PresetPill, SegmentedOption, StepperSpec, segmented_selector, settings_readonly_badge,
    settings_row, stepper_with_presets,
};
use crate::ui_select::{SelectAppearance, SelectOption, dropdown_select};

use super::{export_template_target_label, page_btn};

const A11Y_OPTS: &[(&str, &str)] = &[
    ("opt_override_system", "system"),
    ("opt_override_enabled", "enabled"),
    ("opt_override_disabled", "disabled"),
];
const ATTACH_OPTS: &[(&str, &str)] = &[
    ("opt_attachment_card", "card"),
    ("opt_attachment_link", "link"),
];

fn a11y_idx(v: AccessibilityOverride) -> usize {
    match v {
        AccessibilityOverride::System => 0,
        AccessibilityOverride::Enabled => 1,
        AccessibilityOverride::Disabled => 2,
    }
}

fn a11y_from(i: usize) -> AccessibilityOverride {
    match i {
        1 => AccessibilityOverride::Enabled,
        2 => AccessibilityOverride::Disabled,
        _ => AccessibilityOverride::System,
    }
}

fn attach_idx(v: AttachmentDisplayMode) -> usize {
    usize::from(v == AttachmentDisplayMode::Link)
}

fn attach_from(i: usize) -> AttachmentDisplayMode {
    if i == 1 {
        AttachmentDisplayMode::Link
    } else {
        AttachmentDisplayMode::Card
    }
}

fn owning_plugin(key: &str) -> &'static str {
    match key {
        "markdown" => "gmark.markdown",
        "json" | "jsonl" | "csv_tsv" => "gmark.structured",
        "svg" | "image" => "gmark.media",
        "typst" => "gmark.typst",
        "pdf" => "gmark.pdf",
        _ => "gmark.source",
    }
}

type SegSpec = (
    &'static str,
    &'static [(&'static str, &'static str)],
    usize,
    fn(&mut AppPreferences, usize),
);

/// Data-driven rendering of 14 discrete segmented radio controls, eliminating repeated `SegmentedOption` construction boilerplate per item.
pub(super) fn render_segmented(
    view: &SettingsView,
    kind: SegmentedKind,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let p = &view.preferences;
    let (id, opts, selected, apply): SegSpec = match kind {
        SegmentedKind::StartupOpen => (
            "settings-startup",
            &[
                ("opt_startup_new_file", "new-file"),
                ("opt_startup_last_file", "last-file"),
            ],
            usize::from(p.startup_open == StartupOpenPreference::LastOpenedFile),
            |p, i| {
                p.startup_open = if i == 1 {
                    StartupOpenPreference::LastOpenedFile
                } else {
                    StartupOpenPreference::NewFile
                }
            },
        ),
        SegmentedKind::ThemeAppearance => (
            "settings-appearance-mode",
            &[
                ("opt_appearance_system", "system"),
                ("opt_appearance_light", "light"),
                ("opt_appearance_dark", "dark"),
            ],
            match p.theme_appearance {
                ThemeAppearance::System => 0,
                ThemeAppearance::Light => 1,
                ThemeAppearance::Dark => 2,
            },
            |p, i| {
                p.theme_appearance = match i {
                    1 => ThemeAppearance::Light,
                    2 => ThemeAppearance::Dark,
                    _ => ThemeAppearance::System,
                };
                if let Some(base) = p
                    .custom_theme_id
                    .as_deref()
                    .and_then(|id| {
                        id.strip_suffix("-light")
                            .or_else(|| id.strip_suffix("-dark"))
                    })
                    .map(str::to_owned)
                {
                    p.custom_theme_id = Some(base);
                }
            },
        ),
        SegmentedKind::AccessibilityMotion => (
            "settings-reduced-motion",
            A11Y_OPTS,
            a11y_idx(p.visual_accessibility.reduced_motion),
            |p, i| p.visual_accessibility.reduced_motion = a11y_from(i),
        ),
        SegmentedKind::AccessibilityTransparency => (
            "settings-reduced-transparency",
            A11Y_OPTS,
            a11y_idx(p.visual_accessibility.reduced_transparency),
            |p, i| p.visual_accessibility.reduced_transparency = a11y_from(i),
        ),
        SegmentedKind::AccessibilityContrast => (
            "settings-high-contrast",
            A11Y_OPTS,
            a11y_idx(p.visual_accessibility.high_contrast),
            |p, i| p.visual_accessibility.high_contrast = a11y_from(i),
        ),
        SegmentedKind::MediaImage => (
            "settings-media-image",
            &[
                ("opt_image_inline", "inline"),
                ("opt_image_card", "card"),
                ("opt_image_link", "link"),
            ],
            match p.media_display.image_mode {
                ImageDisplayMode::Inline => 0,
                ImageDisplayMode::Card => 1,
                ImageDisplayMode::Link => 2,
            },
            |p, i| {
                p.media_display.image_mode = match i {
                    1 => ImageDisplayMode::Card,
                    2 => ImageDisplayMode::Link,
                    _ => ImageDisplayMode::Inline,
                }
            },
        ),
        SegmentedKind::MediaVideoAudio => (
            "settings-media-video-audio",
            ATTACH_OPTS,
            attach_idx(p.media_display.video_audio_mode),
            |p, i| p.media_display.video_audio_mode = attach_from(i),
        ),
        SegmentedKind::MediaFile => (
            "settings-media-file",
            ATTACH_OPTS,
            attach_idx(p.media_display.file_mode),
            |p, i| p.media_display.file_mode = attach_from(i),
        ),
        SegmentedKind::ExportEngine => (
            "settings-export-engine",
            &[
                ("opt_export_engine_typst", "typst"),
                ("opt_export_engine_browser", "browser"),
            ],
            usize::from(p.export.engine == ExportEnginePreference::Browser),
            |p, i| {
                p.export.engine = if i == 1 {
                    ExportEnginePreference::Browser
                } else {
                    ExportEnginePreference::Typst
                }
            },
        ),
        SegmentedKind::TypstPaperSize => (
            "settings-typst-paper-size",
            &[
                ("opt_typst_paper_a4", "a4"),
                ("opt_typst_paper_letter", "letter"),
                ("opt_typst_paper_a5", "a5"),
            ],
            match p.typst.paper_size {
                TypstPaperSize::A4 => 0,
                TypstPaperSize::Letter => 1,
                TypstPaperSize::A5 => 2,
            },
            |p, i| {
                p.typst.paper_size = match i {
                    1 => TypstPaperSize::Letter,
                    2 => TypstPaperSize::A5,
                    _ => TypstPaperSize::A4,
                }
            },
        ),
        SegmentedKind::TypstPreviewFit => (
            "settings-typst-preview-fit",
            &[
                ("opt_typst_fit_width", "fit-width"),
                ("opt_typst_fit_page", "fit-page"),
                ("opt_typst_fit_actual", "actual-size"),
            ],
            match p.typst.preview_fit_mode {
                TypstPreviewFitPreference::FitWidth => 0,
                TypstPreviewFitPreference::FitPage => 1,
                TypstPreviewFitPreference::ActualSize => 2,
            },
            |p, i| {
                p.typst.preview_fit_mode = match i {
                    1 => TypstPreviewFitPreference::FitPage,
                    2 => TypstPreviewFitPreference::ActualSize,
                    _ => TypstPreviewFitPreference::FitWidth,
                }
            },
        ),
        SegmentedKind::TypstPreviewAppearance => (
            "settings-typst-preview-appearance",
            &[
                ("opt_typst_preview_follow_theme", "follow-theme"),
                ("opt_typst_preview_original_paper", "original-paper"),
            ],
            usize::from(p.typst.preview_appearance == TypstPreviewAppearance::OriginalPaper),
            |p, i| {
                p.typst.preview_appearance = if i == 1 {
                    TypstPreviewAppearance::OriginalPaper
                } else {
                    TypstPreviewAppearance::FollowTheme
                }
            },
        ),
        SegmentedKind::TypstCompileMode => (
            "settings-typst-compile-mode",
            &[
                ("opt_typst_compile_realtime", "realtime"),
                ("opt_typst_compile_balanced", "balanced"),
                ("opt_typst_compile_on_save", "on-save"),
            ],
            match p.typst.compile_mode {
                TypstCompileMode::Realtime => 0,
                TypstCompileMode::Balanced => 1,
                TypstCompileMode::OnSave => 2,
            },
            |p, i| {
                p.typst.compile_mode = match i {
                    1 => TypstCompileMode::Balanced,
                    2 => TypstCompileMode::OnSave,
                    _ => TypstCompileMode::Realtime,
                }
            },
        ),
        SegmentedKind::TypstSandboxMode => (
            "settings-typst-sandbox-mode",
            &[
                ("opt_typst_sandbox_workspace", "workspace"),
                ("opt_typst_sandbox_current_file", "current-file-only"),
            ],
            usize::from(p.typst.sandbox_mode == TypstSandboxMode::CurrentFileOnly),
            |p, i| {
                p.typst.sandbox_mode = if i == 1 {
                    TypstSandboxMode::CurrentFileOnly
                } else {
                    TypstSandboxMode::Workspace
                }
            },
        ),
    };
    let weak = cx.entity().downgrade();
    let options = opts
        .iter()
        .enumerate()
        .map(|(value, &(key, slug))| SegmentedOption {
            value,
            label: i18n.text(key).into(),
            slug,
        })
        .collect();
    segmented_selector(
        id,
        options,
        selected,
        Rc::new(move |next, _, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.mutate_preferences(|p| apply(p, next), cx)
            });
        }),
        theme,
        vp,
    )
}

/// Renders all dropdown selector controls and returns the optional owning-plugin-disabled hint badge text.
pub(super) fn render_dropdown(
    view: &SettingsView,
    kind: DropdownKind,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    window: &Window,
    cx: &Context<SettingsView>,
) -> (AnyElement, Option<String>) {
    let ap = |disabled| SelectAppearance {
        theme,
        visual_prefs,
        disabled,
        window,
    };
    match kind {
        DropdownKind::Language => {
            let options = cx
                .try_global::<I18nManager>()
                .map(|m| m.available_languages().to_vec())
                .unwrap_or_default()
                .into_iter()
                .map(|e| SelectOption {
                    slug: e.id.to_string(),
                    value: e.id.to_string(),
                    label: e.name.into(),
                })
                .collect();
            let select = dropdown_select(
                view,
                "settings-language-select",
                options,
                view.preferences.default_language_id.clone(),
                Rc::new(|next, this, cx| {
                    this.mutate_preferences(|p| p.default_language_id = next, cx)
                }),
                ap(false),
                cx,
            );
            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(select);
            if let Some(cb) = view.hooks.import_language.clone() {
                let weak = cx.entity().downgrade();
                row = row.child(page_btn(
                    "settings-import-language",
                    ButtonVariant::Secondary,
                    "icon/ui/plus.svg",
                    i18n.text("btn_import_language"),
                    move |_, w, cx| cb(weak.clone(), w, cx),
                ));
            }
            (row.into_any_element(), None)
        }
        DropdownKind::DefaultNewFileFormat => {
            let options = NewFileFormatPreference::all()
                .into_iter()
                .map(|fmt| {
                    let base = i18n.text(&format!("opt_new_file_{}", fmt.as_str()));
                    let pid = match fmt {
                        NewFileFormatPreference::Markdown => "gmark.markdown",
                        NewFileFormatPreference::PlainText => "gmark.source",
                        NewFileFormatPreference::Typst => "gmark.typst",
                        _ => "gmark.structured",
                    };
                    let label = if view.preferences.plugins.is_enabled(pid) {
                        base
                    } else {
                        i18n.text("opt_new_file_disabled_fallback")
                            .replace("{label}", &base)
                    };
                    SelectOption {
                        value: fmt,
                        label: label.into(),
                        slug: fmt.as_str().replace('_', "-"),
                    }
                })
                .collect();
            let select = dropdown_select(
                view,
                "settings-default-new-file-format",
                options,
                view.preferences.default_new_file_format,
                Rc::new(|next, this, cx| this.set_default_new_file_format(next, cx)),
                ap(false),
                cx,
            );
            (select, None)
        }
        DropdownKind::FormatMode { format, control_id } => {
            let m = &view.preferences.default_view_modes;
            let current = match format {
                "json" => &m.json,
                "jsonl" => &m.jsonl,
                "csv_tsv" => &m.csv_tsv,
                "svg" => &m.svg,
                "typst" => &m.typst,
                _ => &m.markdown,
            };
            let choices: &[&str] = match format {
                "svg" => &["preview", "source", "split"],
                "typst" => &["split", "source", "preview"],
                _ => &["live", "source", "split", "preview"],
            };
            let options = choices
                .iter()
                .map(|&c| SelectOption {
                    value: c.to_owned(),
                    label: i18n.text(&format!("opt_view_mode_{c}")).into(),
                    slug: c.to_owned(),
                })
                .collect();
            let disabled = !view.preferences.plugins.is_enabled(owning_plugin(format));
            let select = dropdown_select(
                view,
                control_id,
                options,
                current.clone(),
                Rc::new(move |next: String, this, cx| {
                    this.set_format_default_mode(format, &next, cx)
                }),
                ap(disabled),
                cx,
            );
            (
                select,
                disabled.then(|| i18n.text("plugins_disabled_badge")),
            )
        }
        DropdownKind::ResourceInsert => {
            let options = [
                (ImagePasteBehavior::None, "opt_insert_none", "none"),
                (
                    ImagePasteBehavior::CopyToDocumentFolder,
                    "opt_insert_doc_folder",
                    "doc",
                ),
                (
                    ImagePasteBehavior::CopyToAssetsFolder,
                    "opt_insert_assets",
                    "assets",
                ),
                (
                    ImagePasteBehavior::CopyToNamedAssetsFolder,
                    "opt_insert_named",
                    "named",
                ),
            ]
            .into_iter()
            .map(|(value, key, slug)| SelectOption {
                value,
                label: i18n.text(key).into(),
                slug: slug.to_owned(),
            })
            .collect();
            let select = dropdown_select(
                view,
                "settings-resource-insert",
                options,
                view.preferences.image_paste_behavior,
                Rc::new(|next, this, cx| {
                    this.mutate_preferences(|p| p.image_paste_behavior = next, cx)
                }),
                ap(false),
                cx,
            );
            (select, None)
        }
        DropdownKind::ExportTemplate => {
            let summaries = cx
                .try_global::<ExportTemplateManager>()
                .map(ExportTemplateManager::summaries)
                .unwrap_or_default();
            let selected = view
                .preferences
                .export
                .template_id
                .clone()
                .unwrap_or_default();
            let mut options = Vec::with_capacity(summaries.len() + 2);
            options.push(SelectOption {
                value: String::new(),
                label: i18n.text("export_template_default").into(),
                slug: "default".to_owned(),
            });
            let mut found = selected.is_empty();
            for tpl in summaries {
                found |= tpl.id == selected;
                let target = export_template_target_label(&tpl.target, i18n);
                options.push(SelectOption {
                    slug: tpl.id.clone(),
                    value: tpl.id,
                    label: format!("{} ({target})", tpl.name).into(),
                });
            }
            if !found {
                let fb = i18n
                    .text("export_template_missing_fallback")
                    .replace("{id}", &selected);
                options.push(SelectOption {
                    slug: format!("missing-{selected}"),
                    value: selected.clone(),
                    label: fb.into(),
                });
            }
            let select = dropdown_select(
                view,
                "settings-export-template",
                options,
                selected,
                Rc::new(|next: String, this, cx| {
                    let t = next.trim();
                    let next_id = (!t.is_empty()).then(|| t.to_owned());
                    this.mutate_preferences(|p| p.export.template_id = next_id, cx);
                }),
                ap(false),
                cx,
            );
            (select, None)
        }
    }
}

fn preset_pill(
    label: SharedString,
    slug: &'static str,
    active: bool,
    apply: impl Fn(&mut AppPreferences) + 'static,
    cx: &Context<SettingsView>,
) -> PresetPill {
    let weak = cx.entity().downgrade();
    PresetPill {
        label,
        slug,
        active,
        on_select: Rc::new(move |_, cx| {
            let _ = weak.update(cx, |this, cx| this.mutate_preferences(|p| apply(p), cx));
        }),
    }
}

type StepperTuple = (
    &'static str,
    SharedString,
    bool,
    bool,
    Vec<PresetPill>,
    fn(&mut AppPreferences, u16),
    fn(&mut AppPreferences, u16),
);

/// Renders typography numeric steppers with Shift x5 coarse stepping and common preset capsules.
pub(super) fn render_stepper(
    view: &SettingsView,
    kind: StepperKind,
    theme: &Theme,
    vp: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let p = &view.preferences;
    let (id, text, can_dec, can_inc, pills, dec_fn, inc_fn): StepperTuple = match kind {
        StepperKind::FontSize => {
            let cur = p.editor_font_size;
            let pills = [(14u8, "14"), (16, "16"), (18, "18"), (22, "22")]
                .into_iter()
                .map(|(v, s)| {
                    preset_pill(
                        format!("{v}").into(),
                        s,
                        cur == v,
                        move |p| p.editor_font_size = v,
                        cx,
                    )
                })
                .collect();
            (
                "settings-font-size",
                format!("{cur} px").into(),
                cur > MIN_EDITOR_FONT_SIZE,
                cur < MAX_EDITOR_FONT_SIZE,
                pills,
                |p, m| {
                    p.editor_font_size = p
                        .editor_font_size
                        .saturating_sub(EDITOR_FONT_SIZE_STEP * m as u8)
                },
                |p, m| {
                    p.editor_font_size = p
                        .editor_font_size
                        .saturating_add(EDITOR_FONT_SIZE_STEP * m as u8)
                },
            )
        }
        StepperKind::LineHeight => {
            let cur = p.editor_line_height_percent;
            let pills = [(140u16, "140"), (160, "160"), (180, "180"), (200, "200")]
                .into_iter()
                .map(|(v, s)| {
                    preset_pill(
                        format!("{v}%").into(),
                        s,
                        cur == v,
                        move |p| p.editor_line_height_percent = v,
                        cx,
                    )
                })
                .collect();
            (
                "settings-line-height",
                format!("{cur}%").into(),
                cur > MIN_EDITOR_LINE_HEIGHT_PERCENT,
                cur < MAX_EDITOR_LINE_HEIGHT_PERCENT,
                pills,
                |p, m| {
                    p.editor_line_height_percent = p
                        .editor_line_height_percent
                        .saturating_sub(EDITOR_LINE_HEIGHT_STEP * m)
                },
                |p, m| {
                    p.editor_line_height_percent = p
                        .editor_line_height_percent
                        .saturating_add(EDITOR_LINE_HEIGHT_STEP * m)
                },
            )
        }
        StepperKind::ContentWidth => {
            let (cur, unlim) = (p.editor_content_width, p.editor_content_width_unlimited);
            let full = i18n.text("preset_full_width");
            let mut pills: Vec<_> = [
                (720u16, "720"),
                (960, "960"),
                (1200, "1200"),
                (1600, "1600"),
            ]
            .into_iter()
            .map(|(w, s)| {
                preset_pill(
                    format!("{w}").into(),
                    s,
                    !unlim && cur == w,
                    move |p| {
                        p.editor_content_width = w;
                        p.editor_content_width_unlimited = false;
                    },
                    cx,
                )
            })
            .collect();
            pills.push(preset_pill(
                full.clone().into(),
                "full",
                unlim,
                |p| p.editor_content_width_unlimited = true,
                cx,
            ));
            (
                "settings-content-width",
                if unlim {
                    full.into()
                } else {
                    format!("{cur} px").into()
                },
                !unlim && cur > MIN_EDITOR_CONTENT_WIDTH,
                !unlim && cur < MAX_EDITOR_CONTENT_WIDTH,
                pills,
                |p, m| {
                    p.editor_content_width_unlimited = false;
                    p.editor_content_width = p
                        .editor_content_width
                        .saturating_sub(EDITOR_CONTENT_WIDTH_STEP * m);
                },
                |p, m| {
                    p.editor_content_width_unlimited = false;
                    p.editor_content_width = p
                        .editor_content_width
                        .saturating_add(EDITOR_CONTENT_WIDTH_STEP * m);
                },
            )
        }
    };
    stepper_with_presets(
        StepperSpec {
            id_prefix: id,
            value_text: text,
            can_decrease: can_dec,
            can_increase: can_inc,
        },
        pills,
        cx.listener(move |this, e: &ClickEvent, _, cx| {
            let m = if e.modifiers().shift { 5 } else { 1 };
            this.mutate_preferences(|p| dec_fn(p, m), cx);
        }),
        cx.listener(move |this, e: &ClickEvent, _, cx| {
            let m = if e.modifiers().shift { 5 } else { 1 };
            this.mutate_preferences(|p| inc_fn(p, m), cx);
        }),
        theme,
        vp,
    )
}

/// Renders the large-file resident memory threshold input with quick preset steps.
pub(super) fn render_max_resident_row(
    view: &SettingsView,
    row: &SettingRowSchema,
    label: String,
    desc: String,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    cx: &Context<SettingsView>,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let solid = wb.material(SurfaceKind::Solid, visual_prefs);
    let input = div()
        .id("settings-max-resident-box")
        .debug_selector(|| "settings-max-resident-box".to_owned())
        .w(px(116.0))
        .px(px(8.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(solid.border)
        .bg(wb.input_surface)
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .child(view.max_resident_input.clone()),
        )
        .child(div().text_xs().text_color(wb.text_tertiary).child("MiB"));
    let cur = view
        .preferences
        .document_loading
        .effective_max_resident_mib();
    let mut pills = div().flex().flex_wrap().justify_end().gap(px(4.0));
    for value in [4_u64, 8, 16, 32, 64] {
        let active = cur == value;
        let id = format!("settings-max-resident-preset-{value}");
        let sel = id.clone();
        pills = pills.child(
            div()
                .id(SharedString::from(id))
                .debug_selector(move || sel.clone())
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .border_1()
                .border_color(if active { wb.accent } else { solid.border })
                .bg(if active {
                    wb.accent_soft
                } else {
                    wb.control_surface
                })
                .text_xs()
                .text_color(if active { wb.accent } else { wb.text_secondary })
                .cursor_pointer()
                .hover(move |s| s.bg(wb.control_hover))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        this.choose_resident_preset(value, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(value.to_string()),
        );
    }
    settings_row(
        row.row_id,
        row.icon,
        label,
        Some(desc.into()),
        div()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(6.0))
            .child(input)
            .child(pills)
            .into_any_element(),
        theme,
    )
}

/// The default open-mode row keeps strict single-line alignment, avoiding dropdown misalignment in narrow windows.
pub(super) fn single_line_mode_row(
    id: &'static str,
    label: String,
    description: String,
    control: AnyElement,
    icon: &'static str,
    disabled_badge: Option<String>,
    theme: &Theme,
) -> AnyElement {
    let wb = &theme.colors.workbench;
    let disabled = disabled_badge.is_some();
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .w_full()
        .min_w(px(0.0))
        .px(px(14.0))
        .py(px(11.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .when(disabled, |el| el.opacity(0.55))
        .child(
            svg()
                .path(icon)
                .size(px(15.0))
                .flex_shrink_0()
                .text_color(wb.icon),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(wb.text_primary)
                                .truncate()
                                .child(label),
                        )
                        .when_some(disabled_badge, |r, b| {
                            r.child(settings_readonly_badge(b, theme))
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(wb.text_secondary)
                        .truncate()
                        .child(description),
                ),
        )
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}
