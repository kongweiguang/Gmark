// @author kongweiguang

//! 设置页 8 个独立内容分区的路由分发模块。

mod about;
mod appearance;
mod editor;
mod general;
mod markdown_media;
mod plugins;
mod shortcuts;
mod theme_card;
mod workbench;

use gmark_ui::theme::{Theme, workbench::ResolvedVisualPreferences};
use gpui::{AnyElement, Context};

use crate::i18n::SettingsI18n;
use crate::model::SettingsSection;
use crate::state::SettingsView;

/// 根据当前激活分区与搜索关键词渲染对应分区的分组卡片集合。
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
        SettingsSection::MarkdownMedia => {
            markdown_media::render(view, query, theme, visual_prefs, i18n, cx)
        }
        SettingsSection::Editor => editor::render(view, query, theme, visual_prefs, i18n, cx),
        SettingsSection::Workbench => workbench::render(view, query, theme, visual_prefs, i18n, cx),
        SettingsSection::Shortcuts => shortcuts::render(view, query, theme, visual_prefs, i18n),
        SettingsSection::Plugins => plugins::render(view, query, theme, visual_prefs, i18n),
        SettingsSection::About => about::render(view, query, theme, visual_prefs, i18n, cx),
    }
}
