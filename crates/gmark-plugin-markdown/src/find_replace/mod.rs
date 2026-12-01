// @author kongweiguang

//! Markdown 文档查找与替换状态机及浮动面板。
//!
//! 拆分为三个职责清晰的短文件（彻底替代历史 891 行巨文件）：
//! - `mod.rs`：查找选项、命中模型与控制器状态；
//! - `matcher.rs`：大小写/全词/正则纯文本检索、安全替换与可见块命中投影；
//! - `bar.rs`：基于 `gmark_ui::text::TextInput` + `text_input_host` 的浮动查找替换栏渲染。

mod bar;
mod matcher;

use std::ops::Range;

use gmark_ui::text::{TextInput, TextInputOptions};
use gpui::{App, AppContext as _, Entity, SharedString};

pub use bar::{FindReplaceBarCallbacks, render_find_replace_bar};
pub use matcher::{
    apply_replace_all, apply_replace_single, compute_find_matches, project_matches_to_lines,
};

/// 单条查找命中的 UTF-8 字节区间（基于规范 LF 文档正文）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownFindMatch {
    /// 命中文本在全文中的 UTF-8 字节范围。
    pub byte_range: Range<usize>,
    /// 0-based 逻辑行号。
    pub line: usize,
    /// 行内 UTF-8 起始字节偏移。
    pub line_start: usize,
    /// 行内 UTF-8 结束字节偏移。
    pub line_end: usize,
}

/// 查找匹配选项，默认不区分大小写、非全词、非正则。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarkdownFindOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

/// 单个 `MarkdownView` 私有的查找与替换控制器状态。
///
/// 独立持有 `TextInput` 实体，避免借壳 `Entity<Block>` 单行输入并确保多窗格互不干扰。
pub struct MarkdownFindState {
    pub visible: bool,
    pub replace_visible: bool,
    pub options: MarkdownFindOptions,
    pub query_input: Entity<TextInput>,
    pub replace_input: Entity<TextInput>,
    pub matches: Vec<MarkdownFindMatch>,
    pub active_index: usize,
    pub error: Option<SharedString>,
}

impl MarkdownFindState {
    /// 创建绑定到当前窗格的查找与替换控制器状态。
    #[must_use]
    pub fn new(cx: &mut App) -> Self {
        let ui = crate::i18n::markdown_strings(cx);
        let query_placeholder = SharedString::from(ui.find_placeholder);
        let replace_placeholder = SharedString::from(ui.replace_placeholder);
        let query_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: query_placeholder,
                    select_all_on_focus: true,
                    ..TextInputOptions::default()
                },
            )
        });
        let replace_input = cx.new(|cx| {
            TextInput::new(
                cx,
                TextInputOptions {
                    placeholder: replace_placeholder,
                    ..TextInputOptions::default()
                },
            )
        });
        Self {
            visible: false,
            replace_visible: false,
            options: MarkdownFindOptions::default(),
            query_input,
            replace_input,
            matches: Vec::new(),
            active_index: 0,
            error: None,
        }
    }

    /// 同步当前界面语言到查找与替换输入框占位符，避免语言切换后残留旧语种提示。
    pub fn sync_localized_placeholders(&self, cx: &mut App) {
        let ui = crate::i18n::markdown_strings(cx);
        let query_placeholder = SharedString::from(ui.find_placeholder);
        let replace_placeholder = SharedString::from(ui.replace_placeholder);
        self.query_input.update(cx, |input, cx| {
            if input.options().placeholder != query_placeholder {
                input.set_placeholder(query_placeholder, cx);
            }
        });
        self.replace_input.update(cx, |input, cx| {
            if input.options().placeholder != replace_placeholder {
                input.set_placeholder(replace_placeholder, cx);
            }
        });
    }

    /// 返回查找框当前查询字符串。
    #[must_use]
    pub fn query(&self, cx: &App) -> String {
        self.query_input.read(cx).text().to_owned()
    }

    /// 返回替换框当前替换字符串。
    #[must_use]
    pub fn replacement(&self, cx: &App) -> String {
        self.replace_input.read(cx).text().to_owned()
    }

    /// 返回是否存在处于活跃 IME 组合态的查找或替换输入框。
    #[must_use]
    pub fn has_active_ime(&self, cx: &App) -> bool {
        self.query_input.read(cx).has_ime_composition()
            || self.replace_input.read(cx).has_ime_composition()
    }

    /// 打开查找栏（可选展开替换行）。
    pub fn open(&mut self, with_replace: bool) {
        self.visible = true;
        if with_replace {
            self.replace_visible = true;
        }
    }

    /// 关闭查找与替换栏，保留既有输入便于下次快速恢复。
    pub fn close(&mut self) {
        self.visible = false;
        self.replace_visible = false;
    }

    /// 按当前查询与选项重新计算全部命中，并尽量保持原先选中的命中偏移。
    pub fn recompute(&mut self, text: &str, cx: &App) {
        let previous_start = self
            .matches
            .get(self.active_index)
            .map(|item| item.byte_range.start);
        let query = self.query(cx);
        match compute_find_matches(text, &query, self.options) {
            Ok(matches) => {
                self.error = None;
                self.matches = matches;
                if self.matches.is_empty() {
                    self.active_index = 0;
                } else if let Some(prev) = previous_start {
                    self.active_index = self
                        .matches
                        .iter()
                        .position(|item| item.byte_range.start >= prev)
                        .unwrap_or(0);
                } else {
                    self.active_index = self.active_index.min(self.matches.len().saturating_sub(1));
                }
            }
            Err(message) => {
                self.matches.clear();
                self.active_index = 0;
                let ui = crate::i18n::markdown_strings(cx);
                self.error = Some(format!("{}{message}", ui.invalid_regex_prefix).into());
            }
        }
    }

    /// 向前或向后循环切换当前激活命中，返回切换后的激活命中快照。
    pub fn step(&mut self, forward: bool) -> Option<&MarkdownFindMatch> {
        if self.matches.is_empty() {
            self.active_index = 0;
            return None;
        }
        let len = self.matches.len();
        self.active_index = if forward {
            (self.active_index + 1) % len
        } else {
            (self.active_index + len - 1) % len
        };
        self.matches.get(self.active_index)
    }

    /// 返回当前激活的查找命中。
    #[must_use]
    pub fn active_match(&self) -> Option<&MarkdownFindMatch> {
        self.matches.get(self.active_index)
    }
}
