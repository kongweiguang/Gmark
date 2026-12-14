// @author kongweiguang

//! 工作区文件/图片/相对目录与标题候选索引、排序及确认回写模型。
//!
//! 索引在构建阶段预计算相对路径、分类与拼音键，补全时只做有界候选扫描与打分；
//! 排序规则固定为“直接文本匹配优先于拼音/路径模糊匹配”，同分按相对路径或文档顺序稳定排序。

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};

use gmark_markdown::is_image_extension;

use super::heading::{HeadingReadError, MarkdownHeading, read_target_headings_bounded};
use super::path::{
    decode_link_destination_query, escape_link_anchor, paths_lexically_equal,
    relative_completion_destination, relative_workspace_path, resolve_relative_workspace_path,
    resolve_relative_workspace_path_literal, resolve_workspace_target_path,
    unescape_link_destination_query,
};
use super::pinyin::{PinyinSearchKey, pinyin_search_keys};
use super::{
    MAX_STANDARD_LINK_RESULTS, StandardLinkCandidate, StandardLinkCandidateKind,
    StandardLinkCompletionContext, StandardLinkCompletionKind, StandardLinkTrigger,
};

/// 工作区文件补全分类：用于 `[文字](` / `![](` 与标题目标分流。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceLinkFileClass {
    Markdown,
    Image,
    Other,
}

/// 确认补全后的单次正文范围替换；由视图在复核文档修订后作为最小编辑提交。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandardLinkCompletionEdit {
    pub range: Range<usize>,
    pub replacement: String,
}

#[derive(Clone, Debug)]
struct IndexedFile {
    path: PathBuf,
    relative_workspace_path: String,
    title: String,
    title_lower: String,
    relative_lower: String,
    class: WorkspaceLinkFileClass,
    disambiguate: bool,
    pinyin_keys: Vec<PinyinSearchKey>,
    path_pinyin_keys: Vec<PinyinSearchKey>,
}

struct ScoredCandidate {
    score: i64,
    tie_key: String,
    order: usize,
    candidate: StandardLinkCandidate,
}

/// 可复用工作区链接索引快照：构建后只读读取，避免每次输入重新扫描文件系统。
#[derive(Clone, Debug)]
pub struct WorkspaceLinkIndex {
    root: PathBuf,
    files: Vec<IndexedFile>,
    generation: u64,
}

impl WorkspaceLinkIndex {
    /// 从工作区扫描结果构建索引；工作区外或重复路径会被过滤，重复标题按全索引范围预先消歧。
    #[must_use]
    pub fn new(root: impl Into<PathBuf>, files: impl IntoIterator<Item = PathBuf>) -> Self {
        let root = root.into();
        let files = files.into_iter().collect::<Vec<_>>();
        let generation = Self::snapshot_generation(&root, &files);
        let mut entries = Vec::new();
        let mut seen_relative = HashSet::<String>::new();
        for path in files {
            let Some(relative) = relative_workspace_path(&root, &path) else {
                continue;
            };
            if relative.is_empty() || !seen_relative.insert(relative.clone()) {
                continue;
            }
            let title = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|stem| !stem.is_empty())
                .or_else(|| path.file_name().and_then(|name| name.to_str()))
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| relative.clone());
            let class = Self::classify_file(&path);
            entries.push(IndexedFile {
                path,
                relative_workspace_path: relative.clone(),
                title: title.clone(),
                title_lower: title.to_lowercase(),
                relative_lower: relative.to_lowercase(),
                class,
                disambiguate: false,
                pinyin_keys: pinyin_search_keys(&title),
                path_pinyin_keys: pinyin_search_keys(&relative),
            });
        }
        let mut title_counts = HashMap::<String, usize>::new();
        for entry in &entries {
            *title_counts.entry(entry.title_lower.clone()).or_insert(0) += 1;
        }
        for entry in &mut entries {
            entry.disambiguate = title_counts.get(&entry.title_lower).copied().unwrap_or(0) > 1;
        }
        entries.sort_by(|left, right| {
            left.relative_lower
                .cmp(&right.relative_lower)
                .then_with(|| {
                    left.relative_workspace_path
                        .cmp(&right.relative_workspace_path)
                })
        });
        Self {
            root,
            files: entries,
            generation,
        }
    }

    /// 返回由工作区快照确定的索引代次标识，确认前必须与现场快照重新计算的代次一致。
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// 计算工作区根与文件集合的稳定代次；文件顺序不影响结果，增删文件或换根会改变代次。
    #[must_use]
    pub fn snapshot_generation(root: &Path, files: &[PathBuf]) -> u64 {
        /// 以 FNV-1a 逐字节累计快照标识，避免额外哈希依赖并保持跨调用稳定。
        fn fnv_update(hash: &mut u64, bytes: &[u8]) {
            for byte in bytes {
                *hash ^= u64::from(*byte);
                *hash = hash.wrapping_mul(0x100000001b3);
            }
        }
        let mut hash = 0xcbf29ce484222325u64;
        fnv_update(&mut hash, root.to_string_lossy().as_bytes());
        let mut keys = files
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        keys.sort();
        for key in &keys {
            fnv_update(&mut hash, &[0]);
            fnv_update(&mut hash, key.as_bytes());
        }
        fnv_update(&mut hash, &(keys.len() as u64).to_le_bytes());
        hash
    }

    /// 返回索引覆盖的工作区根路径，供视图核对当前文档与访问边界。
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 返回实际纳入索引的唯一工作区文件数量，用于诊断与性能核对。
    #[must_use]
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// 按扩展名分类工作区文件；仅复用 Markdown 已支持的图片扩展名（含 SVG 图形资源）。
    #[must_use]
    pub fn classify_file(path: &Path) -> WorkspaceLinkFileClass {
        if is_markdown_completion_path(path) {
            WorkspaceLinkFileClass::Markdown
        } else if is_image_extension(path) {
            WorkspaceLinkFileClass::Image
        } else {
            WorkspaceLinkFileClass::Other
        }
    }

    /// 解析明确目标文档在工作区索引中的实际路径，供按需有界读取标题前做访问边界校验。
    #[must_use]
    pub fn resolve_target_document_path(
        &self,
        current_file: &Path,
        trigger: &StandardLinkTrigger,
    ) -> Option<PathBuf> {
        let StandardLinkCompletionKind::TargetDocumentHeading { target } = &trigger.kind else {
            return None;
        };
        if target.trim().is_empty() || relative_workspace_path(&self.root, current_file).is_none() {
            return None;
        }
        if let Some(resolved) = resolve_workspace_target_path(&self.root, current_file, target)
            && let Some(entry) = self
                .files
                .iter()
                .find(|entry| paths_lexically_equal(&entry.path, &resolved))
        {
            return Some(entry.path.clone());
        }
        // 与导航一致：解码后的路径不存在时回退用户输入的字面 `%` 路径。
        let literal = resolve_relative_workspace_path_literal(&self.root, current_file, target)?;
        self.files
            .iter()
            .find(|entry| paths_lexically_equal(&entry.path, &literal))
            .map(|entry| entry.path.clone())
    }

    /// 为明确目标文档触发器按需有界读取标题；非标题目标或工作区外目标返回 `Ok(None)`。
    pub fn read_target_headings_for_trigger(
        &self,
        current_file: &Path,
        trigger: &StandardLinkTrigger,
        max_bytes: usize,
    ) -> Result<Option<Vec<MarkdownHeading>>, HeadingReadError> {
        let Some(path) = self.resolve_target_document_path(current_file, trigger) else {
            return Ok(None);
        };
        read_target_headings_bounded(&path, max_bytes).map(Some)
    }

    /// 按触发器类型生成排序后的补全候选；不读取磁盘，标题数据由调用方从快照或页内索引传入。
    #[must_use]
    pub fn complete(
        &self,
        trigger: &StandardLinkTrigger,
        context: &StandardLinkCompletionContext<'_>,
    ) -> Vec<StandardLinkCandidate> {
        match &trigger.kind {
            StandardLinkCompletionKind::WorkspaceFile => {
                self.complete_files(trigger, context.current_file, false, None)
            }
            StandardLinkCompletionKind::ImageResource => self.complete_files(
                trigger,
                context.current_file,
                true,
                Some(WorkspaceLinkFileClass::Image),
            ),
            StandardLinkCompletionKind::RelativePath => {
                self.complete_relative(trigger, context.current_file)
            }
            StandardLinkCompletionKind::CurrentDocumentHeading => {
                self.complete_headings(trigger, context.current_headings, None)
            }
            StandardLinkCompletionKind::TargetDocumentHeading { target } => {
                if self
                    .resolve_target_document_path(context.current_file, trigger)
                    .is_none()
                {
                    return Vec::new();
                }
                self.complete_headings(trigger, context.target_headings, Some(target.as_str()))
            }
        }
    }

    /// 全工作区文件/图片候选：排除当前文档、按分类过滤并按查询变体打分排序后截断。
    fn complete_files(
        &self,
        trigger: &StandardLinkTrigger,
        current_file: &Path,
        image_mode: bool,
        required_class: Option<WorkspaceLinkFileClass>,
    ) -> Vec<StandardLinkCandidate> {
        let Some(current_relative) = relative_workspace_path(&self.root, current_file) else {
            return Vec::new();
        };
        let current_relative_lower = current_relative.to_lowercase();
        let queries = query_variants(&trigger.query);
        let mut scored = Vec::new();
        for (order, entry) in self.files.iter().enumerate() {
            if paths_lexically_equal(&entry.path, current_file)
                || entry.relative_lower == current_relative_lower
            {
                continue;
            }
            if required_class.is_some_and(|class| entry.class != class) {
                continue;
            }
            let Some(score) = file_match_score(&queries, entry) else {
                continue;
            };
            let Some(destination) = relative_completion_destination(current_file, &entry.path)
            else {
                continue;
            };
            let candidate = file_candidate(entry, destination, image_mode);
            scored.push(ScoredCandidate {
                score,
                tie_key: entry.relative_lower.clone(),
                order,
                candidate,
            });
        }
        finish_scored(scored)
    }

    /// 相对目录候选：只列当前/上级目录直接子文件，词法归一化后仍严格限制在工作区根内。
    fn complete_relative(
        &self,
        trigger: &StandardLinkTrigger,
        current_file: &Path,
    ) -> Vec<StandardLinkCandidate> {
        if relative_workspace_path(&self.root, current_file).is_none() {
            return Vec::new();
        }
        let raw_query = trigger.query.as_str();
        let Some(split_index) = raw_query.rfind(['/', '\\']) else {
            return Vec::new();
        };
        let dir_part = &raw_query[..=split_index];
        let file_part = &raw_query[split_index + 1..];
        let mut directories = Vec::new();
        if let Some(dir) = resolve_relative_workspace_path(&self.root, current_file, dir_part) {
            directories.push(dir);
        }
        if let Some(dir) =
            resolve_relative_workspace_path_literal(&self.root, current_file, dir_part)
            && directories
                .iter()
                .all(|existing| !paths_lexically_equal(existing, &dir))
        {
            directories.push(dir);
        }
        if directories.is_empty() {
            return Vec::new();
        }
        let queries = query_variants(file_part);
        let image_mode = trigger.is_image;
        let mut scored = Vec::new();
        for (order, entry) in self.files.iter().enumerate() {
            if paths_lexically_equal(&entry.path, current_file) {
                continue;
            }
            if image_mode && entry.class != WorkspaceLinkFileClass::Image {
                continue;
            }
            let Some(parent) = entry.path.parent() else {
                continue;
            };
            if !directories
                .iter()
                .any(|directory| paths_lexically_equal(directory, parent))
            {
                continue;
            }
            let Some(score) = file_match_score(&queries, entry) else {
                continue;
            };
            let Some(destination) = relative_completion_destination(current_file, &entry.path)
            else {
                continue;
            };
            let candidate = file_candidate(entry, destination, image_mode);
            scored.push(ScoredCandidate {
                score,
                tie_key: entry.relative_lower.clone(),
                order,
                candidate,
            });
        }
        finish_scored(scored)
    }

    /// 标题候选：保持文档顺序作为同分稳定键，按重复标题标注 `#anchor` 消歧。
    fn complete_headings(
        &self,
        trigger: &StandardLinkTrigger,
        headings: &[MarkdownHeading],
        target: Option<&str>,
    ) -> Vec<StandardLinkCandidate> {
        let queries = query_variants(&trigger.query);
        let mut title_counts = HashMap::<String, usize>::new();
        for heading in headings {
            *title_counts
                .entry(heading.title.to_lowercase())
                .or_insert(0) += 1;
        }
        let mut scored = Vec::new();
        for (order, heading) in headings.iter().enumerate() {
            let Some(score) = heading_match_score(&queries, heading) else {
                continue;
            };
            let escaped_anchor = escape_link_anchor(&heading.anchor);
            let duplicate = title_counts
                .get(&heading.title.to_lowercase())
                .copied()
                .unwrap_or(0)
                > 1;
            let detail = duplicate.then(|| format!("#{}", heading.anchor));
            let destination = match target {
                Some(target) => format!("{target}#{escaped_anchor}"),
                None => format!("#{escaped_anchor}"),
            };
            let candidate = StandardLinkCandidate {
                kind: StandardLinkCandidateKind::Heading,
                title: heading.title.clone(),
                detail,
                disambiguate: duplicate,
                path: None,
                relative_workspace_path: None,
                anchor: Some(heading.anchor.clone()),
                heading_level: Some(heading.level),
                insert_text: escaped_anchor,
                destination,
            };
            scored.push(ScoredCandidate {
                score,
                tie_key: String::new(),
                order,
                candidate,
            });
        }
        finish_scored(scored)
    }
}

/// 将补全候选应用到触发文本：只替换触发范围，必要时消费已有右括号并保证结果只有一个右括号。
#[must_use]
pub fn apply_standard_link_completion(
    text: &str,
    trigger: &StandardLinkTrigger,
    candidate: &StandardLinkCandidate,
) -> Option<StandardLinkCompletionEdit> {
    if !trigger.revalidate(text) {
        return None;
    }
    let mut range = trigger.replace_range.clone();
    let has_existing_closing = text
        .get(trigger.destination_range.end..)
        .is_some_and(|rest| rest.starts_with(')'));
    if has_existing_closing {
        range.end = range.end.checked_add(1)?;
    }
    let mut replacement = candidate.insert_text.clone();
    replacement.push(')');
    Some(StandardLinkCompletionEdit { range, replacement })
}

/// 组装文件候选：目标路径已编码，重名文件附带工作区相对路径用于消歧展示。
fn file_candidate(
    entry: &IndexedFile,
    destination: String,
    image_mode: bool,
) -> StandardLinkCandidate {
    let kind = if image_mode && entry.class == WorkspaceLinkFileClass::Image {
        StandardLinkCandidateKind::Image
    } else {
        StandardLinkCandidateKind::File
    };
    let detail = entry
        .disambiguate
        .then(|| entry.relative_workspace_path.clone());
    StandardLinkCandidate {
        kind,
        title: entry.title.clone(),
        detail,
        disambiguate: entry.disambiguate,
        path: Some(entry.path.clone()),
        relative_workspace_path: Some(entry.relative_workspace_path.clone()),
        anchor: None,
        heading_level: None,
        insert_text: destination.clone(),
        destination,
    }
}

/// 排序并截断候选，稳定处理同分情况：文件按相对路径字典序，标题按文档顺序。
fn finish_scored(mut scored: Vec<ScoredCandidate>) -> Vec<StandardLinkCandidate> {
    scored.sort_by(|left, right| {
        right
            .score
            .cmp(&left.score)
            .then_with(|| left.tie_key.cmp(&right.tie_key))
            .then_with(|| left.order.cmp(&right.order))
    });
    scored.truncate(MAX_STANDARD_LINK_RESULTS);
    scored.into_iter().map(|item| item.candidate).collect()
}

/// 生成查询变体：优先使用与导航一致的解码查询，其次保留字面 `%` 查询回退。
fn query_variants(raw: &str) -> Vec<String> {
    let decoded = decode_link_destination_query(raw);
    let literal = unescape_link_destination_query(raw);
    if decoded == literal {
        vec![decoded]
    } else {
        vec![decoded, literal]
    }
}

/// 对工作区文件条目打分，合并标题、相对路径、全拼/首字母与路径拼音的各匹配带。
fn file_match_score(queries: &[String], entry: &IndexedFile) -> Option<i64> {
    if queries.iter().any(|query| query.trim().is_empty()) {
        return Some(0);
    }
    let mut best: Option<i64> = None;
    for (variant_index, raw_query) in queries.iter().enumerate() {
        let query = raw_query.trim().to_lowercase();
        if query.is_empty() {
            return Some(0);
        }
        let mut score: Option<i64> = None;
        merge_score(
            &mut score,
            text_match_score(&entry.title_lower, &query, 100_000, 92_000, 84_000, 64_000),
        );
        merge_score(
            &mut score,
            text_match_score(
                &entry.relative_lower,
                &query,
                96_000,
                88_000,
                70_000,
                40_000,
            ),
        );
        if query.chars().all(|ch| ch.is_ascii_alphanumeric()) {
            for key in &entry.pinyin_keys {
                merge_score(
                    &mut score,
                    text_match_score(&key.full, &query, 78_000, 72_000, 66_000, 48_000),
                );
                merge_score(
                    &mut score,
                    text_match_score(&key.initials, &query, 68_000, 60_000, 55_000, 38_000),
                );
            }
            for key in &entry.path_pinyin_keys {
                merge_score(
                    &mut score,
                    text_match_score(&key.full, &query, 35_000, 30_000, 25_000, 18_000),
                );
                merge_score(
                    &mut score,
                    text_match_score(&key.initials, &query, 30_000, 26_000, 22_000, 15_000),
                );
            }
        }
        if let Some(mut variant_score) = score {
            if variant_index > 0 {
                variant_score -= 1;
            }
            best = Some(best.map_or(variant_score, |current| current.max(variant_score)));
        }
    }
    best
}

/// 对标题候选打分：标题、锚点与实际 slug 都参与匹配，中文/拼音/重复标题查询均可命中。
fn heading_match_score(queries: &[String], heading: &MarkdownHeading) -> Option<i64> {
    if queries.iter().any(|query| query.trim().is_empty()) {
        return Some(0);
    }
    let title_lower = heading.title.to_lowercase();
    let anchor_lower = heading.anchor.to_lowercase();
    let pinyin_keys = pinyin_search_keys(&heading.title);
    let mut best: Option<i64> = None;
    for (variant_index, raw_query) in queries.iter().enumerate() {
        let query = raw_query.trim().to_lowercase();
        if query.is_empty() {
            return Some(0);
        }
        let mut score: Option<i64> = None;
        merge_score(
            &mut score,
            text_match_score(&title_lower, &query, 100_000, 92_000, 84_000, 64_000),
        );
        merge_score(
            &mut score,
            text_match_score(&anchor_lower, &query, 99_000, 94_000, 86_000, 60_000),
        );
        if query.chars().all(|ch| ch.is_ascii_alphanumeric()) {
            for key in &pinyin_keys {
                merge_score(
                    &mut score,
                    text_match_score(&key.full, &query, 78_000, 72_000, 66_000, 48_000),
                );
                merge_score(
                    &mut score,
                    text_match_score(&key.initials, &query, 68_000, 60_000, 55_000, 38_000),
                );
            }
        }
        if let Some(mut variant_score) = score {
            if variant_index > 0 {
                variant_score -= 1;
            }
            best = Some(best.map_or(variant_score, |current| current.max(variant_score)));
        }
    }
    best
}

/// 将单项分数并入最大值；所有匹配项都未命中时保持 `None`。
fn merge_score(best: &mut Option<i64>, candidate: Option<i64>) {
    if let Some(value) = candidate {
        *best = Some(best.map_or(value, |current| current.max(value)));
    }
}

/// 计算精确/前缀/子串/子序列四档分数，并以被匹配文本长度和命中位置做稳定惩罚。
fn text_match_score(
    haystack: &str,
    query: &str,
    exact: i64,
    prefix: i64,
    contains: i64,
    subsequence: i64,
) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let char_len = haystack.chars().count() as i64;
    if haystack == query {
        return Some(exact - char_len);
    }
    if haystack.starts_with(query) {
        return Some(prefix - char_len);
    }
    if let Some(position) = haystack.find(query) {
        let prefix_chars = haystack[..position].chars().count() as i64;
        return Some(contains - prefix_chars * 4 - char_len);
    }
    fuzzy_subsequence(haystack, query).map(|score| subsequence + score.min(2_500) - char_len * 2)
}

/// 大小写已归一化后的子序列打分：连续命中与开头命中加分，末尾惩罚长文本。
fn fuzzy_subsequence(haystack: &str, query: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }
    let mut wanted = query.chars();
    let mut current = wanted.next()?;
    let mut score = 0i64;
    let mut previous: Option<usize> = None;
    for (index, ch) in haystack.chars().enumerate() {
        if ch != current {
            continue;
        }
        score += 100;
        if previous == Some(index.saturating_sub(1)) {
            score += 60;
        }
        if index == 0 {
            score += 30;
        }
        previous = Some(index);
        if let Some(next) = wanted.next() {
            current = next;
        } else {
            return Some(score - (index as i64) * 2);
        }
    }
    None
}

/// 仅按文件名扩展名识别 Markdown 文档，避免把图片或附件误判为可读取标题的目标。
fn is_markdown_completion_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
        })
}
