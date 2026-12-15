// @author kongweiguang

use super::*;

/// 为一条旧/新快照范围生成门控结果；跨行改动与围栏代码边界保守刷新依赖。
pub(super) fn analyze_edit_pair(
    old_snapshot: &DocumentSnapshot,
    new_snapshot: &DocumentSnapshot,
    old_range: Range<usize>,
    new_range: Range<usize>,
) -> Result<(EditDelta, bool, Option<HeadingTitleEdit>, bool, bool), DerivedFallback> {
    let old_text = read_snapshot_range(old_snapshot, old_range.clone())?;
    let new_text = read_snapshot_range(new_snapshot, new_range.clone())?;
    let old_newlines = old_text.bytes().filter(|byte| *byte == b'\n').count();
    let new_newlines = new_text.bytes().filter(|byte| *byte == b'\n').count();
    let line_delta = i64::try_from(new_newlines as i128 - old_newlines as i128)
        .map_err(|_| DerivedFallback::InvalidMutation)?;
    let byte_delta = i64::try_from(new_range.len() as i128 - old_range.len() as i128)
        .map_err(|_| DerivedFallback::InvalidMutation)?;
    let old_context = read_line_context(old_snapshot, old_range.clone())?;
    let new_context = read_line_context(new_snapshot, new_range.clone())?;
    let truncated = old_context.truncated || new_context.truncated;
    let references = truncated
        || line_touches_reference_syntax(&old_context.text)
        || line_touches_reference_syntax(&new_context.text);
    let old_line_count = old_context.text.split('\n').count();
    let new_line_count = new_context.text.split('\n').count();
    let line_shape_changed = line_delta != 0 || old_line_count != new_line_count;
    let fence_changed = old_context.text.split('\n').any(is_code_fence_line)
        || new_context.text.split('\n').any(is_code_fence_line);
    let indentation_changed = old_context
        .text
        .split('\n')
        .zip(new_context.text.split('\n'))
        .any(|(old, new)| leading_indent_bytes(old) != leading_indent_bytes(new));
    let (headings, heading_title, footnotes) =
        if truncated || line_shape_changed || fence_changed || indentation_changed {
            (true, None, true)
        } else {
            let mut headings = false;
            let mut heading_structural = false;
            let mut heading_title: Option<HeadingTitleEdit> = None;
            let mut footnotes = false;
            let mut old_lines = old_context.text.split('\n').peekable();
            let mut new_lines = new_context.text.split('\n').peekable();
            while let (Some(old_line), Some(new_line)) = (old_lines.next(), new_lines.next()) {
                let old_next = old_lines
                    .peek()
                    .copied()
                    .or(old_context.next_line.as_deref());
                let new_next = new_lines
                    .peek()
                    .copied()
                    .or(new_context.next_line.as_deref());
                let old_facts = line_dependency_facts(old_line, old_next);
                let new_facts = line_dependency_facts(new_line, new_next);
                if old_facts.headings != new_facts.headings {
                    headings = true;
                    if heading_structural || heading_title.is_some() {
                        heading_structural = true;
                        heading_title = None;
                    } else if let Some((level, title)) =
                        heading_title_change(&old_facts.headings, &new_facts.headings)
                    {
                        heading_title = Some(HeadingTitleEdit {
                            old_range: old_range.clone(),
                            level,
                            title,
                        });
                    } else {
                        heading_structural = true;
                        heading_title = None;
                    }
                }
                footnotes |= old_facts.footnote_definition != new_facts.footnote_definition
                    || old_facts.footnote_references != new_facts.footnote_references;
            }
            (
                headings,
                if heading_structural {
                    None
                } else {
                    heading_title
                },
                footnotes,
            )
        };
    Ok((
        EditDelta {
            old_range,
            byte_delta,
            line_delta,
        },
        headings,
        heading_title,
        footnotes,
        references,
    ))
}

/// 为一段旧/新快照范围生成保守 MutationAnalysis，供链式跨修订改动复用同一依赖门控。
pub(super) fn analyze_span(
    old_snapshot: &DocumentSnapshot,
    new_snapshot: &DocumentSnapshot,
    old_range: Range<usize>,
    new_range: Range<usize>,
) -> Result<MutationAnalysis, DerivedFallback> {
    let (edit, headings, heading_title, footnotes, references) =
        analyze_edit_pair(old_snapshot, new_snapshot, old_range, new_range)?;
    Ok(MutationAnalysis {
        edits: vec![edit],
        headings,
        heading_title,
        footnotes,
        references,
    })
}

/// 仅用正向 mutation 元数据的范围与替换长度，把新坐标锚点逆向映射回旧坐标；
/// 不依赖可选 inverse 字段，因此本地提交记录的轻量 mutation map 也可折叠。
pub(super) fn map_offset_through_mutation_inverse(
    mutation: &DocumentMutationMap,
    offset: u64,
    affinity: SourceAffinity,
) -> Result<u64, DerivedFallback> {
    let original = offset as i128;
    let mut delta: i128 = 0;
    for edit in mutation.edits() {
        let old_start = edit.range.start as i128;
        let old_end = edit.range.end as i128;
        let new_start = old_start + delta;
        let new_end = new_start + edit.replacement_len as i128;
        if original < new_start || (original == new_start && affinity == SourceAffinity::Before) {
            return u64::try_from(original - delta).map_err(|_| DerivedFallback::InvalidMutation);
        }
        if original > new_end || (original == new_end && affinity == SourceAffinity::After) {
            delta += edit.replacement_len as i128 - (old_end - old_start);
            continue;
        }
        let mapped = if affinity == SourceAffinity::Before {
            old_start
        } else {
            old_end
        };
        return u64::try_from(mapped).map_err(|_| DerivedFallback::InvalidMutation);
    }
    u64::try_from(original - delta).map_err(|_| DerivedFallback::InvalidMutation)
}

/// 将连续跨修订 mutation 链折叠为一次局部字符计数：所有编辑先经逆映射回到旧快照
/// 基线范围，再只读取扩展后的行段；缺逆映射、越界或预算不足时返回回退供后台校验。
pub(super) fn incremental_chain_update(
    old_snapshot: &DocumentSnapshot,
    new_snapshot: &DocumentSnapshot,
    old_count: usize,
    chain: &[DocumentMutationMap],
) -> Result<ChainDerivedUpdate, DerivedFallback> {
    if chain.is_empty() {
        return Err(DerivedFallback::InvalidMutation);
    }
    let old_len = old_snapshot.len();
    let new_len = new_snapshot.len();
    let mut current_len = old_len;
    let mut base_start = usize::MAX;
    let mut base_end = 0usize;
    let mut saw_edit = false;
    for (mutation_index, mutation) in chain.iter().enumerate() {
        let mut delta: i128 = 0;
        for edit in mutation.edits() {
            let start =
                usize::try_from(edit.range.start).map_err(|_| DerivedFallback::InvalidMutation)?;
            let end =
                usize::try_from(edit.range.end).map_err(|_| DerivedFallback::InvalidMutation)?;
            let replacement_len = usize::try_from(edit.replacement_len)
                .map_err(|_| DerivedFallback::InvalidMutation)?;
            if start > end || end > current_len {
                return Err(DerivedFallback::InvalidMutation);
            }
            delta += replacement_len as i128 - (end - start) as i128;
        }
        let next_len_i = current_len as i128 + delta;
        let next_len = usize::try_from(next_len_i).map_err(|_| DerivedFallback::InvalidMutation)?;
        let normalized = normalize_mutation(current_len, next_len, mutation)?;
        for edit in &normalized {
            let mut start = edit.old_range.start as u64;
            let mut end = edit.old_range.end as u64;
            for prior in (0..mutation_index).rev() {
                start = map_offset_through_mutation_inverse(
                    &chain[prior],
                    start,
                    SourceAffinity::Before,
                )?;
                end =
                    map_offset_through_mutation_inverse(&chain[prior], end, SourceAffinity::After)?;
            }
            let start = usize::try_from(start).map_err(|_| DerivedFallback::InvalidMutation)?;
            let end = usize::try_from(end).map_err(|_| DerivedFallback::InvalidMutation)?;
            if start > end || end > old_len {
                return Err(DerivedFallback::InvalidMutation);
            }
            base_start = base_start.min(start);
            base_end = base_end.max(end);
            saw_edit = true;
        }
        current_len = next_len;
    }
    if current_len != new_len {
        return Err(DerivedFallback::InvalidMutation);
    }
    if !saw_edit {
        return Ok(ChainDerivedUpdate {
            count: old_count,
            analysis: MutationAnalysis::default(),
        });
    }
    let left = if base_start == 0 {
        0
    } else {
        let window_start = base_start.saturating_sub(MAX_GRAPHEME_CONTEXT_BYTES);
        match window_last_newline(old_snapshot, window_start..base_start)? {
            Some(position) => position
                .checked_add(1)
                .ok_or(DerivedFallback::ContextTooLarge)?,
            None if window_start == 0 => 0,
            None => return Err(DerivedFallback::ContextTooLarge),
        }
    };
    let right = {
        let window_end = base_end
            .saturating_add(MAX_GRAPHEME_CONTEXT_BYTES)
            .min(old_len);
        match window_first_newline(old_snapshot, base_end..window_end)? {
            Some(position) => position
                .checked_add(1)
                .ok_or(DerivedFallback::ContextTooLarge)?,
            None if window_end == old_len => old_len,
            None => return Err(DerivedFallback::ContextTooLarge),
        }
    };
    let total_delta = new_len as i128 - old_len as i128;
    let new_right_i = (right as i128)
        .checked_add(total_delta)
        .ok_or(DerivedFallback::InvalidMutation)?;
    let new_right = usize::try_from(new_right_i).map_err(|_| DerivedFallback::InvalidMutation)?;
    if right.saturating_sub(left) > MAX_COUNT_SEGMENT_BYTES
        || new_right.saturating_sub(left) > MAX_COUNT_SEGMENT_BYTES
        || new_right < left
        || new_right > new_len
    {
        return Err(DerivedFallback::ContextTooLarge);
    }
    let old_segment = read_snapshot_range(old_snapshot, left..right)?;
    let new_segment = read_snapshot_range(new_snapshot, left..new_right)?;
    let old_segment_count = old_segment.graphemes(true).count();
    let new_segment_count = new_segment.graphemes(true).count();
    let count = old_count
        .checked_sub(old_segment_count)
        .and_then(|count| count.checked_add(new_segment_count))
        .ok_or(DerivedFallback::StaleContext)?;
    let analysis = analyze_span(old_snapshot, new_snapshot, left..right, left..new_right)?;
    Ok(ChainDerivedUpdate { count, analysis })
}

/// 根据 mutation 与新旧快照分析依赖触达，供大纲、脚注与引用缓存门控。
pub(crate) fn analyze_mutation(
    old_snapshot: &DocumentSnapshot,
    new_snapshot: &DocumentSnapshot,
    mutation: &DocumentMutationMap,
) -> Result<MutationAnalysis, DerivedFallback> {
    let old_len = old_snapshot.len();
    let new_len = new_snapshot.len();
    let normalized = normalize_mutation(old_len, new_len, mutation)?;
    let mut analysis = MutationAnalysis::default();
    let mut heading_title: Option<HeadingTitleEdit> = None;
    let mut heading_structural = false;
    for edit in &normalized {
        if edit.old_range.len() > MAX_COUNT_SEGMENT_BYTES
            || edit.replacement_len > MAX_COUNT_SEGMENT_BYTES
        {
            return Err(DerivedFallback::ContextTooLarge);
        }
        let new_range = edit.new_start..edit.new_start + edit.replacement_len;
        let (delta, headings, pair_heading_title, footnotes, references) = analyze_edit_pair(
            old_snapshot,
            new_snapshot,
            edit.old_range.clone(),
            new_range,
        )?;
        analysis.edits.push(delta);
        if headings {
            analysis.headings = true;
            if heading_structural || heading_title.is_some() || pair_heading_title.is_none() {
                heading_structural = true;
                heading_title = None;
            } else {
                heading_title = pair_heading_title;
            }
        }
        analysis.footnotes |= footnotes;
        analysis.references |= references;
    }
    // 多编辑批次需同时调整多个标题编号与范围时交回完整重建，避免引入二阶索引同步。
    if analysis.edits.len() != 1 {
        heading_title = None;
    }
    analysis.heading_title = if analysis.headings && !heading_structural {
        heading_title
    } else {
        None
    };
    Ok(analysis)
}

#[derive(Clone)]
pub(super) struct CachedOutlineEntry {
    pub(super) entity_id: EntityId,
    pub(super) record_id: u128,
    pub(super) id: String,
    pub(super) title: String,
    /// 与标题键相同的归一化分组文本；标题编辑时仅比较此字段，避免每键重新归一化。
    pub(super) normalized_title: String,
    pub(super) level: u8,
    pub(super) source_byte_start: usize,
    pub(super) source_byte_end: usize,
    pub(super) source_line: usize,
}

/// 大纲缓存用内部可变性支持 `outline_contribution(&self)` 真正按需构建；
/// 未请求时不扫描，首次读取后按修订缓存并在普通编辑时只做既有条目位移。
#[derive(Default)]
pub(super) struct OutlineCache {
    pub(super) entries: Vec<CachedOutlineEntry>,
    pub(super) revision: u64,
    pub(super) initialized: bool,
}

pub(crate) struct DerivedViewState {
    pub(super) revision: u64,
    pub(super) char_count: usize,
    pub(super) last_snapshot: Option<DocumentSnapshot>,
    pub(super) outline: RefCell<OutlineCache>,
    pub(super) footnote_due: bool,
    pub(super) spellcheck_checked: HashMap<EntityId, String>,
    pub(super) _char_count_task: Option<Task<()>>,
    pub(super) char_count_generation: u64,
    /// 按需构建大纲发生在 `&self` 的贡献读取中，单独累计后再并入公开指标。
    pub(super) lazy_outline_rebuilds: Cell<u64>,
    pub(in super::super) metrics: DerivedInfoMetrics,
}

impl DerivedViewState {
    /// 初始化派生缓存只捕获一次不可变快照；后续修订走共享 mutation 链，不建立第二份事件订阅。
    pub(in super::super) fn new(document: &super::super::SharedMarkdownDocument) -> Self {
        let snapshot = document.resident_snapshot();
        let (revision, char_count) = match snapshot.as_ref() {
            Some(snapshot) => (
                snapshot.revision().get(),
                count_characters(&snapshot.text()),
            ),
            None => (document.revision(), count_characters(&document.text())),
        };
        Self {
            revision,
            char_count,
            last_snapshot: snapshot,
            outline: RefCell::new(OutlineCache {
                entries: Vec::new(),
                revision: u64::MAX,
                initialized: false,
            }),
            footnote_due: false,
            spellcheck_checked: HashMap::new(),
            _char_count_task: None,
            char_count_generation: 0,
            lazy_outline_rebuilds: Cell::new(0),
            metrics: DerivedInfoMetrics::default(),
        }
    }

    /// 大纲仅在实际读取或标题语义变化时初始化；普通输入不再触发全量扫描。
    pub(super) fn outline_is_initialized(&self) -> bool {
        self.outline.borrow().initialized
    }

    /// 读取已缓存大纲修订时先确认缓存已构建，避免把默认 u64::MAX 当成有效修订。
    pub(super) fn outline_revision(&self) -> Option<u64> {
        let cache = self.outline.borrow();
        cache.initialized.then_some(cache.revision)
    }

    /// 已初始化大纲随同修订推进时只更新标记，不重新扫描。
    pub(super) fn set_outline_revision(&self, revision: u64) {
        let mut cache = self.outline.borrow_mut();
        if cache.initialized {
            cache.revision = revision;
        }
    }

    /// 写入完整重建/按需构建结果；初始化状态由缓存自身持有，供后续位移复用。
    pub(super) fn store_outline(&self, entries: Vec<CachedOutlineEntry>, revision: u64) {
        let mut cache = self.outline.borrow_mut();
        cache.entries = entries;
        cache.revision = revision;
        cache.initialized = true;
    }

    /// 结构变化重建大纲时按稳定块身份对照旧键，产出需要迁移折叠状态的标题键更新；
    /// 已移除标题的旧状态不主动迁移，避免新复用同键的标题继承到旧折叠选择。
    pub(super) fn replace_outline_with_key_migration(
        &self,
        entries: Vec<CachedOutlineEntry>,
        revision: u64,
    ) -> Vec<HeadingKeyUpdate> {
        let old_keys: HashMap<u128, String> = {
            let cache = self.outline.borrow();
            if cache.initialized {
                cache
                    .entries
                    .iter()
                    .map(|entry| (entry.record_id, entry.id.clone()))
                    .collect()
            } else {
                HashMap::new()
            }
        };
        let updates = entries
            .iter()
            .filter_map(|entry| {
                let old_key = old_keys.get(&entry.record_id)?;
                (old_key != &entry.id).then(|| HeadingKeyUpdate {
                    record_id: entry.record_id,
                    old_key: old_key.clone(),
                    new_key: entry.id.clone(),
                })
            })
            .collect();
        self.store_outline(entries, revision);
        updates
    }

    pub(in super::super) fn initial_character_count(&self) -> (u64, usize) {
        (self.revision, self.char_count)
    }

    pub(in super::super) fn request_footnote_refresh(&mut self) {
        self.footnote_due = true;
    }

    pub(in super::super) fn spellcheck_checked_text(&self, entity_id: EntityId) -> Option<&str> {
        self.spellcheck_checked.get(&entity_id).map(String::as_str)
    }

    pub(in super::super) fn record_spellcheck_text(&mut self, entity_id: EntityId, text: String) {
        self.spellcheck_checked.insert(entity_id, text);
    }

    pub(in super::super) fn forget_spellcheck_text(&mut self, entity_id: EntityId) {
        self.spellcheck_checked.remove(&entity_id);
    }

    pub(in super::super) fn clear_spellcheck_cache(&mut self) {
        self.spellcheck_checked.clear();
    }

    /// 移除已离开可见树的块缓存，避免反复编辑/删除造成无界增长。
    pub(in super::super) fn retain_spellcheck_entities(&mut self, visible: &[EntityId]) {
        self.spellcheck_checked
            .retain(|entity_id, _| visible.contains(entity_id));
    }

    /// 只在编辑完全位于标题行之前时平移缓存；标题行触达由分析结果直接触发重建。
    pub(super) fn apply_outline_shift(&mut self, analysis: &MutationAnalysis) -> bool {
        let mut shifted = 0usize;
        {
            let mut cache = self.outline.borrow_mut();
            if !cache.initialized {
                return false;
            }
            for entry in &mut cache.entries {
                let mut byte_delta = 0i128;
                let mut line_delta = 0i128;
                for edit in &analysis.edits {
                    if edit.old_range.end <= entry.source_byte_start {
                        byte_delta += edit.byte_delta as i128;
                        line_delta += edit.line_delta as i128;
                    } else if edit.old_range.start < entry.source_byte_end
                        && edit.old_range.end > entry.source_byte_start
                    {
                        return false;
                    }
                }
                let shift = |value: usize, delta: i128| -> Option<usize> {
                    usize::try_from(value as i128 + delta).ok()
                };
                let Some(start) = shift(entry.source_byte_start, byte_delta) else {
                    return false;
                };
                let Some(end) = shift(entry.source_byte_end, byte_delta) else {
                    return false;
                };
                let Some(line) = shift(entry.source_line, line_delta) else {
                    return false;
                };
                if start != entry.source_byte_start
                    || end != entry.source_byte_end
                    || line != entry.source_line
                {
                    shifted = shifted.saturating_add(1);
                }
                entry.source_byte_start = start;
                entry.source_byte_end = end;
                entry.source_line = line;
            }
        }
        self.metrics.outline_shift_updates += u64::from(shifted > 0);
        true
    }

    /// 标题纯文字变化时在原缓存项上更新标题/键并重算受影响重复标题编号；
    /// 只有单编辑、唯一命中且层级未变才原地成功，否则由调用方完整重建保证正确。
    pub(super) fn apply_outline_title_edit(
        &self,
        analysis: &MutationAnalysis,
        revision: u64,
        new_document_len: usize,
    ) -> Option<(Vec<HeadingKeyUpdate>, bool)> {
        use crate::view_state::{heading_key_from_normalized, normalized_heading_title};
        let edit = analysis.heading_title.as_ref()?;
        let delta = analysis.edits.first()?;
        if analysis.edits.len() != 1 || delta.line_delta != 0 {
            return None;
        }
        // 缓存条目范围属于旧快照；文末无换行插入点的 EOF 判定必须使用旧文档长度。
        let old_document_len =
            usize::try_from(new_document_len as i128 - delta.byte_delta as i128).ok()?;
        let mut cache = self.outline.borrow_mut();
        if !cache.initialized {
            return None;
        }
        let range = &delta.old_range;
        let mut matched = None;
        for (index, entry) in cache.entries.iter().enumerate() {
            if edit_range_overlaps_outline_entry(
                range,
                entry.source_byte_start,
                entry.source_byte_end,
                old_document_len,
            ) {
                if matched.is_some() {
                    return None;
                }
                matched = Some(index);
            }
        }
        let index = matched?;
        let old_level = cache.entries[index].level;
        let new_level = edit.level;
        if old_level != new_level {
            return None;
        }
        let old_normalized = cache.entries[index].normalized_title.clone();
        let new_title = edit.title.trim().to_owned();
        let new_normalized = normalized_heading_title(&new_title);
        let shift = |value: usize, delta: i64| -> Option<usize> {
            usize::try_from(value as i128 + delta as i128).ok()
        };
        for (entry_index, entry) in cache.entries.iter_mut().enumerate() {
            if entry_index == index {
                entry.source_byte_end = shift(entry.source_byte_end, delta.byte_delta)?;
            } else if entry_index > index {
                entry.source_byte_start = shift(entry.source_byte_start, delta.byte_delta)?;
                entry.source_byte_end = shift(entry.source_byte_end, delta.byte_delta)?;
                entry.source_line =
                    usize::try_from(entry.source_line as i128 + delta.line_delta as i128).ok()?;
            }
        }
        let shifted = delta.byte_delta != 0;
        let mut changed = Vec::new();
        if old_normalized != new_normalized {
            let mut old_count = 0usize;
            let mut new_count = 0usize;
            for entry in &cache.entries[..index] {
                if entry.level == old_level && entry.normalized_title == old_normalized {
                    old_count += 1;
                }
                if entry.level == new_level && entry.normalized_title == new_normalized {
                    new_count += 1;
                }
            }
            let new_id = heading_key_from_normalized(new_level, &new_normalized, new_count);
            let edited = &mut cache.entries[index];
            edited.title = new_title;
            edited.normalized_title = new_normalized.clone();
            let old_id = std::mem::replace(&mut edited.id, new_id.clone());
            if old_id != new_id {
                changed.push(HeadingKeyUpdate {
                    record_id: edited.record_id,
                    old_key: old_id,
                    new_key: new_id,
                });
            }
            new_count += 1;
            for entry in &mut cache.entries[index + 1..] {
                if entry.level == old_level && entry.normalized_title == old_normalized {
                    let id = heading_key_from_normalized(old_level, &old_normalized, old_count);
                    old_count += 1;
                    if entry.id != id {
                        let old_id = std::mem::replace(&mut entry.id, id.clone());
                        changed.push(HeadingKeyUpdate {
                            record_id: entry.record_id,
                            old_key: old_id,
                            new_key: id,
                        });
                    }
                } else if entry.level == new_level && entry.normalized_title == new_normalized {
                    let id = heading_key_from_normalized(new_level, &new_normalized, new_count);
                    new_count += 1;
                    if entry.id != id {
                        let old_id = std::mem::replace(&mut entry.id, id.clone());
                        changed.push(HeadingKeyUpdate {
                            record_id: entry.record_id,
                            old_key: old_id,
                            new_key: id,
                        });
                    }
                }
            }
        } else {
            // 仅大小写或空白变化时归一化键不变，只更新展示标题原文即可。
            cache.entries[index].title = new_title;
        }
        cache.revision = revision;
        Some((changed, shifted))
    }
}

/// 判断一次编辑范围是否命中缓存的标题源码行；空范围插入在行尾也命中该标题，
/// 覆盖文末无换行标题（插入点等于旧文档长度）而不误配上一行。
pub(super) fn edit_range_overlaps_outline_entry(
    edit_range: &Range<usize>,
    entry_start: usize,
    entry_end: usize,
    document_len: usize,
) -> bool {
    if edit_range.is_empty() {
        edit_range.start >= entry_start
            && (edit_range.start < entry_end
                || (edit_range.start == entry_end && edit_range.start == document_len))
    } else {
        edit_range.start < entry_end && edit_range.end > entry_start
    }
}
