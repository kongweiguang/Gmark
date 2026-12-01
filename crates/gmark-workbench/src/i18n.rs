// @author kongweiguang

//! `gmark-workbench` 内部国际化辅助函数：统一消费 `gmark_ui::i18n::I18nManager`，
//! 在未注册全局语言包的无头单测中安全回退至 `I18nStrings::en_us()`。

use std::sync::Arc;

use gmark_ui::i18n::{I18nManager, I18nStrings};
use gpui::{App, SharedString};

/// 读取当前全局 `I18nStrings` 快照；测试未初始化 `I18nManager` 时回退到英文默认文案。
#[must_use]
pub(crate) fn current_i18n(cx: &App) -> Arc<I18nStrings> {
    cx.try_global::<I18nManager>()
        .map(I18nManager::strings_arc)
        .unwrap_or_else(|| Arc::new(I18nStrings::en_us()))
}

/// 判断当前语言包是否为简体/繁体中文环境，供少量尚无独立词条键的壳层短标签本地化使用。
#[must_use]
pub(crate) fn is_chinese_strings(strings: &I18nStrings) -> bool {
    strings.menu_file == "文件" || strings.workspace_tab_files == "文件"
}

/// 将插件上报的标准视图模式标签按 `I18nStrings` 本地化，保留未知自定义标签原样透传。
#[must_use]
pub(crate) fn localize_mode_label(raw: &str, strings: &I18nStrings) -> SharedString {
    match raw.trim().to_ascii_lowercase().as_str() {
        "live" | "rendered" => SharedString::from(strings.status_bar_mode_rendered.clone()),
        "source" => SharedString::from(strings.status_bar_mode_source.clone()),
        "split" => SharedString::from(strings.status_bar_mode_split.clone()),
        "preview" => SharedString::from(strings.status_bar_mode_preview.clone()),
        "svg preview" => SharedString::from(format!("SVG {}", strings.status_bar_mode_preview)),
        "image" => SharedString::from(strings.image_placeholder.clone()),
        "paged source" => {
            if is_chinese_strings(strings) {
                SharedString::from("分页源码")
            } else {
                SharedString::from("Paged Source")
            }
        }
        "open failed" => SharedString::from(strings.open_failed_title.clone()),
        _ => SharedString::from(raw.to_owned()),
    }
}

/// 返回状态栏只读徽标的本地化文案。
#[must_use]
pub(crate) fn localize_read_only_label(strings: &I18nStrings) -> SharedString {
    if is_chinese_strings(strings) {
        SharedString::from("只读")
    } else {
        SharedString::from("Read-Only")
    }
}
