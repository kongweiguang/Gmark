// @author kongweiguang

use std::collections::HashMap;

use gpui::App;

use crate::blocks::BlockKind;
use crate::markdown::table::TableData;
use crate::projection::{PreparedBlockNode, PreparedProjection};
use crate::tree::{DocumentTree, VisibleBlock};
use crate::view_state::{canonical_table_header_signature, table_view_key};

use super::super::projection_runtime::{
    CachedVirtualTableIndex, ProjectionRuntime, VirtualTableIndexEntry,
};
pub(in crate::view) struct TablePresentationKey {
    pub(super) key: String,
    pub(super) column_count: usize,
}

/// 读取表格当前可见文本表头，统一投影计数与展示键的输入。
fn table_header_cells(table: Option<&TableData>) -> Vec<String> {
    table
        .map(|table| {
            table
                .header
                .iter()
                .map(|cell| cell.visible_text().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// 按实际表头生成键并计数；序号分组与 `table_view_key` 的可见文本输入保持一致。
fn push_table_presentation_key(
    record_id: uuid::Uuid,
    table: Option<&TableData>,
    counts: &mut HashMap<String, usize>,
    keys: &mut HashMap<uuid::Uuid, TablePresentationKey>,
) {
    let header_cells = table_header_cells(table);
    let header_refs: Vec<&str> = header_cells.iter().map(String::as_str).collect();
    let header_sig = canonical_table_header_signature(&header_refs);
    let occurrence = counts.entry(header_sig).or_insert(0);
    let ordinal = *occurrence;
    *occurrence += 1;
    keys.insert(
        record_id,
        TablePresentationKey {
            key: table_view_key(&[], &header_refs, ordinal),
            column_count: header_cells.len(),
        },
    );
}

/// 按当前可见块生成非虚拟表格展示键，键序号按归一化表头签名分别累计。
pub(in crate::view) fn visible_table_presentation_keys(
    visible: &[VisibleBlock],
    cx: &App,
) -> HashMap<uuid::Uuid, TablePresentationKey> {
    let mut counts = HashMap::new();
    let mut keys = HashMap::new();
    for item in visible {
        let block = item.entity.read(cx);
        if block.kind() == BlockKind::Table {
            push_table_presentation_key(
                block.record.id,
                block.record.table.as_ref(),
                &mut counts,
                &mut keys,
            );
        }
    }
    keys
}

/// 递归按投影 DFS 顺序缓存逻辑表格，含当前虚拟窗口外的表。
fn collect_prepared_virtual_table_index_entries(
    node: &PreparedBlockNode,
    record_id: uuid::Uuid,
    root_ordinal: usize,
    entries: &mut Vec<VirtualTableIndexEntry>,
) {
    let root_kind = node.record.kind.clone();
    collect_prepared_virtual_table_index_entries_for_root(
        node,
        record_id,
        root_ordinal,
        &root_kind,
        entries,
    );
}

/// 递归收集表格时保留所属顶层根块类型，供投影替换校验身份迁移。
fn collect_prepared_virtual_table_index_entries_for_root(
    node: &PreparedBlockNode,
    record_id: uuid::Uuid,
    root_ordinal: usize,
    root_kind: &BlockKind,
    entries: &mut Vec<VirtualTableIndexEntry>,
) {
    if node.record.kind == BlockKind::Table {
        let header_cells = table_header_cells(node.record.table.as_ref());
        let header_refs: Vec<&str> = header_cells.iter().map(String::as_str).collect();
        let canonical_header_sig = canonical_table_header_signature(&header_refs);
        entries.push(VirtualTableIndexEntry {
            record_id,
            root_ordinal,
            root_kind: root_kind.clone(),
            header_cells,
            canonical_header_sig,
        });
    }
    for (index, child) in node.children.iter().enumerate() {
        let child_id = crate::tree::derived_child_block_id(record_id, index);
        collect_prepared_virtual_table_index_entries_for_root(
            child,
            child_id,
            root_ordinal,
            root_kind,
            entries,
        );
    }
}

/// 虚拟树按新投影的完整表格索引迁移兼容键，并按稳定身份更新已物化表头。
pub(in crate::view) fn virtual_table_presentation_keys(
    tree: &DocumentTree,
    projection: &PreparedProjection,
    visible: &[VisibleBlock],
    runtime: &mut ProjectionRuntime,
    table_key_migrations: &mut Vec<(String, String)>,
    cx: &App,
) -> (HashMap<uuid::Uuid, TablePresentationKey>, bool) {
    let projection_revision = projection.revision().get();
    let index_was_current = runtime
        .virtual_table_index
        .as_ref()
        .is_some_and(|index| index.projection_revision == projection_revision);
    if !index_was_current {
        let previous_index = runtime.virtual_table_index.take();
        let previous_keys = runtime
            .previous_virtual_table_keys
            .take()
            .or_else(|| previous_index.map(|index| index.resolved_keys));
        let mut entries = Vec::new();
        for ordinal in 0..projection.root_count() {
            let Some(root_ref) = projection.root_ref(ordinal) else {
                continue;
            };
            let fallback = root_ref
                .node
                .is_none()
                .then(|| projection.root_node(ordinal))
                .flatten();
            let Some(node) = root_ref.node.or(fallback.as_ref()) else {
                continue;
            };
            let record_id = tree
                .live_root_bindings()
                .get(ordinal)
                .map(|binding| uuid::Uuid::from_u128(binding.block_id))
                .or_else(|| {
                    tree.virtual_materialized_root(ordinal)
                        .map(|entity| entity.read(cx).record.id)
                })
                .unwrap_or(node.record.id);
            collect_prepared_virtual_table_index_entries(node, record_id, ordinal, &mut entries);
        }
        let index = CachedVirtualTableIndex::new(projection_revision, entries);
        if let Some(previous_keys) = previous_keys {
            for (record_id, (new_key, new_column_count)) in &index.resolved_keys {
                let Some((old_key, old_column_count)) = previous_keys.get(record_id) else {
                    continue;
                };
                if old_key != new_key && old_column_count == new_column_count {
                    table_key_migrations.push((old_key.clone(), new_key.clone()));
                }
            }
        }
        runtime.virtual_table_index = Some(index);
    }

    let visible_headers = visible
        .iter()
        .filter_map(|item| {
            let block = item.entity.read(cx);
            (block.kind() == BlockKind::Table).then(|| {
                (
                    block.record.id,
                    table_header_cells(block.record.table.as_ref()),
                )
            })
        })
        .collect::<Vec<_>>();
    let Some(index) = runtime.virtual_table_index.as_mut() else {
        return (HashMap::new(), index_was_current);
    };
    for (record_id, header_cells) in &visible_headers {
        if index.header_cells_differ(*record_id, header_cells) {
            table_key_migrations.extend(
                index.update_table_header_and_collect_migrations(*record_id, header_cells.clone()),
            );
        }
    }

    let keys = visible_headers
        .into_iter()
        .filter_map(|(record_id, _)| {
            index
                .resolved_keys
                .get(&record_id)
                .map(|(key, column_count)| {
                    (
                        record_id,
                        TablePresentationKey {
                            key: key.clone(),
                            column_count: *column_count,
                        },
                    )
                })
        })
        .collect();
    (keys, index_was_current)
}
