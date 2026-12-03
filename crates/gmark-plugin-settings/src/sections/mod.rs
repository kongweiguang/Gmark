// @author kongweiguang

//! 设置页 11 个内容分区的路由分发与页级操作栏挂载。

mod about;
mod appearance;
mod editor;
mod general;
mod images_svg;
mod large_files_text;
mod markdown_media;
mod plugins;
mod shortcuts;
mod structured_data;
mod style_cards;
mod theme_card;
mod workbench;

use gmark_ui::theme::{Theme, workbench::ResolvedVisualPreferences};
use gpui::{AnyElement, Context};

use crate::i18n::SettingsI18n;
use crate::model::SettingsSection;
use crate::state::SettingsView;

pub(crate) use plugins::localized_plugin_display;

/// 渲染可选的页头右侧操作按钮组（如外观页的主题包导入/导出/重载、Markdown 页的样式导入/导出、快捷键页平台切换器）。
pub(crate) fn render_page_actions(
    view: &SettingsView,
    section: SettingsSection,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Option<AnyElement> {
    match section {
        SettingsSection::Appearance => appearance::render_page_actions(view, i18n, cx),
        SettingsSection::MarkdownMedia => markdown_media::render_page_actions(view, i18n, cx),
        SettingsSection::Shortcuts => shortcuts::render_page_actions(view, theme, visual_prefs, cx),
        _ => None,
    }
}

/// 根据当前激活分区与搜索关键词渲染对应分区的扁平设置区块集合。
pub(crate) fn render_section(
    view: &SettingsView,
    section: SettingsSection,
    query: &str,
    theme: &Theme,
    visual_prefs: ResolvedVisualPreferences,
    i18n: &SettingsI18n,
    cx: &Context<SettingsView>,
) -> Vec<AnyElement> {
    match section {
        SettingsSection::General => general::render(view, query, theme, visual_prefs, i18n, cx),
        SettingsSection::Appearance => {
            appearance::render(view, query, theme, visual_prefs, i18n, cx)
        }
        SettingsSection::Workbench => workbench::render(view, query, theme, visual_prefs, i18n, cx),
        SettingsSection::Editor => editor::render(view, query, theme, visual_prefs, i18n, cx),
        SettingsSection::MarkdownMedia => {
            markdown_media::render(view, query, theme, visual_prefs, i18n, cx)
        }
        SettingsSection::StructuredData => {
            structured_data::render(view, query, theme, visual_prefs, i18n, cx)
        }
        SettingsSection::ImagesAndSvg => {
            images_svg::render(view, query, theme, visual_prefs, i18n, cx)
        }
        SettingsSection::LargeFilesAndText => {
            large_files_text::render(view, query, theme, visual_prefs, i18n)
        }
        SettingsSection::Shortcuts => shortcuts::render(view, query, theme, visual_prefs, i18n),
        SettingsSection::Plugins => plugins::render(view, query, theme, visual_prefs, i18n),
        SettingsSection::About => about::render(view, query, theme, visual_prefs, i18n, cx),
    }
}
