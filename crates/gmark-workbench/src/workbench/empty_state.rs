// @author kongweiguang

//! 空态欢迎页（`EmptyWorkbenchView`）：单根空叶子无打开文档时的极简居中入口。
//!
//! 视觉与工程约束：
//! - 严格遵循 Apple 克制 + Zed 清晰 + 实色无滥用卡片：直接呈现于 `wb.editor_surface`；
//! - 全程使用壳层固定 UI 字号（不受编辑器 40px 等大字号正文设置撑爆）；
//! - 窄窗安全不溢出，所有 SVG 图标显式 `.text_color(...)`，零裸色，零无保护 `unwrap`/`expect`；
//! - 快捷键胶囊经 `resolved_active_shortcut_keys` + `format_shortcut_for_display` 动态按平台渲染。

use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

use gmark_application::DocumentPluginRegistry;
use gmark_document_core::FormatId;
use gmark_ui::{
    actions::{
        NewTab, OpenFile, OpenFolder, ReopenClosedTab, ShortcutCommand,
        format_shortcut_for_display, resolved_active_shortcut_keys,
    },
    controls::ui_tooltip,
    theme::Theme,
};
use gpui::{prelude::FluentBuilder, *};

use crate::chrome::{
    RecentFilesProvider, ShellActionCallback, ShellChromeAction, WorkbenchChromeSlot,
};
use crate::contracts::NoticeLevel;
use crate::i18n::{current_i18n, is_chinese_strings};

use super::Workbench;

/// 空态欢迎页展示的最近文件最大条数。
pub const EMPTY_MAX_RECENT_FILES: usize = 5;
/// 空态欢迎页固定壳层 UI 字号（与文档正文放大字号隔离）。
pub const EMPTY_TITLE_FONT_SIZE: f32 = 22.0;
pub const EMPTY_SUBTITLE_FONT_SIZE: f32 = 13.0;
pub const EMPTY_ACTION_FONT_SIZE: f32 = 13.0;
pub const EMPTY_SHORTCUT_FONT_SIZE: f32 = 11.0;
pub const EMPTY_SECTION_FONT_SIZE: f32 = 11.0;
pub const EMPTY_RECENT_NAME_FONT_SIZE: f32 = 12.5;
pub const EMPTY_RECENT_PATH_FONT_SIZE: f32 = 11.0;

const EMPTY_CONTENT_MAX_WIDTH: f32 = 360.0;
const ICON_NEW_MARKDOWN: &str = "icon/ui/plus.svg";
const ICON_OPEN_FILE: &str = "icon/ui/file.svg";
const ICON_OPEN_FOLDER: &str = "icon/workspace/folder.svg";
const ICON_REOPEN_CLOSED: &str = "icon/ui/corner-up-left.svg";
const ICON_RECENT_FILE: &str = "icon/ui/file.svg";

/// 空态欢迎页主操作类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmptyWorkbenchActionKind {
    NewMarkdown,
    OpenFile,
    OpenFolder,
    ReopenClosedTab,
}

/// 空态欢迎页单条主操作描述。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptyWorkbenchActionItem {
    pub id: &'static str,
    pub label: SharedString,
    pub shortcut: Option<SharedString>,
    pub icon: &'static str,
    pub kind: EmptyWorkbenchActionKind,
}

/// 空态欢迎页最近文件展示项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptyWorkbenchRecentItem {
    pub path: PathBuf,
    pub file_name: SharedString,
    pub parent_display: Option<SharedString>,
}

/// 空态欢迎页不可变展示快照，供渲染与无头回归测试共享单一真值。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptyWorkbenchModel {
    pub title: SharedString,
    pub subtitle: SharedString,
    pub recent_heading: SharedString,
    pub actions: Vec<EmptyWorkbenchActionItem>,
    pub recent_files: Vec<EmptyWorkbenchRecentItem>,
}

/// 极简空态欢迎页构建器与渲染器。
pub struct EmptyWorkbenchView;

/// 解析当前策略下实际生效的默认新建文件格式（缓存内置插件注册表避免每次渲染重复分配）。
#[must_use]
pub fn effective_default_new_file_format(cx: &App) -> FormatId {
    static BUILTIN_PLUGINS: OnceLock<DocumentPluginRegistry> = OnceLock::new();
    let preferred = crate::settings::GlobalEditorSettings::default_new_file_format(cx);
    cx.try_global::<gmark_ui::extensions::OpenPolicyGlobal>()
        .map(|policy| {
            let registry = BUILTIN_PLUGINS.get_or_init(DocumentPluginRegistry::builtin_default);
            let plugin_enabled = registry
                .plugin_for_format(&preferred)
                .is_none_or(|plugin| policy.is_plugin_enabled(&plugin.id));
            if plugin_enabled {
                preferred.clone()
            } else {
                FormatId::PLAIN_TEXT
            }
        })
        .unwrap_or(preferred)
}

impl EmptyWorkbenchView {
    /// 依据当前语言和快照构造欢迎页模型，显示品牌与窗口标题保持一致。
    #[must_use]
    pub fn build_model(
        has_closed_tabs: bool,
        recent_files: &[PathBuf],
        cx: &App,
    ) -> EmptyWorkbenchModel {
        let strings = current_i18n(cx);
        let zh = is_chinese_strings(&strings);
        let subtitle: SharedString = if zh {
            "打开文档或新建笔记以开始写作".into()
        } else {
            "Open a document or create a new note to begin".into()
        };
        let recent_heading: SharedString = if zh {
            "最近打开".into()
        } else {
            "Recent".into()
        };

        let default_format = effective_default_new_file_format(cx);
        let new_label = match (default_format.as_str(), zh) {
            ("plain_text", true) => "新建纯文本",
            ("plain_text", false) => "New Plain Text",
            ("typst", true) => "新建 Typst",
            ("typst", false) => "New Typst",
            ("json", true) => "新建 JSON",
            ("json", false) => "New JSON",
            ("json_lines" | "jsonl", true) => "新建 JSONL",
            ("json_lines" | "jsonl", false) => "New JSONL",
            ("csv", true) => "新建 CSV",
            ("csv", false) => "New CSV",
            ("tsv", true) => "新建 TSV",
            ("tsv", false) => "New TSV",
            (_, true) => "新建 Markdown",
            (_, false) => "New Markdown",
        };

        let mut actions = vec![
            EmptyWorkbenchActionItem {
                id: "wb-empty-new-markdown",
                label: new_label.into(),
                shortcut: shortcut_badge(cx, ShortcutCommand::NewTab),
                icon: ICON_NEW_MARKDOWN,
                kind: EmptyWorkbenchActionKind::NewMarkdown,
            },
            EmptyWorkbenchActionItem {
                id: "wb-empty-open-file",
                label: if zh {
                    "打开文件…"
                } else {
                    "Open File…"
                }
                .into(),
                shortcut: shortcut_badge(cx, ShortcutCommand::OpenFile),
                icon: ICON_OPEN_FILE,
                kind: EmptyWorkbenchActionKind::OpenFile,
            },
            EmptyWorkbenchActionItem {
                id: "wb-empty-open-folder",
                label: if zh {
                    "打开文件夹…"
                } else {
                    "Open Folder…"
                }
                .into(),
                shortcut: shortcut_badge(cx, ShortcutCommand::OpenFolder),
                icon: ICON_OPEN_FOLDER,
                kind: EmptyWorkbenchActionKind::OpenFolder,
            },
        ];

        if has_closed_tabs {
            actions.push(EmptyWorkbenchActionItem {
                id: "wb-empty-reopen-closed",
                label: if zh {
                    "重新打开关闭的标签页"
                } else {
                    "Reopen Closed Tab"
                }
                .into(),
                shortcut: shortcut_badge(cx, ShortcutCommand::ReopenClosedTab),
                icon: ICON_REOPEN_CLOSED,
                kind: EmptyWorkbenchActionKind::ReopenClosedTab,
            });
        }

        let recent_items = recent_files
            .iter()
            .take(EMPTY_MAX_RECENT_FILES)
            .map(|path| EmptyWorkbenchRecentItem {
                path: path.clone(),
                file_name: format_recent_file_name(path),
                parent_display: format_recent_parent(path),
            })
            .collect();

        EmptyWorkbenchModel {
            title: "Gmark".into(),
            subtitle,
            recent_heading,
            actions,
            recent_files: recent_items,
        }
    }

    /// 在 `wb.editor_surface` 实色画布中央渲染极简欢迎页。
    pub fn render(
        model: EmptyWorkbenchModel,
        weak_wb: WeakEntity<Workbench>,
        theme: &Theme,
    ) -> AnyElement {
        let wb = &theme.colors.workbench;
        let text_primary = wb.text_primary;
        let text_tertiary = wb.text_tertiary;
        let icon_color = wb.icon;
        let control_surface = wb.control_surface;
        let control_hover = wb.control_hover;
        let control_pressed = wb.control_pressed;
        let border_subtle = wb.border_subtle;

        let action_rows = model.actions.into_iter().map(|item| {
            let wb_ref = weak_wb.clone();
            let (id, kind) = (item.id, item.kind);
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .w_full()
                .h(px(34.0))
                .px(px(10.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .cursor_pointer()
                .hover(move |s| s.bg(control_hover))
                .active(move |s| s.bg(control_pressed))
                .on_click(move |_, window, cx| {
                    dispatch_empty_workbench_action(&wb_ref, kind, window, cx);
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .overflow_hidden()
                        .child(
                            svg()
                                .path(item.icon)
                                .size(px(15.0))
                                .flex_shrink_0()
                                .text_color(icon_color),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .text_ellipsis()
                                .line_clamp(1)
                                .text_size(px(EMPTY_ACTION_FONT_SIZE))
                                .text_color(text_primary)
                                .child(item.label),
                        ),
                )
                .when_some(item.shortcut, |this, shortcut| {
                    this.child(
                        div()
                            .flex_shrink_0()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(control_surface)
                            .border_1()
                            .border_color(border_subtle)
                            .text_size(px(EMPTY_SHORTCUT_FONT_SIZE))
                            .text_color(text_tertiary)
                            .whitespace_nowrap()
                            .child(shortcut),
                    )
                })
                .into_any_element()
        });

        let has_recent = !model.recent_files.is_empty();
        let recent_heading = model.recent_heading;
        let recent_rows = model
            .recent_files
            .into_iter()
            .enumerate()
            .map(|(idx, item)| {
                let wb_ref = weak_wb.clone();
                let full_path = SharedString::from(item.path.display().to_string());
                let tooltip_path = full_path.clone();
                let selector = format!("wb-empty-recent-{idx}");
                div()
                    .id(("wb-empty-recent", idx))
                    .debug_selector(move || selector.clone())
                    .w_full()
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(control_hover))
                    .active(move |s| s.bg(control_pressed))
                    .tooltip(move |_window, cx| ui_tooltip(tooltip_path.clone(), cx))
                    .on_click(move |_, window, cx| {
                        dispatch_empty_recent_file(&wb_ref, &full_path, window, cx);
                    })
                    .child(
                        div()
                            .min_w(px(0.0))
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .overflow_hidden()
                            .child(
                                svg()
                                    .path(ICON_RECENT_FILE)
                                    .size(px(13.0))
                                    .flex_shrink_0()
                                    .text_color(icon_color),
                            )
                            .child(
                                div()
                                    .min_w(px(0.0))
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .line_clamp(1)
                                    .text_size(px(EMPTY_RECENT_NAME_FONT_SIZE))
                                    .text_color(text_primary)
                                    .child(item.file_name),
                            ),
                    )
                    .when_some(item.parent_display, |this, parent| {
                        this.child(
                            div()
                                .min_w(px(0.0))
                                .max_w(relative(0.45))
                                .overflow_hidden()
                                .text_ellipsis()
                                .line_clamp(1)
                                .text_size(px(EMPTY_RECENT_PATH_FONT_SIZE))
                                .text_color(text_tertiary)
                                .child(parent),
                        )
                    })
                    .into_any_element()
            });

        let focus_wb = weak_wb.clone();
        div()
            .id("wb-empty-state")
            .debug_selector(|| "wb-empty-state".to_owned())
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .bg(wb.editor_surface)
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                let handle = focus_wb
                    .read_with(cx, |this, _| this.focus_handle.clone())
                    .ok();
                if let Some(handle) = handle
                    && !handle.is_focused(window)
                {
                    window.focus(&handle, cx);
                }
            })
            .child(
                div()
                    .w_full()
                    .min_h(relative(1.0))
                    .min_w(px(0.0))
                    .px(px(20.0))
                    .py(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("wb-empty-state-content")
                            .debug_selector(|| "wb-empty-state-content".to_owned())
                            .w_full()
                            .max_w(px(EMPTY_CONTENT_MAX_WIDTH))
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(16.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(EMPTY_TITLE_FONT_SIZE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(text_primary)
                                            .child(model.title),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .text_center()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .line_clamp(2)
                                            .text_size(px(EMPTY_SUBTITLE_FONT_SIZE))
                                            .text_color(text_tertiary)
                                            .child(model.subtitle),
                                    ),
                            )
                            .child(
                                div()
                                    .id("wb-empty-actions")
                                    .debug_selector(|| "wb-empty-actions".to_owned())
                                    .w_full()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .children(action_rows),
                            )
                            .when(has_recent, |this| {
                                this.child(
                                    div()
                                        .id("wb-empty-recent-section")
                                        .debug_selector(|| "wb-empty-recent-section".to_owned())
                                        .w_full()
                                        .min_w(px(0.0))
                                        .pt(px(10.0))
                                        .border_t_1()
                                        .border_color(border_subtle)
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .px(px(10.0))
                                                .text_size(px(EMPTY_SECTION_FONT_SIZE))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(text_tertiary)
                                                .child(recent_heading),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w(px(0.0))
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.0))
                                                .children(recent_rows),
                                        ),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}

fn shortcut_badge(cx: &App, command: ShortcutCommand) -> Option<SharedString> {
    resolved_active_shortcut_keys(cx, command)
        .first()
        .map(|raw| SharedString::from(format_shortcut_for_display(raw)))
}

fn format_recent_file_name(path: &Path) -> SharedString {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(|name| SharedString::from(name.to_owned()))
        .unwrap_or_else(|| SharedString::from(path.display().to_string()))
}

fn format_recent_parent(path: &Path) -> Option<SharedString> {
    let parent = path.parent()?;
    let segments: Vec<String> = parent
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if segments.is_empty() {
        let raw = parent.display().to_string();
        return (!raw.is_empty()).then(|| SharedString::from(raw));
    }
    if segments.len() <= 2 {
        Some(SharedString::from(segments.join("/")))
    } else {
        let tail = &segments[segments.len() - 2..];
        Some(SharedString::from(format!("…/{}", tail.join("/"))))
    }
}

impl Workbench {
    /// 替换提供器时递增代次，防止此前排队的结果覆盖新提供器的快照。
    pub fn set_recent_files_provider(&mut self, provider: RecentFilesProvider) {
        self.host_hooks.recent_files_generation =
            self.host_hooks.recent_files_generation.wrapping_add(1);
        self.host_hooks.recent_files_provider = Some(provider);
    }

    /// 显式提供器优先；桥接时也更新代次，避免旧快照覆盖新注册的来源。
    pub(crate) fn set_recent_files_provider_if_unset(
        &mut self,
        provider: RecentFilesProvider,
    ) -> bool {
        if self.host_hooks.recent_files_provider.is_some() {
            return false;
        }
        self.set_recent_files_provider(provider);
        true
    }

    /// 只读已提交的快照，避免同步提供器读取正在租用的工作台。
    #[must_use]
    pub fn recent_files(&self, _cx: &App) -> Vec<PathBuf> {
        self.host_hooks.recent_files_snapshot.clone()
    }

    /// 租约释放后读取显式提供器或原插槽兜底，仅在快照变化时重绘。
    pub(super) fn refresh_recent_files_after_render(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let provider = self.host_hooks.recent_files_provider.clone();
        let slot = self.chrome_slot.clone();
        let generation = self.host_hooks.recent_files_generation;
        let workbench = cx.entity().downgrade();
        window.defer(cx, move |_window, cx| {
            let recent = provider.map_or_else(|| slot.recent_files(cx), |provider| provider(cx));
            let _ = workbench.update(cx, |wb, cx| {
                if wb.host_hooks.recent_files_generation == generation
                    && wb.host_hooks.recent_files_snapshot != recent
                {
                    wb.host_hooks.recent_files_snapshot = recent;
                    cx.notify();
                }
            });
        });
    }

    /// 构建当前工作台的空态欢迎页展示模型。
    #[must_use]
    pub fn empty_workbench_model(&self, cx: &App) -> EmptyWorkbenchModel {
        let recent = self.recent_files(cx);
        EmptyWorkbenchView::build_model(!self.closed_tabs.is_empty(), &recent, cx)
    }

    /// 按当前默认新建文件类型打开未命名标签，失败时向用户展示错误提示。
    pub(super) fn open_new_untitled_tab_with_notice(
        &mut self,
        target_pane: Option<crate::pane_tree::PaneId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Err(error) = self.open_new_untitled_tab(target_pane, window, cx) {
            self.push_notice(
                NoticeLevel::Error,
                SharedString::from(error.to_string()),
                cx,
            );
        }
    }

    pub(super) fn shell_action_handler(&self) -> Option<ShellActionCallback> {
        self.host_hooks.on_shell_action.clone()
    }

    pub(super) fn render_empty_workbench_view(
        &self,
        theme: &Theme,
        cx: &Context<Self>,
    ) -> AnyElement {
        let model = self.empty_workbench_model(cx);
        EmptyWorkbenchView::render(model, cx.entity().downgrade(), theme)
    }
}

/// 在彻底释放 `Entity<Workbench>` 借用后再执行空态欢迎页主操作，杜绝宿主回调内重入更新工作台失败。
fn dispatch_empty_workbench_action(
    weak_wb: &WeakEntity<Workbench>,
    kind: EmptyWorkbenchActionKind,
    window: &mut Window,
    cx: &mut App,
) {
    if kind == EmptyWorkbenchActionKind::NewMarkdown {
        let handle = weak_wb
            .read_with(cx, |this, _| this.focus_handle.clone())
            .ok();
        if let Some(handle) = handle
            && !handle.is_focused(window)
        {
            window.focus(&handle, cx);
        }
        window.dispatch_action(Box::new(NewTab), cx);
        return;
    }

    let handler = weak_wb
        .read_with(cx, |this, _| this.shell_action_handler())
        .ok()
        .flatten();
    let (shell_cmd, fallback): (&'static str, Box<dyn Action>) = match kind {
        EmptyWorkbenchActionKind::OpenFile => ("shell:open_file", Box::new(OpenFile)),
        EmptyWorkbenchActionKind::OpenFolder => ("shell:open_folder", Box::new(OpenFolder)),
        EmptyWorkbenchActionKind::ReopenClosedTab => {
            ("shell:reopen_closed_tab", Box::new(ReopenClosedTab))
        }
        EmptyWorkbenchActionKind::NewMarkdown => return,
    };
    if let Some(handler) = handler {
        handler(ShellChromeAction::Custom(shell_cmd.into()), window, cx);
    } else {
        window.dispatch_action(fallback, cx);
    }
}

/// 在彻底释放 `Entity<Workbench>` 借用后再执行最近文件点击回调。
fn dispatch_empty_recent_file(
    weak_wb: &WeakEntity<Workbench>,
    full_path: &SharedString,
    window: &mut Window,
    cx: &mut App,
) {
    let handler = weak_wb
        .read_with(cx, |this, _| this.shell_action_handler())
        .ok()
        .flatten();
    if let Some(handler) = handler {
        let cmd = format!("shell:open_recent:{full_path}");
        handler(ShellChromeAction::Custom(cmd.into()), window, cx);
    }
}
