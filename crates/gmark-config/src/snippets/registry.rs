// @author kongweiguang

//! 声明式片段包注册表：负责目录重载、作用域查询与导入导出编排。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};

use super::io::{self, LoadedSnippetPack};
use super::types::{
    SnippetEntry, SnippetLoadDiagnostic, SnippetPack, SnippetPackSummary, SnippetReloadReport,
    SnippetScope,
};
use crate::pack_id::validate_pack_id;

/// 纯域内存片段注册表。
#[derive(Clone, Debug, Default)]
pub struct SnippetRegistry {
    packs: BTreeMap<String, LoadedSnippetPack>,
    entries: Vec<SnippetEntry>,
    diagnostics: Vec<SnippetLoadDiagnostic>,
}

impl SnippetRegistry {
    /// 创建空片段注册表。
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 从目录全量重载片段包。
    ///
    /// 目录读取成功（含目录不存在）时执行真正全量替换；若发生其他目录级 IO 错误，
    /// 保留上一次有效加载的包与条目，仅更新诊断信息。
    pub fn reload_from_dir(&mut self, dir: &Path) -> SnippetReloadReport {
        let outcome = io::load_dir(dir);
        if outcome.dir_error {
            self.diagnostics = outcome.diagnostics;
            return SnippetReloadReport {
                loaded_packs: self.packs.len(),
                loaded_snippets: self.entries.len(),
                diagnostics: self.diagnostics.clone(),
                preserved_previous: true,
            };
        }

        self.packs = outcome.packs;
        self.entries = flatten_entries(&self.packs);
        self.diagnostics = outcome.diagnostics;
        SnippetReloadReport {
            loaded_packs: self.packs.len(),
            loaded_snippets: self.entries.len(),
            diagnostics: self.diagnostics.clone(),
            preserved_previous: false,
        }
    }

    /// 按作用域与可选源码语言筛选片段条目（保持确定性排序）。
    #[must_use]
    pub fn entries_for_scope(
        &self,
        scope: SnippetScope,
        language: Option<&str>,
    ) -> Vec<SnippetEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.matches_scope(scope, language))
            .cloned()
            .collect()
    }

    /// 通过完整限定 ID（`<pack_id>/<spec_id>`）查询片段条目；
    /// 对不含 `/` 的历史 `<pack_id>.<spec_id>` 仅在全局无歧义时回退匹配。
    #[must_use]
    pub fn get(&self, qualified_id: &str) -> Option<SnippetEntry> {
        self.find_by_qualified_id(qualified_id)
    }

    /// 按无冲突 `<pack_id>/<spec_id>` 精确匹配片段条目，并在零歧义时兼容旧 `<pack_id>.<spec_id>`。
    #[must_use]
    pub fn find_by_qualified_id(&self, qualified_id: &str) -> Option<SnippetEntry> {
        if let Some(exact) = self
            .entries
            .iter()
            .find(|entry| entry.qualified_id == qualified_id)
        {
            return Some(exact.clone());
        }
        if qualified_id.contains('/') {
            return None;
        }
        let mut matched = None;
        for entry in &self.entries {
            if legacy_dot_matches(&entry.pack_id, &entry.spec.id, qualified_id) {
                if matched.is_some() {
                    return None;
                }
                matched = Some(entry.clone());
            }
        }
        matched
    }

    /// 返回当前全部已加载片段包的摘要列表（按包 ID 字典序）。
    #[must_use]
    pub fn summaries(&self) -> Vec<SnippetPackSummary> {
        self.packs
            .values()
            .map(|loaded| SnippetPackSummary {
                id: loaded.pack.id.clone(),
                name: loaded.pack.name.clone(),
                author: loaded.pack.author.clone(),
                description: loaded.pack.description.clone(),
                snippet_count: loaded.pack.snippets.len(),
                path: loaded.path.clone(),
                scopes: loaded.pack.collected_scopes(),
            })
            .collect()
    }

    /// 返回最近一次重载记录的全部诊断信息。
    #[must_use]
    pub fn diagnostics(&self) -> &[SnippetLoadDiagnostic] {
        &self.diagnostics
    }

    /// 返回当前全部已加载的片段条目切片。
    #[must_use]
    pub fn all_entries(&self) -> &[SnippetEntry] {
        &self.entries
    }

    /// 校验单个片段包文件而不修改当前注册表状态。
    pub fn validate_pack_file(path: &Path) -> Result<SnippetPack> {
        io::validate_pack_file(path)
    }

    /// 导入外部片段包：预校验、原子写入 `dest_dir`、清理对立扩展名旧文件并全量重载。
    pub fn import_pack_file(&mut self, src: &Path, dest_dir: &Path) -> Result<SnippetPackSummary> {
        let imported_id = io::import_pack_file(src, dest_dir)?;
        let report = self.reload_from_dir(dest_dir);
        if report.preserved_previous {
            bail!(
                "imported snippet pack '{imported_id}', but failed to reload '{}'",
                dest_dir.display()
            );
        }
        self.summaries()
            .into_iter()
            .find(|summary| summary.id == imported_id)
            .with_context(|| {
                format!("imported snippet pack '{imported_id}' was not present after reload")
            })
    }

    /// 将指定 ID 的已加载片段包导出为格式化 JSON 字符串。
    pub fn export_pack_json(&self, pack_id: &str) -> Result<String> {
        let loaded = self
            .packs
            .get(pack_id)
            .with_context(|| format!("snippet pack '{pack_id}' is not loaded"))?;
        io::export_pack_json(&loaded.pack)
    }

    /// 按已加载的真实 `source_path` 安全删除指定 `pack_id` 对应的文件并全量重载。
    pub fn delete_pack(&mut self, pack_id: &str, dir: &Path) -> Result<bool> {
        let valid_id = validate_pack_id(pack_id)?;
        let Some(source_path) = self.packs.get(&valid_id).map(|loaded| loaded.path.clone()) else {
            return Ok(false);
        };
        let deleted = io::delete_loaded_pack_file(&valid_id, &source_path, dir)?;
        self.reload_from_dir(dir);
        Ok(deleted)
    }
}

fn legacy_dot_matches(pack_id: &str, spec_id: &str, query: &str) -> bool {
    let expected_len = pack_id.len() + 1 + spec_id.len();
    query.len() == expected_len
        && query.starts_with(pack_id)
        && query.as_bytes().get(pack_id.len()) == Some(&b'.')
        && query.ends_with(spec_id)
}

fn flatten_entries(packs: &BTreeMap<String, LoadedSnippetPack>) -> Vec<SnippetEntry> {
    let total = packs
        .values()
        .map(|loaded| loaded.pack.snippets.len())
        .sum();
    let mut entries = Vec::with_capacity(total);
    for loaded in packs.values() {
        for spec in &loaded.pack.snippets {
            let qualified_id = format!("{}/{}", loaded.pack.id, spec.id);
            entries.push(SnippetEntry {
                pack_id: loaded.pack.id.clone(),
                pack_name: loaded.pack.name.clone(),
                spec: Arc::new(spec.clone()),
                qualified_id,
            });
        }
    }
    entries
}
