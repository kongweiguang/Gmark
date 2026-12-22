// @author kongweiguang

//! 插件页分组 3「统一扩展诊断」可折叠横幅及跨五类管理器的诊断采集。
//!
//! 从 `plugins_packs.rs` 拆出以保持单文件精简在 500 行以内。

use std::path::Path;

use gmark_config::PackKind;
use gmark_ui::{
    controls::{Button, ButtonSize, ButtonVariant},
    extensions::{ExportTemplateManager, SnippetManager},
    i18n::I18nManager,
    theme::{Theme, ThemeManager},
};
use gpui::*;

use crate::i18n::SettingsI18n;
use crate::sections::plugins_packs::pack_kind_label;
use crate::state::SettingsView;
use crate::ui::settings_readonly_badge;

struct DiagnosticItem {
    kind_label: String,
    source: String,
    message: String,
}

/// 渲染分组 3「统一扩展诊断」可折叠警告横幅；跨五类管理器零诊断时返回 `None` 彻底隐藏。
pub(crate) fn render_unified_diagnostics(
    view: &SettingsView,
    theme: &Theme,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    let diagnostics = collect_all_diagnostics(i18n, cx);
    if diagnostics.is_empty() {
        return None;
    }
    let wb = &theme.colors.workbench;
    let count = diagnostics.len();
    let expanded = view.is_plugin_diagnostics_expanded();
    let count_text = i18n
        .text("plugins_diagnostics_count")
        .replace("{count}", &count.to_string());
    let toggle_label = if expanded {
        i18n.text("diagnostics_toggle_hide")
    } else {
        i18n.text("diagnostics_toggle_show")
    };

    let mut banner = div()
        .id("settings-plugins-diagnostics")
        .debug_selector(|| "settings-plugins-diagnostics".to_owned())
        .w_full()
        .min_w(px(0.0))
        .p(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(wb.warning.opacity(0.45))
        .bg(wb.warning.opacity(0.10))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            svg()
                                .path("icon/ui/triangle-alert.svg")
                                .size(px(14.0))
                                .flex_shrink_0()
                                .text_color(wb.warning),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(wb.text_primary)
                                .child(i18n.text("plugins_diagnostics_title")),
                        )
                        .child(settings_readonly_badge(count_text, theme)),
                )
                .child(
                    Button::new("settings-plugins-toggle-diagnostics")
                        .debug_selector("settings-plugins-toggle-diagnostics")
                        .variant(ButtonVariant::Ghost)
                        .size(ButtonSize::Compact)
                        .label(toggle_label)
                        .on_click(cx.listener(|this, _, _window, cx| {
                            this.toggle_plugin_diagnostics(cx);
                        })),
                ),
        );

    if expanded {
        for (index, item) in diagnostics.into_iter().enumerate() {
            let diag_id = format!("settings-plugins-diag-{index}");
            let diag_sel = diag_id.clone();
            banner = banner.child(
                div()
                    .id(SharedString::from(diag_id))
                    .debug_selector(move || diag_sel.clone())
                    .w_full()
                    .min_w(px(0.0))
                    .text_xs()
                    .text_color(wb.text_secondary)
                    .child(format!(
                        "[{}] {} — {}",
                        item.kind_label, item.source, item.message
                    )),
            );
        }
    }

    Some(banner.into_any_element())
}

fn format_diagnostic_source_and_message(path: &Path, message: &str) -> (String, String) {
    let full = path.display().to_string();
    let source = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| full.clone());
    let mut cleaned = message.trim().to_owned();
    if !full.is_empty() {
        for sep in [": ", " — ", " - "] {
            let prefix = format!("{full}{sep}");
            if let Some(rest) = cleaned.strip_prefix(&prefix) {
                cleaned = rest.trim().to_owned();
                break;
            }
        }
        if cleaned.contains(&full) {
            cleaned = cleaned.replace(&full, &source);
        }
    }
    (source, cleaned)
}

fn collect_all_diagnostics(i18n: &SettingsI18n, cx: &App) -> Vec<DiagnosticItem> {
    let mut items = Vec::new();
    if let Some(manager) = cx.try_global::<ThemeManager>() {
        let theme_kind = pack_kind_label(PackKind::Theme, i18n);
        for diag in manager.theme_diagnostics() {
            let (source, message) = format_diagnostic_source_and_message(&diag.path, &diag.message);
            items.push(DiagnosticItem {
                kind_label: theme_kind.clone(),
                source,
                message,
            });
        }
        let style_kind = pack_kind_label(PackKind::MarkdownStyle, i18n);
        for diag in manager.style_diagnostics() {
            let (source, message) = format_diagnostic_source_and_message(&diag.path, &diag.message);
            items.push(DiagnosticItem {
                kind_label: style_kind.clone(),
                source,
                message,
            });
        }
    }
    if let Some(manager) = cx.try_global::<I18nManager>() {
        let lang_kind = pack_kind_label(PackKind::Language, i18n);
        for diag in manager.language_diagnostics() {
            let (source, message) = format_diagnostic_source_and_message(&diag.path, &diag.message);
            items.push(DiagnosticItem {
                kind_label: lang_kind.clone(),
                source,
                message,
            });
        }
    }
    if let Some(manager) = cx.try_global::<SnippetManager>() {
        let snippet_kind = pack_kind_label(PackKind::Snippet, i18n);
        for diag in manager.diagnostics() {
            let (source, message) = format_diagnostic_source_and_message(&diag.path, &diag.message);
            items.push(DiagnosticItem {
                kind_label: snippet_kind.clone(),
                source,
                message,
            });
        }
    }
    if let Some(manager) = cx.try_global::<ExportTemplateManager>() {
        let template_kind = pack_kind_label(PackKind::ExportTemplate, i18n);
        for diag in manager.diagnostics() {
            let source = diag
                .field
                .clone()
                .or_else(|| diag.template_id.clone())
                .unwrap_or_else(|| "—".to_owned());
            items.push(DiagnosticItem {
                kind_label: template_kind.clone(),
                source,
                message: diag.message.clone(),
            });
        }
    }
    items
}
