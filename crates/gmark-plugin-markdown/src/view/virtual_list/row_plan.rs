// @author kongweiguang

use super::*;

impl MarkdownView {
    /// 返回当前折叠可见块与实体索引快照；树结构代次/折叠/块种类脏时才重建，
    /// 避免普通滚动与输入帧重复遍历整棵树并构造全量映射。
    pub(in super::super) fn cached_visible_render_cache(
        &mut self,
        cx: &gpui::App,
    ) -> Rc<VisibleRenderCache> {
        let generation = self.tree.structure_generation();
        if let Some((cached_generation, cache)) = self.visible_render_cache.as_ref()
            && *cached_generation == generation
            && !self.visible_render_cache_dirty
        {
            return Rc::clone(cache);
        }
        self.visible_render_cache_dirty = false;
        self.rendered_plan_dirty = true;
        self.visible_render_cache_rebuilds = self.visible_render_cache_rebuilds.saturating_add(1);
        let virtual_mode = self.tree.is_virtual();
        let blocks = self.visible_blocks_after_folds(cx);
        let logical_metas = if virtual_mode {
            Some(Rc::new(self.build_virtual_logical_metas(cx)))
        } else {
            None
        };
        let visible_order: Vec<u64> = if let Some(metas) = logical_metas.as_ref() {
            metas.iter().map(|meta| meta.id.entity_id).collect()
        } else {
            blocks
                .iter()
                .map(|visible| visible.entity.entity_id().as_u64())
                .collect()
        };
        let entities: HashMap<u64, Entity<Block>> = blocks
            .iter()
            .map(|visible| {
                let block = visible.entity.read(cx);
                let key = if virtual_mode {
                    virtual_row_key(block.record.id.as_u128())
                } else {
                    visible.entity.entity_id().as_u64()
                };
                (key, visible.entity.clone())
            })
            .collect();
        let logical_block_count = logical_metas
            .as_ref()
            .map_or(blocks.len(), |metas| metas.len());
        let cache = Rc::new(VisibleRenderCache {
            blocks,
            entities: Rc::new(entities),
            visible_order,
            logical_metas,
            logical_block_count,
        });
        self.visible_render_cache = Some((generation, Rc::clone(&cache)));
        cache
    }

    /// 从全量逻辑记录构建折叠过滤后的虚拟行计划元数据；只为标题/Callout 读取折叠键文本。
    pub(super) fn build_virtual_logical_metas(&mut self, cx: &gpui::App) -> Vec<RowBlockMeta> {
        use crate::blocks::CalloutVariant;
        use crate::view_state::{
            callout_view_key, heading_key_from_normalized, normalized_heading_title,
        };

        let raw = self.tree.virtual_visible_block_metas(None);
        let folding = crate::settings::MarkdownEditorSettings::code_folding(cx);
        let mut heading_counts: HashMap<(u8, String), usize> = HashMap::new();
        let mut callout_counts: HashMap<(String, String), usize> = HashMap::new();
        let mut hidden_heading_level: Option<u8> = None;
        let mut hidden_callout_anchors: HashSet<uuid::Uuid> = HashSet::new();
        let mut hidden_list_heading_anchors: HashSet<uuid::Uuid> = HashSet::new();
        let mut metas = Vec::with_capacity(raw.len());
        self.virtual_record_root_index.clear();
        for meta in raw {
            self.virtual_record_root_index
                .insert(meta.record_id.as_u128(), meta.root_index);
            let kind_tag = match &meta.kind {
                BlockKind::Paragraph => RowBlockKind::Paragraph,
                BlockKind::Heading { .. } | BlockKind::HeadingListItem { .. } => {
                    RowBlockKind::Heading
                }
                BlockKind::Callout(_) => RowBlockKind::Callout,
                BlockKind::FootnoteDefinition => RowBlockKind::Footnote,
                BlockKind::Table => RowBlockKind::Table,
                BlockKind::CodeBlock { .. } => RowBlockKind::Code,
                _ => RowBlockKind::Other,
            };
            let mut collapsed = false;
            let mut heading_level_for_fold = None;
            if let Some(level) = meta.kind.heading_level() {
                heading_level_for_fold = Some(level);
                let text = meta.fold_text.clone().unwrap_or_default();
                let normalized_title = normalized_heading_title(&text);
                let count = heading_counts
                    .entry((level, normalized_title.clone()))
                    .or_insert(0);
                let occurrence = *count;
                *count += 1;
                let key = heading_key_from_normalized(level, &normalized_title, occurrence);
                collapsed = self
                    .view_state
                    .collapsed_headings
                    .get(&key)
                    .copied()
                    .unwrap_or(false);
            } else if let BlockKind::Callout(variant) = &meta.kind {
                let text = meta.fold_text.clone().unwrap_or_default();
                let variant_key = variant.marker().to_owned();
                let count = callout_counts
                    .entry((variant_key.clone(), text.clone()))
                    .or_insert(0);
                let occurrence = *count;
                *count += 1;
                let key = callout_view_key(&[], &variant_key, &text, occurrence);
                collapsed = self
                    .view_state
                    .collapsed_callouts
                    .get(&key)
                    .copied()
                    .unwrap_or(false);
            }
            if folding {
                if let BlockKind::Heading { level } = &meta.kind {
                    if let Some(collapsed_level) = hidden_heading_level
                        && *level <= collapsed_level
                    {
                        hidden_heading_level = None;
                    }
                    if hidden_heading_level.is_some() {
                        continue;
                    }
                } else if hidden_heading_level.is_some() {
                    continue;
                }
                if let Some(anchor) = meta.callout_anchor
                    && hidden_callout_anchors.contains(&anchor)
                    && !meta.kind.is_callout()
                {
                    continue;
                }
                if meta.kind.is_callout() && collapsed {
                    hidden_callout_anchors.insert(meta.record_id);
                }
                if let Some(anchor) = meta.list_heading_anchor
                    && hidden_list_heading_anchors.contains(&anchor)
                {
                    if meta.kind.is_heading_list_item() {
                        hidden_list_heading_anchors.insert(meta.record_id);
                    }
                    continue;
                }
                if meta.kind.is_heading_list_item() && collapsed {
                    hidden_list_heading_anchors.insert(meta.record_id);
                }
            }
            let source_line = self
                .document
                .line_for_offset(meta.source_byte_start)
                .unwrap_or(meta.source_line);
            let callout_variant = match meta.callout_variant {
                Some(CalloutVariant::Note) => Some(0u8),
                Some(CalloutVariant::Tip) => Some(1),
                Some(CalloutVariant::Important) => Some(2),
                Some(CalloutVariant::Warning) => Some(3),
                Some(CalloutVariant::Caution) => Some(4),
                None => None,
            };
            metas.push(RowBlockMeta {
                id: RowBlockId::new(
                    meta.record_id.as_u128(),
                    virtual_row_key(meta.record_id.as_u128()),
                ),
                kind: kind_tag,
                is_root: meta.is_root,
                is_empty_paragraph: meta.is_empty_paragraph,
                is_source_blank: meta.is_source_blank,
                callout_anchor: meta.callout_anchor.map(|id| id.as_u128()),
                callout_variant,
                footnote_anchor: meta.footnote_anchor.map(|id| id.as_u128()),
                quote_group_anchor: meta.quote_group_anchor.map(|id| id.as_u128()),
                visible_quote_group_anchor: meta.visible_quote_group_anchor.map(|id| id.as_u128()),
                table_body_rows: meta.table_body_rows,
                code_line_count: meta.code_line_count,
                source_line,
            });
            if folding
                && matches!(&meta.kind, BlockKind::Heading { .. })
                && let Some(level) = heading_level_for_fold
                && collapsed
            {
                hidden_heading_level = Some(level);
            }
        }
        metas
    }

    /// 只有结构、折叠、预览状态、聚焦空段落或代码展开状态变化才重建行计划；普通光标/输入只重测所属行。
    pub(in super::super) fn virtual_plan_needs_rebuild(
        &self,
        focused: Option<RowBlockId>,
        expanded_code: Option<RowBlockId>,
        is_preview: bool,
        visible_block_count: usize,
    ) -> bool {
        let plan = self.rendered_virtual.plan();
        self.rendered_plan_dirty
            || plan.rows().is_empty()
            || plan.visible_block_count() != visible_block_count
            || plan.focused_block() != focused
            || plan.expanded_code() != expanded_code
            || plan.is_preview() != is_preview
    }

    /// 从当前折叠可见块收集轻量元数据；仅代码块会读取一次缓存行索引，不复制正文。
    /// 虚拟模式直接从逻辑元数据构建行计划，不读取实体树。
    pub(in super::super) fn build_virtual_row_plan_from_metas(
        &mut self,
        metas: &[RowBlockMeta],
        focused: Option<RowBlockId>,
        expanded_code: Option<RowBlockId>,
        is_preview: bool,
        cx: &mut gpui::App,
    ) -> VirtualRowPlan {
        let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
        let gap = RowGapConfig {
            block_gap: theme.markdown_style.layout.block_gap,
            callout_header_margin_bottom: theme.markdown_style.blocks.callout_header_margin_bottom,
            callout_body_gap: theme.markdown_style.blocks.callout_body_gap,
        };
        let plan = build_row_plan(
            metas,
            RowPlanOptions {
                is_preview,
                focused_block: focused,
                expanded_code,
            },
            gap,
        );
        self.rendered_plan_dirty = false;
        plan
    }

    pub(in super::super) fn build_virtual_row_plan(
        &mut self,
        visible: &[VisibleBlock],
        focused: Option<RowBlockId>,
        expanded_code: Option<RowBlockId>,
        is_preview: bool,
        cx: &mut gpui::App,
    ) -> VirtualRowPlan {
        let theme = cx.global::<gmark_ui::theme::ThemeManager>().current_arc();
        let gap = RowGapConfig {
            block_gap: theme.markdown_style.layout.block_gap,
            callout_header_margin_bottom: theme.markdown_style.blocks.callout_header_margin_bottom,
            callout_body_gap: theme.markdown_style.blocks.callout_body_gap,
        };
        let mut metas = Vec::with_capacity(visible.len());
        let root_source_starts = self.tree.cached_root_source_starts();
        for visible_block in visible {
            let entity = visible_block.entity.clone();
            let entity_id = entity.entity_id();
            let (
                kind,
                is_empty_paragraph,
                is_source_blank,
                callout_anchor,
                callout_variant,
                footnote_anchor,
                quote_group_anchor,
                visible_quote_group_anchor,
                table_body_rows,
                code_line_count,
                is_root,
            ) = entity.update(cx, |block, _cx| {
                let kind = block.kind();
                let is_empty_paragraph = kind == crate::blocks::BlockKind::Paragraph
                    && block.record.title.visible_text().is_empty();
                let table_body_rows = if kind == crate::blocks::BlockKind::Table {
                    block
                        .table_runtime
                        .as_ref()
                        .map(|runtime| runtime.rows.len())
                        .or_else(|| block.record.table.as_ref().map(|table| table.rows.len()))
                        .unwrap_or(0)
                } else {
                    0
                };
                let code_line_count = if kind.is_code_block() {
                    block.code_line_count()
                } else {
                    0
                };
                (
                    kind,
                    is_empty_paragraph,
                    block.record.is_source_blank(),
                    block.callout_anchor.map(|id| id.as_u128()),
                    block.callout_variant.map(callout_variant_tag),
                    block.footnote_anchor.map(|id| id.as_u128()),
                    block.quote_group_anchor.map(|id| id.as_u128()),
                    block.visible_quote_group_anchor.map(|id| id.as_u128()),
                    table_body_rows,
                    code_line_count,
                    block.record.parent.is_none(),
                )
            });
            let kind = match kind {
                crate::blocks::BlockKind::Paragraph => RowBlockKind::Paragraph,
                crate::blocks::BlockKind::Heading { .. }
                | crate::blocks::BlockKind::HeadingListItem { .. } => RowBlockKind::Heading,
                crate::blocks::BlockKind::Callout(_) => RowBlockKind::Callout,
                crate::blocks::BlockKind::FootnoteDefinition => RowBlockKind::Footnote,
                crate::blocks::BlockKind::Table => RowBlockKind::Table,
                crate::blocks::BlockKind::CodeBlock { .. } => RowBlockKind::Code,
                _ => RowBlockKind::Other,
            };
            let source_line = self
                .tree
                .root_index_for_entity(entity_id)
                .and_then(|root_index| root_source_starts.get(root_index).copied())
                .and_then(|byte| self.document.line_for_offset(byte as u64))
                .unwrap_or(0);
            metas.push(RowBlockMeta {
                id: RowBlockId::new(entity.read(cx).record.id.as_u128(), entity_id.as_u64()),
                kind,
                is_root,
                is_empty_paragraph,
                is_source_blank,
                callout_anchor,
                callout_variant,
                footnote_anchor,
                quote_group_anchor,
                visible_quote_group_anchor,
                table_body_rows,
                code_line_count,
                source_line,
            });
        }
        let plan = build_row_plan(
            &metas,
            RowPlanOptions {
                is_preview,
                focused_block: focused,
                expanded_code,
            },
            gap,
        );
        self.rendered_plan_dirty = false;
        plan
    }

    /// 将实际 GPUI 实体映射为当前计划内的稳定行块身份；虚拟模式使用稳定 UUID 键。
    pub(in super::super) fn row_block_id_for_entity(
        &self,
        entity: &Entity<Block>,
        cx: &gpui::App,
    ) -> RowBlockId {
        let record_id = entity.read(cx).record.id.as_u128();
        let entity_key = if self.tree.is_virtual() {
            virtual_row_key(record_id)
        } else {
            entity.entity_id().as_u64()
        };
        RowBlockId::new(record_id, entity_key)
    }

    /// 按行计划块身份解析当前已物化实体；虚拟模式按稳定 record_id 反查。
    pub(in super::super) fn rendered_entity_for_block_id(
        &self,
        id: RowBlockId,
    ) -> Option<Entity<Block>> {
        if self.tree.is_virtual() {
            self.tree
                .block_entity_by_record_id(uuid::Uuid::from_u128(id.record_id))
        } else {
            self.tree
                .block_entity_by_id(gpui::EntityId::from(id.entity_id))
        }
    }

    /// 当前聚焦实体在行计划里的行号；表格单元格映射到包含该视觉行的表格切片，保证视口外输入仍被列表保活。
    pub(in super::super) fn focused_virtual_row(
        &self,
        plan: &VirtualRowPlan,
        focused: Option<gpui::EntityId>,
        cx: &gpui::App,
    ) -> Option<(usize, u64)> {
        let focused = focused?;
        if let Some(binding) = self.table_cells.get(&focused) {
            let table = binding.table_block.clone();
            let record_id = table.read(cx).record.id.as_u128();
            let table_id = plan.block_id_for_record_id(record_id).unwrap_or_else(|| {
                let key = if self.tree.is_virtual() {
                    virtual_row_key(record_id)
                } else {
                    table.entity_id().as_u64()
                };
                RowBlockId::new(record_id, key)
            });
            if let Some(row) = plan.row_for_table_cell(table_id, binding.position.row) {
                return Some((row, focused.as_u64()));
            }
            if let Some(row) = plan.row_index_for_block(table_id) {
                return Some((row, focused.as_u64()));
            }
        }
        // 编辑态超长代码仍保持切片：聚焦行必须跟随全局光标/IME 所在硬行，
        // 让 ListState 只保活包含光标的切片，同时保持全局字节坐标不变。
        if let Some(block_entity) = self.tree.block_entity_by_id(focused) {
            let block = block_entity.read(cx);
            if block.kind().is_code_block() {
                let record_id = block.record.id.as_u128();
                let id = plan.block_id_for_record_id(record_id).unwrap_or_else(|| {
                    RowBlockId::new(
                        record_id,
                        if self.tree.is_virtual() {
                            virtual_row_key(record_id)
                        } else {
                            focused.as_u64()
                        },
                    )
                });
                let cursor = block.cursor_offset();
                let line = block.code_line_for_byte_offset(cursor);
                if let Some(row) = plan.row_for_code_line(id, line) {
                    return Some((row, focused.as_u64()));
                }
            }
            let record_id = block.record.id.as_u128();
            if let Some(plan_id) = plan.block_id_for_record_id(record_id)
                && let Some(row) = plan.row_index_for_block(plan_id)
            {
                return Some((row, focused.as_u64()));
            }
        }
        if !self.tree.is_virtual() {
            return plan
                .row_index_for_entity(focused.as_u64())
                .map(|row| (row, focused.as_u64()));
        }
        None
    }

    /// 只为聚焦行提供焦点句柄：ListState 需要它把视口外输入/组合输入实体继续渲染；
    /// 其余行保持 `None`，避免大文档每帧扫描全部焦点句柄。
    pub(in super::super) fn focused_virtual_row_handle(
        &self,
        plan: &VirtualRowPlan,
        row_index: usize,
        focused: Option<gpui::EntityId>,
        cx: &gpui::App,
    ) -> Option<FocusHandle> {
        if let Some(focused) = focused {
            if let Some(binding) = self.table_cells.get(&focused) {
                return Some(binding.cell.read(cx).focus_handle.clone());
            }
            if let Some(block) = self.tree.block_entity_by_id(focused) {
                return Some(block.read(cx).focus_handle.clone());
            }
            if let Some(row) = plan.rows().get(row_index) {
                let focused_record = self
                    .tree
                    .block_entity_by_id(focused)
                    .map(|block| block.read(cx).record.id.as_u128());
                for id in row.body.block_ids() {
                    if (id.entity_id == focused.as_u64() || focused_record == Some(id.record_id))
                        && let Some(block) = self.rendered_entity_for_block_id(id)
                    {
                        return Some(block.read(cx).focus_handle.clone());
                    }
                }
            }
        }
        plan.rows()
            .get(row_index)
            .and_then(|row| row.body.block_ids().into_iter().next())
            .and_then(|id| {
                self.rendered_entity_for_block_id(id)
                    .map(|block| block.read(cx).focus_handle.clone())
            })
    }

    /// 局部内容变化只重测所属行；表格单元格/资源完成回写时映射回所属表格 block 的
    /// 目标视觉行切片，避免每次输入或移动光标重测大型表格全部切片。
    pub fn remeasure_rendered_entity(&self, entity_id: gpui::EntityId, cx: &gpui::App) {
        let plan = self.rendered_virtual.plan();
        if let Some(binding) = self.table_cells.get(&entity_id) {
            let table = binding.table_block.read(cx);
            let record_id = table.record.id.as_u128();
            let table_id = plan.block_id_for_record_id(record_id).unwrap_or_else(|| {
                RowBlockId::new(
                    record_id,
                    if self.tree.is_virtual() {
                        virtual_row_key(record_id)
                    } else {
                        binding.table_block.entity_id().as_u64()
                    },
                )
            });
            if let Some(row) = plan.row_for_table_cell(table_id, binding.position.row) {
                self.rendered_virtual.remeasure_row(row);
            } else if let Some(row) = plan.row_index_for_block(table_id) {
                self.rendered_virtual.remeasure_row(row);
            }
            return;
        }
        if self.tree.is_virtual() {
            if let Some(block) = self.tree.block_entity_by_id(entity_id) {
                let record_id = block.read(cx).record.id.as_u128();
                if let Some(plan_id) = plan.block_id_for_record_id(record_id) {
                    for &row in plan.row_indices_for_block(plan_id) {
                        self.rendered_virtual.remeasure_row(row);
                    }
                }
            }
            return;
        }
        self.rendered_virtual.remeasure_entity(entity_id.as_u64());
    }

    /// 代码换行、字体/缩放等变化由排版缓存或设置入口调用，只重测目标块而不重建行计划。
    pub fn remeasure_rendered_block(&self, block_entity: gpui::EntityId) {
        if self.tree.is_virtual() {
            // 虚拟模式由 rendered_row_index_for_entity 走稳定 UUID 映射重测。
            if let Some(row) = self.rendered_row_index_for_entity(block_entity) {
                self.rendered_virtual.remeasure_row(row);
            }
            return;
        }
        self.rendered_virtual
            .remeasure_entity(block_entity.as_u64());
    }

    /// 字体、缩放或主题度量整体变化时一次性重测；宽度变化由 ListState 自身的宽度失效保护处理。
    pub fn remeasure_all_rendered_rows(&self) {
        self.rendered_virtual.remeasure_all();
    }

    /// 当前折叠后的可见根块 UUID；供资源调度、阅读锚点与会话恢复优先处理视口内容。
    pub fn visible_root_ids(&self) -> Vec<uuid::Uuid> {
        self.rendered_virtual
            .plan()
            .visible_root_ids()
            .iter()
            .copied()
            .map(uuid::Uuid::from_u128)
            .collect()
    }

    /// 最近一帧实际构建过元素的根块 UUID（含有限缓冲区）；用于资源优先级与诊断。
    pub fn rendered_viewport_root_ids(&self, cx: &gpui::App) -> Vec<uuid::Uuid> {
        let plan = self.rendered_virtual.plan();
        let mut roots = Vec::new();
        for row_index in self.rendered_virtual.rendered_row_indices() {
            let Some(row) = plan.rows().get(row_index) else {
                continue;
            };
            for id in row.body.block_ids() {
                let root_index = if self.tree.is_virtual() {
                    self.virtual_record_root_index.get(&id.record_id).copied()
                } else {
                    self.tree
                        .root_index_for_entity(gpui::EntityId::from(id.entity_id))
                };
                let Some(root_index) = root_index else {
                    continue;
                };
                let root = if self.tree.is_virtual() {
                    self.tree.virtual_materialized_root(root_index)
                } else {
                    self.tree.root_blocks().get(root_index).cloned()
                };
                if let Some(root) = root {
                    let record_id = root.read(cx).record.id;
                    if !roots.contains(&record_id) {
                        roots.push(record_id);
                    }
                    break;
                }
            }
        }
        roots
    }

    /// 定位稳定根块 UUID 的渲染行；视口外跳转/阅读恢复统一走该接口。
    pub fn rendered_root_row_index(&self, record_id: uuid::Uuid) -> Option<usize> {
        self.rendered_virtual.plan().rows().iter().position(|row| {
            row.body
                .block_ids()
                .iter()
                .any(|id| id.record_id == record_id.as_u128())
        })
    }

    /// 滚动到稳定根块；找不到时返回 `false` 并保留当前视口，不猜测源码行。
    pub fn scroll_to_rendered_root(&self, record_id: uuid::Uuid) -> bool {
        let Some(row) = self.rendered_root_row_index(record_id) else {
            return false;
        };
        self.rendered_virtual.scroll_to_row(row);
        true
    }

    /// 当前渲染列视图口边界，供阅读锚点与排版缓存复用真实 ListState 视口。
    pub(in super::super) fn reading_viewport_bounds(&self) -> Bounds<Pixels> {
        let bounds = self.rendered_virtual.viewport_bounds();
        if f32::from(bounds.size.width) > 1.0 && f32::from(bounds.size.height) > 1.0 {
            bounds
        } else {
            self.rendered_scroll_handle.bounds()
        }
    }

    pub(in super::super) fn reading_scroll_offset_y(&self) -> f32 {
        self.rendered_virtual.scroll_offset_y()
    }

    pub(in super::super) fn reading_max_scroll_y(&self) -> f32 {
        self.rendered_virtual.max_scroll_offset_y().max(0.0)
    }

    /// 程序化滚动只更新 ListState，立即回写兼容 ScrollHandle 并仅在偏移真实变化时
    /// 请求下一帧；无焦点的 Preview/TOC 跳转不会停在旧镜像，也不会因无效目标空转重绘。
    pub(in super::super) fn sync_rendered_scroll_after_programmatic_scroll(
        &mut self,
        cx: &mut gpui::Context<Self>,
    ) {
        let previous_mirror = f32::from(self.rendered_scroll_handle.offset().y);
        let actual_y = self.rendered_virtual.scroll_offset_y();
        self.rendered_virtual.note_internal_scroll(actual_y);
        self.rendered_scroll_handle
            .set_offset(gpui::point(px(0.0), px(actual_y)));
        if (actual_y - previous_mirror).abs() > 0.5 {
            cx.notify();
        }
    }

    /// 把阅读锚点计算的像素偏移同步回真实 ListState；旧 ScrollHandle 仅保留兼容偏移。
    pub(in super::super) fn set_reading_scroll_y(&mut self, target_y: f32) {
        let current = self.rendered_virtual.scroll_offset_y();
        self.rendered_virtual.scroll_by_px(current - target_y);
        self.rendered_virtual.note_internal_scroll(target_y);
        self.rendered_scroll_handle
            .set_offset(gpui::point(px(0.0), px(target_y)));
    }
}
