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
use gpui::{App, AppContext as _, Entity, SharedString, Task};

pub use bar::{FindReplaceBarCallbacks, render_find_replace_bar};
pub use matcher::{
    apply_replace_all, apply_replace_single, compute_find_matches, is_complex_regex_search,
    project_matches_to_lines, validate_regex_pattern,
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
    pub(super) background_task: Option<Task<()>>,
    pub(super) search_generation: u64,
    pub(super) background_pending: bool,
    pub(super) background_completions: u64,
    pub(super) background_rejections: u64,
    pending_previous_start: Option<usize>,
}

/// 一次后台复杂正则检索的身份；回写前必须与当前代次、修订、查询和选项全部一致。
#[derive(Clone, Debug)]
pub(crate) struct FindSearchJob {
    pub(crate) generation: u64,
    pub(crate) query: String,
    pub(crate) options: MarkdownFindOptions,
    pub(crate) revision: u64,
    pub(crate) previous_start: Option<usize>,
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
            background_task: None,
            search_generation: 0,
            background_pending: false,
            background_completions: 0,
            background_rejections: 0,
            pending_previous_start: None,
        }
    }

    /// 后台复杂正则检索是否正在等待结果（供限流与回归观测）。
    /// 只以任务结果尚待回写为准，避免已结束但被修订校验拒绝的旧 Task 句柄卡住后续刷新。
    #[must_use]
    pub fn background_search_pending(&self) -> bool {
        self.background_pending
    }

    /// 返回已接受的复杂正则后台结果数。
    #[must_use]
    pub fn background_search_completions(&self) -> u64 {
        self.background_completions
    }

    /// 返回因代次/修订/查询变化被拒绝的迟到后台结果数。
    #[must_use]
    pub fn background_search_rejections(&self) -> u64 {
        self.background_rejections
    }

    /// 取消在途后台查找并推进代次，使迟到结果无法写入当前状态。
    pub fn cancel_background_search(&mut self) {
        self.search_generation = self.search_generation.wrapping_add(1);
        self.background_task = None;
        self.background_pending = false;
        self.pending_previous_start = None;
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

    /// 关闭查找与替换栏，保留既有输入便于下次快速恢复，并取消迟到后台结果。
    pub fn close(&mut self) {
        self.visible = false;
        self.replace_visible = false;
        self.cancel_background_search();
    }

    /// 按当前查询与选项重新计算命中；关闭时跳过计算，复杂正则只标记待后台调度。
    pub fn recompute(&mut self, text: &str, cx: &App) {
        if !self.visible {
            return;
        }
        let previous_start = self
            .matches
            .get(self.active_index)
            .map(|item| item.byte_range.start);
        let query = self.query(cx);
        if query.is_empty() {
            self.search_generation = self.search_generation.wrapping_add(1);
            self.background_pending = false;
            self.background_task = None;
            self.pending_previous_start = None;
            self.error = None;
            self.matches.clear();
            self.active_index = 0;
            return;
        }
        if is_complex_regex_search(&query, self.options, text.len()) {
            if let Err(message) = validate_regex_pattern(&query, self.options) {
                self.search_generation = self.search_generation.wrapping_add(1);
                self.background_pending = false;
                self.background_task = None;
                self.pending_previous_start = None;
                self.matches.clear();
                self.active_index = 0;
                self.set_invalid_regex_error(message, cx);
                return;
            }
            self.search_generation = self.search_generation.wrapping_add(1);
            self.background_task = None;
            self.background_pending = true;
            self.pending_previous_start = previous_start;
            self.error = None;
            self.matches.clear();
            self.active_index = 0;
            return;
        }
        self.search_generation = self.search_generation.wrapping_add(1);
        self.background_task = None;
        self.background_pending = false;
        self.pending_previous_start = None;
        match compute_find_matches(text, &query, self.options) {
            Ok(matches) => {
                self.error = None;
                self.apply_matches(matches, previous_start);
            }
            Err(message) => {
                self.matches.clear();
                self.active_index = 0;
                self.set_invalid_regex_error(message, cx);
            }
        }
    }

    fn apply_matches(&mut self, matches: Vec<MarkdownFindMatch>, previous_start: Option<usize>) {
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

    fn set_invalid_regex_error(&mut self, message: String, cx: &App) {
        let ui = crate::i18n::markdown_strings(cx);
        self.error = Some(format!("{}{message}", ui.invalid_regex_prefix).into());
    }

    /// 为当前查询创建后台任务身份；非法正则同步报错返回 `None`。
    pub(crate) fn begin_background_search(
        &mut self,
        query: &str,
        options: MarkdownFindOptions,
        revision: u64,
        cx: &App,
    ) -> Option<FindSearchJob> {
        if let Err(message) = validate_regex_pattern(query, options) {
            self.search_generation = self.search_generation.wrapping_add(1);
            self.background_pending = false;
            self.background_task = None;
            self.matches.clear();
            self.active_index = 0;
            self.set_invalid_regex_error(message, cx);
            return None;
        }
        let previous_start = self.pending_previous_start.take().or_else(|| {
            self.matches
                .get(self.active_index)
                .map(|item| item.byte_range.start)
        });
        self.search_generation = self.search_generation.wrapping_add(1);
        self.background_pending = true;
        self.background_task = None;
        self.error = None;
        self.matches.clear();
        self.active_index = 0;
        Some(FindSearchJob {
            generation: self.search_generation,
            query: query.to_owned(),
            options,
            revision,
            previous_start,
        })
    }

    /// 校验代次、文档修订、可见状态与查询选项后安装后台结果；迟到结果只计入拒绝。
    pub(crate) fn complete_background_search(
        &mut self,
        job: &FindSearchJob,
        result: Result<Vec<MarkdownFindMatch>, String>,
        current_revision: u64,
        cx: &App,
    ) -> bool {
        let current = job.generation == self.search_generation
            && self.visible
            && self.background_pending
            && current_revision == job.revision
            && self.options == job.options
            && self.query(cx) == job.query;
        if !current {
            if job.generation == self.search_generation {
                // 同一代次被修订/查询校验拒绝时任务已经结束，必须同时释放句柄，
                // 否则仅靠 background_task.is_some() 会让后续刷新永久停在待定态。
                self.background_pending = false;
                self.background_task = None;
            }
            self.background_rejections += 1;
            return false;
        }
        self.background_pending = false;
        self.background_task = None;
        match result {
            Ok(matches) => {
                self.error = None;
                self.apply_matches(matches, job.previous_start);
            }
            Err(message) => {
                self.matches.clear();
                self.active_index = 0;
                self.set_invalid_regex_error(message, cx);
            }
        }
        self.background_completions += 1;
        true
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 查找关闭时不得重算；后台结果必须校验修订并只接受当前代次结果。
    #[gpui::test]
    fn closed_find_skips_work_and_stale_background_results_are_rejected(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            let mut state = MarkdownFindState::new(cx);
            state.matches.push(MarkdownFindMatch {
                byte_range: 0..1,
                line: 0,
                line_start: 0,
                line_end: 1,
            });
            let before = state.matches.clone();
            state.recompute("hello", cx);
            assert_eq!(state.matches, before, "closed find must skip recompute");

            state.open(false);
            state.options.regex = true;
            state
                .query_input
                .update(cx, |input, cx| input.set_text("abc+", cx));
            let job = state
                .begin_background_search("abc+", state.options, 7, cx)
                .expect("valid regex must create background job");
            assert!(state.background_search_pending());
            assert!(!state.complete_background_search(&job, Ok(Vec::new()), 8, cx));
            assert_eq!(state.background_search_rejections(), 1);
            assert!(!state.background_search_pending());
            assert!(state.matches.is_empty());

            let job = state
                .begin_background_search("abc+", state.options, 8, cx)
                .expect("new background job");
            let matches = vec![MarkdownFindMatch {
                byte_range: 0..3,
                line: 0,
                line_start: 0,
                line_end: 3,
            }];
            assert!(state.complete_background_search(&job, Ok(matches), 8, cx));
            assert_eq!(state.background_search_completions(), 1);
            assert_eq!(state.matches.len(), 1);
            assert!(!state.background_search_pending());
            state.close();
            assert!(!state.background_search_pending());
        });
    }
}
