// @author kongweiguang

//! 轻量纯 Rust `.gitignore` 规则栈与逗号分隔 Include/Exclude Glob 过滤器。
//!
//! 设计目标：
//! - 零新增第三方依赖，直接复用 `regex` 编译线性时间匹配的 Glob 规则，杜绝回溯放大；
//! - 支持嵌套 `.gitignore` 作用域、`#` 注释、`!` 取反、尾部 `/` 仅匹配目录、前导/中间 `/` 锚定，
//!   以及 `**`、`*`、`?`、`[...]` 字符类；
//! - 始终无条件忽略 `.git` 元数据目录，并对单个 `.gitignore` 文件体积与规则数设硬上限。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use regex::{Regex, RegexBuilder};

use super::paths::{
    normalize_workspace_path, relative_display, workspace_path_is_git_metadata_dir,
};

/// 单个 `.gitignore` 文件允许读取的最大体积（256 KiB），避免异常大文件拖慢遍历。
const MAX_GITIGNORE_BYTES: u64 = 256 * 1024;
/// 单个 `.gitignore` 文件最多解析的规则条数。
const MAX_RULES_PER_FILE: usize = 2048;
/// 单条 Glob 编译出的 Regex 体积上限。
const GLOB_REGEX_SIZE_LIMIT: usize = 256 * 1024;

#[derive(Clone, Debug)]
struct GitIgnoreRule {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    regex: Regex,
}

impl GitIgnoreRule {
    fn matches(&self, rel_slash: &str, basename: &str, is_dir: bool) -> bool {
        if self.dir_only && !is_dir {
            return false;
        }
        if self.anchored {
            self.regex.is_match(rel_slash)
        } else {
            self.regex.is_match(basename)
        }
    }
}

#[derive(Clone, Debug)]
struct GitIgnoreFrame {
    base_dir: PathBuf,
    rules: Vec<GitIgnoreRule>,
}

/// 随目录递归压栈/弹栈的 `.gitignore` 求值器。
///
/// 按外层到内层、规则从上到下的顺序求值，最后一条命中的规则决定最终结果；
/// 父目录一旦被忽略，其内部任何取反规则都不会重新放行（与 Git 行为一致）。
#[derive(Clone, Debug)]
pub struct GitIgnoreStack {
    root: PathBuf,
    /// 使用 `Arc` 共享规则帧，使 BFS 跨分支克隆规则栈时保持 O(depth) 指针拷贝而不复制 Regex。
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
        let rules = parse_gitignore_rules(&content);
        if rules.is_empty() {
            return false;
        }
        self.frames.push(Arc::new(GitIgnoreFrame {
            base_dir: normalize_workspace_path(dir),
            rules,
        }));
        true
    }

    /// 手动向规则栈压入一组针对 `base_dir` 的 `.gitignore` 文本规则（便于测试与无盘构造）。
    pub fn push_rules(&mut self, base_dir: &Path, content: &str) -> bool {
        let rules = parse_gitignore_rules(content);
        if rules.is_empty() {
            return false;
        }
        self.frames.push(Arc::new(GitIgnoreFrame {
            base_dir: normalize_workspace_path(base_dir),
            rules,
        }));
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
        let Ok(relative) = normalized.strip_prefix(&self.root) else {
            return false;
        };
        let components: Vec<_> = relative.components().collect();
        if components.is_empty() {
            return false;
        }
        let mut cursor = self.root.clone();
        for (idx, comp) in components.iter().enumerate() {
            cursor.push(comp.as_os_str());
            let current_is_dir = if idx + 1 < components.len() {
                true
            } else {
                is_dir
            };
            if self.is_entry_ignored(&cursor, current_is_dir) {
                return true;
            }
        }
        false
    }

    /// 在父目录已确认未被忽略的前提下，快速判定单个直接子项是否被忽略。
    #[must_use]
    pub fn is_entry_ignored(&self, path: &Path, is_dir: bool) -> bool {
        if workspace_path_is_git_metadata_dir(&self.root, path) {
            return true;
        }
        let Some(basename) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        if basename == ".git" {
            return true;
        }
        let mut ignored = false;
        for frame in &self.frames {
            let Some(rel_slash) = relative_slash_within(&frame.base_dir, path) else {
                continue;
            };
            if rel_slash.is_empty() {
                continue;
            }
            for rule in &frame.rules {
                if rule.matches(&rel_slash, basename, is_dir) {
                    ignored = !rule.negated;
                }
            }
        }
        ignored
    }
}

/// 计算 `path` 相对 `base_dir` 的正斜杠路径；Windows 下若盘符/大小写不一致则回退不区分大小写匹配。
fn relative_slash_within(base_dir: &Path, path: &Path) -> Option<String> {
    if let Ok(rel) = path.strip_prefix(base_dir) {
        return Some(rel.to_string_lossy().replace('\\', "/"));
    }
    #[cfg(windows)]
    {
        let base_str = base_dir.to_string_lossy().replace('\\', "/");
        let path_str = path.to_string_lossy().replace('\\', "/");
        let base_trimmed = base_str.trim_end_matches('/');
        if path_str.len() > base_trimmed.len()
            && path_str
                .as_bytes()
                .get(..base_trimmed.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(base_trimmed.as_bytes()))
            && path_str.as_bytes().get(base_trimmed.len()) == Some(&b'/')
        {
            return Some(path_str[base_trimmed.len() + 1..].to_owned());
        }
    }
    None
}

/// 工作区搜索使用的逗号分隔 Include / Exclude Glob 过滤集合。
///
/// 约定：
/// - 多个模式以 `,` 分隔，自动去除首尾空白并统一分隔符为 `/`；
/// - 不含 `/` 的模式（如 `*.md`）匹配任意深度的文件名；含 `/` 的模式（如 `docs/**`）锚定于工作区根；
/// - 若 Include 非空，文件必须命中至少一条 Include 且不命中任何 Exclude 才会被检索。
#[derive(Clone, Debug, Default)]
pub struct PathFilterSet {
    includes: Vec<Regex>,
    excludes: Vec<Regex>,
    exclude_dirs: Vec<Regex>,
}

impl PathFilterSet {
    /// 编译逗号分隔的 Include 与 Exclude Glob 字符串。
    pub fn compile(include_glob: &str, exclude_glob: &str) -> Result<Self, String> {
        let mut includes = Vec::new();
        for raw in split_glob_list(include_glob) {
            includes.push(compile_file_filter_glob(&raw)?);
        }
        let mut excludes = Vec::new();
        let mut exclude_dirs = Vec::new();
        for raw in split_glob_list(exclude_glob) {
            excludes.push(compile_file_filter_glob(&raw)?);
            if let Some(dir_re) = compile_dir_prune_glob(&raw)? {
                exclude_dirs.push(dir_re);
            }
        }
        Ok(Self {
            includes,
            excludes,
            exclude_dirs,
        })
    }

    /// 返回是否配置了任意 Include 或 Exclude 规则。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.includes.is_empty() && self.excludes.is_empty()
    }

    /// 判断相对于工作区根的文件路径是否通过 Include / Exclude 过滤。
    #[must_use]
    pub fn matches_file(&self, root: &Path, path: &Path) -> bool {
        let rel = relative_display(root, path);
        self.matches_relative_file(&rel)
    }

    /// 判断已转为正斜杠相对路径的文件是否通过 Include / Exclude 过滤。
    #[must_use]
    pub fn matches_relative_file(&self, rel_slash: &str) -> bool {
        let normalized = rel_slash.replace('\\', "/");
        if !self.includes.is_empty() && !self.includes.iter().any(|re| re.is_match(&normalized)) {
            return false;
        }
        !self.excludes.iter().any(|re| re.is_match(&normalized))
    }

    /// 判断目录子树是否被 Exclude 规则整棵排除，用于遍历期剪枝提速。
    #[must_use]
    pub fn is_dir_excluded(&self, root: &Path, dir: &Path) -> bool {
        if self.exclude_dirs.is_empty() {
            return false;
        }
        let rel = relative_display(root, dir);
        if rel.is_empty() {
            return false;
        }
        self.exclude_dirs.iter().any(|re| re.is_match(&rel))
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

fn compile_file_filter_glob(pattern: &str) -> Result<Regex, String> {
    let effective = if let Some(dir_prefix) = pattern.strip_suffix('/') {
        format!("{dir_prefix}/**")
    } else {
        pattern.to_owned()
    };
    let regex_source = if effective.contains('/') {
        format!("^{}$", glob_to_regex_body(&effective))
    } else {
        format!("^(?:.+/)?{}$", glob_to_regex_body(&effective))
    };
    compile_glob_regex(&regex_source, pattern)
}

fn compile_dir_prune_glob(pattern: &str) -> Result<Option<Regex>, String> {
    if let Some(prefix) = pattern
        .strip_suffix("/**")
        .or_else(|| pattern.strip_suffix('/'))
    {
        if prefix.is_empty() {
            return Ok(None);
        }
        let source = if prefix.contains('/') {
            format!("^{}$", glob_to_regex_body(prefix))
        } else {
            format!("^(?:.+/)?{}$", glob_to_regex_body(prefix))
        };
        return Ok(Some(compile_glob_regex(&source, pattern)?));
    }
    Ok(None)
}

fn parse_gitignore_rules(content: &str) -> Vec<GitIgnoreRule> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut rules = Vec::new();
    for raw_line in content.lines() {
        if rules.len() >= MAX_RULES_PER_FILE {
            break;
        }
        let line = trim_unescaped_trailing_spaces(raw_line.trim_end_matches('\r'));
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') {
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
        if let Ok(regex) = compile_glob_regex(&regex_source, pattern) {
            rules.push(GitIgnoreRule {
                negated,
                dir_only,
                anchored,
                regex,
            });
        }
    }
    rules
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
