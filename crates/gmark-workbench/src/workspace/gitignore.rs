// @author kongweiguang

//! 轻量纯 Rust `.gitignore` 规则栈与逗号分隔 Include/Exclude Glob 过滤器。
//!
//! 设计目标：
//! - 直接复用 `regex::RegexSet` 将每帧规则按 `basename` / `anchored` 分组编译为单遍线性自动机，
//!   普通未忽略路径无需逐条运行数百上千次 `Regex::is_match`；
//! - 严格保留 Git 最后命中规则、嵌套 `.gitignore` 作用域、`!` 取反、尾部 `/` 仅匹配目录、
//!   前导/中间 `/` 锚定以及 `**`、`*`、`?`、`[...]` 字符类语义；
//! - 从内层向外层逆序求值并在首个命中帧短路；单帧 `RegexSet` 编译超限或含单条非法规则时
//!   自动回退为逐条安全编译，保证与原逐条求值 100% 等价且绝不静默丢失有效规则。

use std::borrow::Cow;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use regex::{Regex, RegexBuilder, RegexSet, RegexSetBuilder};

use super::paths::{
    normalize_workspace_path, relative_display, strip_workspace_prefix,
    workspace_path_is_git_metadata_dir,
};

/// 单个 `.gitignore` 文件允许读取的最大体积（256 KiB），避免异常大文件拖慢遍历。
const MAX_GITIGNORE_BYTES: u64 = 256 * 1024;
/// 单个 `.gitignore` 文件最多解析的规则条数。
const MAX_RULES_PER_FILE: usize = 2048;
/// 单条 Glob 编译出的 Regex 体积上限。
const GLOB_REGEX_SIZE_LIMIT: usize = 256 * 1024;
/// 单个规则帧 `RegexSet` 编译体积上限（4 MiB），超限时安全回退为逐条匹配。
const FRAME_REGEX_SET_SIZE_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
struct GitIgnoreRuleMeta {
    negated: bool,
    dir_only: bool,
}

#[derive(Clone, Debug)]
enum CompiledRuleGroup {
    /// 快路径：整组规则编译为单遍 `RegexSet`，`indices[set_idx]` 映射回帧内原始规则下标。
    Set { set: RegexSet, indices: Vec<usize> },
    /// 兜底路径：仅当整帧 `RegexSet` 超出体积上限或包含非法单条模式时使用，逐条保持完全一致语义。
    Fallback(Vec<(usize, Regex)>),
}

impl CompiledRuleGroup {
    fn compile(items: Vec<(usize, String)>) -> Option<Self> {
        if items.is_empty() {
            return None;
        }
        let sources: Vec<&str> = items.iter().map(|(_, src)| src.as_str()).collect();
        if let Ok(set) = RegexSetBuilder::new(&sources)
            .size_limit(FRAME_REGEX_SET_SIZE_LIMIT)
            .build()
        {
            let indices = items.into_iter().map(|(idx, _)| idx).collect();
            return Some(Self::Set { set, indices });
        }
        let fallback: Vec<(usize, Regex)> = items
            .into_iter()
            .filter_map(|(idx, src)| {
                compile_glob_regex(&src, &src)
                    .ok()
                    .map(|regex| (idx, regex))
            })
            .collect();
        (!fallback.is_empty()).then_some(Self::Fallback(fallback))
    }

    /// 在组内查找命中 `text` 且满足 `dir_only` 约束的最大（即最后定义）规则下标。
    fn last_match_index(
        &self,
        text: &str,
        is_dir: bool,
        meta: &[GitIgnoreRuleMeta],
        has_dir_only: bool,
    ) -> Option<usize> {
        match self {
            Self::Set { set, indices } => {
                let mut best: Option<usize> = None;
                for set_idx in set.matches(text) {
                    let rule_idx = indices[set_idx];
                    if has_dir_only && !is_dir && meta[rule_idx].dir_only {
                        continue;
                    }
                    best = Some(best.map_or(rule_idx, |prev| prev.max(rule_idx)));
                }
                best
            }
            Self::Fallback(rules) => {
                for &(rule_idx, ref regex) in rules.iter().rev() {
                    if has_dir_only && !is_dir && meta[rule_idx].dir_only {
                        continue;
                    }
                    if regex.is_match(text) {
                        return Some(rule_idx);
                    }
                }
                None
            }
        }
    }
}

#[derive(Clone, Debug)]
struct GitIgnoreFrame {
    base_dir: PathBuf,
    rules: Vec<GitIgnoreRuleMeta>,
    has_dir_only: bool,
    basename_group: Option<CompiledRuleGroup>,
    anchored_group: Option<CompiledRuleGroup>,
}

impl GitIgnoreFrame {
    /// 返回本帧内最后一条命中规则的忽略决策（`Some(true)` 忽略、`Some(false)` 取反放行、`None` 未命中）。
    fn evaluate(&self, rel_slash: Option<&str>, basename: &str, is_dir: bool) -> Option<bool> {
        let mut last_idx = self.basename_group.as_ref().and_then(|group| {
            group.last_match_index(basename, is_dir, &self.rules, self.has_dir_only)
        });
        if let (Some(group), Some(rel)) = (self.anchored_group.as_ref(), rel_slash)
            && let Some(idx) = group.last_match_index(rel, is_dir, &self.rules, self.has_dir_only)
        {
            last_idx = Some(last_idx.map_or(idx, |prev| prev.max(idx)));
        }
        last_idx.map(|idx| !self.rules[idx].negated)
    }
}

/// 随目录递归压栈/弹栈的 `.gitignore` 求值器。
///
/// 按外层到内层、规则从上到下的顺序定义语义，最后一条命中的规则决定最终结果；
/// 实现上从内层向外层逆序求值，首个命中的帧即可短路返回。
/// 父目录一旦被忽略，其内部任何取反规则都不会重新放行（与 Git 行为一致）。
#[derive(Clone, Debug)]
pub struct GitIgnoreStack {
    root: PathBuf,
    /// 使用 `Arc` 共享规则帧，使 BFS 跨分支克隆规则栈时保持 O(depth) 指针拷贝而不复制 RegexSet。
    frames: Vec<Arc<GitIgnoreFrame>>,
}

impl GitIgnoreStack {
    /// 以指定工作区根目录创建 `.gitignore` 规则栈（不会自动读取根目录 `.gitignore`，
    /// 请通过 [`Self::push_dir`] 或 [`Self::for_root`] 加载）。
    #[must_use]
    pub fn new(root: &Path) -> Self {
        Self {
            root: normalize_workspace_path(root),
            frames: Vec::new(),
        }
    }

    /// 创建规则栈并立即加载根目录下的 `.gitignore`（若存在）。
    #[must_use]
    pub fn for_root(root: &Path) -> Self {
        let mut stack = Self::new(root);
        let _ = stack.push_dir(&stack.root.clone());
        stack
    }

    /// 进入目录 `dir` 时尝试加载该目录的 `.gitignore` 并压栈；若压入了规则帧则返回 `true`。
    pub fn push_dir(&mut self, dir: &Path) -> bool {
        let ignore_file = dir.join(".gitignore");
        let Ok(meta) = fs::metadata(&ignore_file) else {
            return false;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_GITIGNORE_BYTES {
            return false;
        }
        let Ok(content) = fs::read_to_string(&ignore_file) else {
            return false;
        };
        self.push_rules(dir, &content)
    }

    /// 手动向规则栈压入一组针对 `base_dir` 的 `.gitignore` 文本规则（便于测试与无盘构造）。
    pub fn push_rules(&mut self, base_dir: &Path, content: &str) -> bool {
        let Some(frame) = compile_gitignore_frame(base_dir, content) else {
            return false;
        };
        self.frames.push(Arc::new(frame));
        true
    }

    /// 退出目录时弹出最近压入的规则帧。
    pub fn pop(&mut self) {
        self.frames.pop();
    }

    /// 判断任意路径（含其所有祖先目录）是否被忽略。
    ///
    /// 始终跳过 `.git` 目录；若任意祖先目录已被忽略，则直接返回 `true`。
    #[must_use]
    pub fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        let normalized = normalize_workspace_path(path);
        if workspace_path_is_git_metadata_dir(&self.root, &normalized) {
            return true;
        }
        let Some(relative) = strip_workspace_prefix(&self.root, &normalized) else {
            return false;
        };
        let mut components = relative.components().peekable();
        if components.peek().is_none() {
            return false;
        }
        let mut cursor = self.root.clone();
        while let Some(comp) = components.next() {
            cursor.push(comp.as_os_str());
            let current_is_dir = components.peek().is_some() || is_dir;
            if self.is_entry_ignored(&cursor, current_is_dir) {
                return true;
            }
        }
        false
    }

    /// 在父目录已确认未被忽略的前提下，快速判定单个直接子项是否被忽略。
    ///
    /// 逆序遍历规则帧并在首个命中帧短路返回；跨帧复用单一 `rel_buf` 缓冲，
    /// 仅包含 `basename` 规则的帧无需拼装相对路径。
    #[must_use]
    pub fn is_entry_ignored(&self, path: &Path, is_dir: bool) -> bool {
        if workspace_path_is_git_metadata_dir(&self.root, path) {
            return true;
        }
        let Some(basename) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        if if cfg!(windows) {
            basename.eq_ignore_ascii_case(".git")
        } else {
            basename == ".git"
        } {
            return true;
        }
        if self.frames.is_empty() {
            return false;
        }
        let mut rel_buf = String::new();
        for frame in self.frames.iter().rev() {
            let need_rel = frame.anchored_group.is_some();
            let has_entry = match relative_slash_into(&frame.base_dir, path, need_rel, &mut rel_buf)
            {
                Some(has_entry) => has_entry,
                None => continue,
            };
            if !has_entry {
                continue;
            }
            let rel_slash = need_rel.then_some(rel_buf.as_str());
            if let Some(decision) = frame.evaluate(rel_slash, basename, is_dir) {
                return decision;
            }
        }
        false
    }
}

/// 检查 `path` 是否严格位于已规范化的 `base_dir` 下，并按需把正斜杠相对路径写入复用缓冲 `buf`。
///
/// 返回 `Some(true)` 表示位于 `base_dir` 下的非空子路径，`Some(false)` 表示与 `base_dir` 相等，
/// `None` 表示不在 `base_dir` 内；路径含 `.`/`..` 或 Windows `\\?\UNC\` 前缀时回退 `strip_workspace_prefix`。
fn relative_slash_into(
    base_dir: &Path,
    path: &Path,
    write_rel: bool,
    buf: &mut String,
) -> Option<bool> {
    if write_rel {
        buf.clear();
    }
    let stripped_path = strip_verbatim_borrowed(path)?;
    let base_comps = base_dir.components();
    let mut path_comps = stripped_path.components();

    for base_comp in base_comps {
        let path_comp = path_comps.next()?;
        if matches!(path_comp, Component::CurDir | Component::ParentDir)
            || matches!(base_comp, Component::CurDir | Component::ParentDir)
        {
            return relative_slash_fallback(base_dir, path, write_rel, buf);
        }
        if !components_match(base_comp, path_comp) {
            return if !stripped_path.is_absolute() && base_dir.is_absolute() {
                relative_slash_fallback(base_dir, path, write_rel, buf)
            } else {
                None
            };
        }
    }

    let mut wrote_any = false;
    for comp in path_comps {
        if matches!(comp, Component::CurDir | Component::ParentDir) {
            return relative_slash_fallback(base_dir, path, write_rel, buf);
        }
        if write_rel {
            if wrote_any {
                buf.push('/');
            }
            let text = comp.as_os_str().to_string_lossy();
            if text.contains('\\') {
                for ch in text.chars() {
                    buf.push(if ch == '\\' { '/' } else { ch });
                }
            } else {
                buf.push_str(&text);
            }
        }
        wrote_any = true;
    }
    Some(wrote_any)
}

fn relative_slash_fallback(
    base_dir: &Path,
    path: &Path,
    write_rel: bool,
    buf: &mut String,
) -> Option<bool> {
    let normalized_owned;
    let effective_path = if !path.is_absolute() && base_dir.is_absolute() {
        normalized_owned = normalize_workspace_path(path);
        normalized_owned.as_path()
    } else {
        path
    };
    let relative = strip_workspace_prefix(base_dir, effective_path)?;
    if relative.as_os_str().is_empty() {
        return Some(false);
    }
    if write_rel {
        buf.clear();
        let text = relative.to_string_lossy();
        for ch in text.chars() {
            buf.push(if ch == '\\' { '/' } else { ch });
        }
    }
    Some(true)
}

fn strip_verbatim_borrowed(path: &Path) -> Option<&Path> {
    #[cfg(windows)]
    {
        if let Some(text) = path.to_str() {
            if text.starts_with(r"\\?\UNC\") {
                return None;
            }
            if let Some(rest) = text.strip_prefix(r"\\?\") {
                return Some(Path::new(rest));
            }
        }
    }
    Some(path)
}

fn components_match(left: Component<'_>, right: Component<'_>) -> bool {
    #[cfg(windows)]
    {
        let a = left.as_os_str().to_string_lossy();
        let b = right.as_os_str().to_string_lossy();
        if a.is_ascii() && b.is_ascii() {
            a.eq_ignore_ascii_case(&b)
        } else {
            a.to_lowercase() == b.to_lowercase()
        }
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

/// 工作区搜索使用的逗号分隔 Include / Exclude Glob 过滤集合。
///
/// 约定：
/// - 多个模式以 `,` 分隔，自动去除首尾空白并统一分隔符为 `/`；
/// - 不含 `/` 的模式（如 `*.md`）匹配任意深度的文件名；含 `/` 的模式（如 `docs/**`）锚定于工作区根；
/// - 若 Include 非空，文件必须命中至少一条 Include 且不命中任何 Exclude 才会被检索。
#[derive(Clone, Debug, Default)]
pub struct PathFilterSet {
    includes: Option<RegexSet>,
    excludes: Option<RegexSet>,
    exclude_dirs: Option<RegexSet>,
}

impl PathFilterSet {
    /// 编译逗号分隔的 Include 与 Exclude Glob 字符串。
    pub fn compile(include_glob: &str, exclude_glob: &str) -> Result<Self, String> {
        let include_patterns: Vec<(String, String)> = split_glob_list(include_glob)
            .into_iter()
            .map(|raw| {
                let source = file_filter_regex_source(&raw);
                (raw, source)
            })
            .collect();
        let includes = compile_filter_regex_set(&include_patterns)?;

        let mut exclude_patterns = Vec::new();
        let mut exclude_dir_patterns = Vec::new();
        for raw in split_glob_list(exclude_glob) {
            let source = file_filter_regex_source(&raw);
            exclude_patterns.push((raw.clone(), source));
            if let Some(dir_source) = dir_prune_regex_source(&raw) {
                exclude_dir_patterns.push((raw, dir_source));
            }
        }
        let excludes = compile_filter_regex_set(&exclude_patterns)?;
        let exclude_dirs = compile_filter_regex_set(&exclude_dir_patterns)?;

        Ok(Self {
            includes,
            excludes,
            exclude_dirs,
        })
    }

    /// 返回是否配置了任意 Include 或 Exclude 规则。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.includes.is_none() && self.excludes.is_none()
    }

    /// 判断相对于工作区根的文件路径是否通过 Include / Exclude 过滤。
    #[must_use]
    pub fn matches_file(&self, root: &Path, path: &Path) -> bool {
        if self.is_empty() {
            return true;
        }
        let rel = relative_display(root, path);
        self.matches_relative_file(&rel)
    }

    /// 判断已转为正斜杠相对路径的文件是否通过 Include / Exclude 过滤。
    #[must_use]
    pub fn matches_relative_file(&self, rel_slash: &str) -> bool {
        let normalized: Cow<'_, str> = if rel_slash.contains('\\') {
            Cow::Owned(rel_slash.replace('\\', "/"))
        } else {
            Cow::Borrowed(rel_slash)
        };
        if let Some(includes) = self.includes.as_ref()
            && !includes.is_match(&normalized)
        {
            return false;
        }
        !self
            .excludes
            .as_ref()
            .is_some_and(|excludes| excludes.is_match(&normalized))
    }

    /// 判断目录子树是否被 Exclude 规则整棵排除，用于遍历期剪枝提速。
    #[must_use]
    pub fn is_dir_excluded(&self, root: &Path, dir: &Path) -> bool {
        let Some(exclude_dirs) = self.exclude_dirs.as_ref() else {
            return false;
        };
        let rel = relative_display(root, dir);
        !rel.is_empty() && exclude_dirs.is_match(&rel)
    }
}

fn compile_filter_regex_set(patterns: &[(String, String)]) -> Result<Option<RegexSet>, String> {
    if patterns.is_empty() {
        return Ok(None);
    }
    let sources: Vec<&str> = patterns.iter().map(|(_, src)| src.as_str()).collect();
    match RegexSetBuilder::new(&sources)
        .size_limit(FRAME_REGEX_SET_SIZE_LIMIT)
        .build()
    {
        Ok(set) => Ok(Some(set)),
        Err(set_err) => {
            // 定位具体非法 Glob，保留精确报错文案。
            for (original, source) in patterns {
                compile_glob_regex(source, original)?;
            }
            Err(format!("invalid glob filter set: {set_err}"))
        }
    }
}

fn split_glob_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(|part| {
            let slash = part.replace('\\', "/");
            slash
                .strip_prefix("./")
                .or_else(|| slash.strip_prefix('/'))
                .unwrap_or(&slash)
                .to_owned()
        })
        .filter(|part| !part.is_empty())
        .collect()
}

fn file_filter_regex_source(pattern: &str) -> String {
    let effective = if let Some(dir_prefix) = pattern.strip_suffix('/') {
        format!("{dir_prefix}/**")
    } else {
        pattern.to_owned()
    };
    if effective.contains('/') {
        format!("^{}$", glob_to_regex_body(&effective))
    } else {
        format!("^(?:.+/)?{}$", glob_to_regex_body(&effective))
    }
}

fn dir_prune_regex_source(pattern: &str) -> Option<String> {
    let prefix = pattern
        .strip_suffix("/**")
        .or_else(|| pattern.strip_suffix('/'))?;
    if prefix.is_empty() {
        return None;
    }
    let source = if prefix.contains('/') {
        format!("^{}$", glob_to_regex_body(prefix))
    } else {
        format!("^(?:.+/)?{}$", glob_to_regex_body(prefix))
    };
    Some(source)
}

fn compile_gitignore_frame(base_dir: &Path, content: &str) -> Option<GitIgnoreFrame> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut rules = Vec::new();
    let mut basename_items = Vec::new();
    let mut anchored_items = Vec::new();
    let mut has_dir_only = false;

    for raw_line in content.lines() {
        if rules.len() >= MAX_RULES_PER_FILE {
            break;
        }
        let line = trim_unescaped_trailing_spaces(raw_line.trim_end_matches('\r'));
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut pattern = line.as_str();
        let mut negated = false;
        if let Some(rest) = pattern.strip_prefix('!') {
            negated = true;
            pattern = rest;
        }
        if pattern.is_empty() {
            continue;
        }
        let mut dir_only = false;
        if let Some(rest) = pattern.strip_suffix('/') {
            dir_only = true;
            pattern = rest;
        }
        if pattern.is_empty() {
            continue;
        }
        let anchored = if let Some(rest) = pattern.strip_prefix('/') {
            pattern = rest;
            true
        } else {
            pattern.contains('/')
        };
        if pattern.is_empty() {
            continue;
        }
        let regex_source = format!("^{}$", glob_to_regex_body(pattern));
        let rule_idx = rules.len();
        rules.push(GitIgnoreRuleMeta { negated, dir_only });
        has_dir_only |= dir_only;
        if anchored {
            anchored_items.push((rule_idx, regex_source));
        } else {
            basename_items.push((rule_idx, regex_source));
        }
    }

    if rules.is_empty() {
        return None;
    }
    let basename_group = CompiledRuleGroup::compile(basename_items);
    let anchored_group = CompiledRuleGroup::compile(anchored_items);
    if basename_group.is_none() && anchored_group.is_none() {
        return None;
    }

    Some(GitIgnoreFrame {
        base_dir: normalize_workspace_path(base_dir),
        rules,
        has_dir_only,
        basename_group,
        anchored_group,
    })
}

fn trim_unescaped_trailing_spaces(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b' ' {
        let mut backslashes = 0usize;
        let mut idx = end - 1;
        while idx > 0 && bytes[idx - 1] == b'\\' {
            backslashes += 1;
            idx -= 1;
        }
        if backslashes % 2 == 1 {
            break;
        }
        end -= 1;
    }
    line[..end].to_owned()
}

fn compile_glob_regex(source: &str, original: &str) -> Result<Regex, String> {
    RegexBuilder::new(source)
        .size_limit(GLOB_REGEX_SIZE_LIMIT)
        .build()
        .map_err(|err| format!("invalid glob pattern '{original}': {err}"))
}

/// 将标准 Glob 语法（`**`、`*`、`?`、`[...]` 与 `\` 转义）转换为无锚点的 Regex 正文。
fn glob_to_regex_body(pattern: &str) -> String {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::with_capacity(pattern.len().saturating_mul(2));
    let mut i = 0usize;

    while i < chars.len() {
        match chars[i] {
            '\\' => {
                if i + 1 < chars.len() {
                    push_regex_escaped(&mut out, chars[i + 1]);
                    i += 2;
                } else {
                    out.push_str(r"\\");
                    i += 1;
                }
            }
            '*' => {
                if i + 1 < chars.len() && chars[i + 1] == '*' {
                    // 折叠连续多个 `*`
                    let mut next = i + 2;
                    while next < chars.len() && chars[next] == '*' {
                        next += 1;
                    }
                    if next < chars.len() && chars[next] == '/' {
                        out.push_str("(?:.+/)?");
                        i = next + 1;
                    } else {
                        out.push_str(".*");
                        i = next;
                    }
                } else {
                    out.push_str("[^/]*");
                    i += 1;
                }
            }
            '?' => {
                out.push_str("[^/]");
                i += 1;
            }
            '[' => {
                if let Some((class_regex, next_idx)) = parse_char_class(&chars, i) {
                    out.push_str(&class_regex);
                    i = next_idx;
                } else {
                    out.push_str(r"\[");
                    i += 1;
                }
            }
            ch => {
                push_regex_escaped(&mut out, ch);
                i += 1;
            }
        }
    }
    out
}

fn parse_char_class(chars: &[char], open_idx: usize) -> Option<(String, usize)> {
    let mut i = open_idx + 1;
    if i >= chars.len() {
        return None;
    }
    let mut out = String::from("[");
    if chars[i] == '!' || chars[i] == '^' {
        out.push('^');
        i += 1;
    }
    let start_body = i;
    while i < chars.len() {
        let ch = chars[i];
        if ch == ']' && i > start_body {
            out.push(']');
            return Some((out, i + 1));
        }
        if ch == '\\' && i + 1 < chars.len() {
            out.push('\\');
            out.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if ch == '[' {
            out.push_str(r"\[");
        } else {
            out.push(ch);
        }
        i += 1;
    }
    None
}

fn push_regex_escaped(out: &mut String, ch: char) {
    if matches!(
        ch,
        '.' | '+' | '*' | '?' | '^' | '$' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '\\'
    ) {
        out.push('\\');
    }
    out.push(ch);
}

#[cfg(test)]
#[path = "../../tests/unit/workspace_gitignore_regexset.rs"]
mod tests;
