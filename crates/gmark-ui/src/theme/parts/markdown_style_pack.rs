// @author kongweiguang

//! Markdown 样式包（`MarkdownStylePack`）与带 `extends` 解析、热重载能力的注册表。

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::{
    MarkdownBlockPatch, MarkdownLayoutPatch, MarkdownStylePatch, MarkdownStyleTokens,
    MarkdownTypographyPatch,
};
use crate::theme::pack_io::{
    MAX_EXTENDS_DEPTH, PACK_SCHEMA_VERSION, PackError, PackFormat, PackLoadDiagnostic,
    list_pack_files, pack_error_diagnostic_message, parse_pack_text, read_bounded_pack_file,
    validate_pack_id,
};

const BUILTIN_STYLE_DEFAULT_JSON: &str = include_str!("../../../assets/styles/default.json");
const BUILTIN_STYLE_EDITORIAL_JSON: &str = include_str!("../../../assets/styles/editorial.json");
const BUILTIN_STYLE_COMPACT_JSON: &str = include_str!("../../../assets/styles/compact.json");

const fn default_schema_version() -> u32 {
    PACK_SCHEMA_VERSION
}

/// 可外置分发、支持 `extends` 继承与 JSON/TOML 双格式的 Markdown 样式包。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MarkdownStylePack {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    #[serde(default)]
    pub typography: MarkdownTypographyPatch,
    #[serde(default)]
    pub layout: MarkdownLayoutPatch,
    #[serde(default)]
    pub blocks: MarkdownBlockPatch,
}

impl MarkdownStylePack {
    /// 从当前生效的 `MarkdownStyleTokens` 构造可导出的标准样式包。
    #[must_use]
    pub fn from_tokens(
        id: impl Into<String>,
        name: impl Into<String>,
        author: Option<String>,
        tokens: &MarkdownStyleTokens,
    ) -> Self {
        let patch = MarkdownStylePatch::from_tokens(tokens);
        Self {
            schema_version: PACK_SCHEMA_VERSION,
            id: id.into(),
            name: name.into(),
            author,
            description: None,
            extends: None,
            typography: patch.typography,
            layout: patch.layout,
            blocks: patch.blocks,
        }
    }

    /// 解析 JSON 格式样式包并执行基础校验。
    pub fn from_json_str(text: &str) -> Result<Self, PackError> {
        let pack: Self = parse_pack_text(PackFormat::Json, text)?;
        pack.validate()?;
        Ok(pack)
    }

    /// 解析 TOML 格式样式包并执行基础校验。
    pub fn from_toml_str(text: &str) -> Result<Self, PackError> {
        let pack: Self = parse_pack_text(PackFormat::Toml, text)?;
        pack.validate()?;
        Ok(pack)
    }

    /// 按路径扩展名自动选择 JSON 或 TOML 解析，并强制校验 256 KiB 体积上限。
    pub fn from_file(path: &Path) -> Result<(PackFormat, String, Self), PackError> {
        let (format, text) = read_bounded_pack_file(path)?;
        let pack: Self = parse_pack_text(format, &text)?;
        pack.validate()?;
        Ok((format, text, pack))
    }

    /// 序列化为格式化 JSON。
    pub fn to_json_pretty(&self) -> Result<String, PackError> {
        serde_json::to_string_pretty(self).map_err(|error| PackError::Parse {
            message: error.to_string(),
        })
    }

    /// 校验版本号、包 ID 与所有浮点样式参数的合法性。
    pub fn validate(&self) -> Result<(), PackError> {
        if self.schema_version != PACK_SCHEMA_VERSION {
            return Err(PackError::UnsupportedSchemaVersion {
                version: self.schema_version,
            });
        }
        validate_pack_id(&self.id)?;
        if let Some(ref extends) = self.extends {
            validate_pack_id(extends)?;
        }
        self.typography.validate()?;
        self.layout.validate()?;
        self.blocks.validate()?;
        Ok(())
    }

    fn apply_patch(&self, target: &mut MarkdownStyleTokens) {
        self.typography.apply_to(&mut target.typography);
        self.layout.apply_to(&mut target.layout);
        self.blocks.apply_to(&mut target.blocks);
    }
}

/// 面向设置 UI 与调用方的样式包摘要信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkdownStyleSummary {
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub is_builtin: bool,
}

#[derive(Debug, Clone)]
struct StyleEntry {
    pack: MarkdownStylePack,
    is_builtin: bool,
    source_path: Option<PathBuf>,
}

/// 管理内置与用户 Markdown 样式包的注册表，支持 `extends` 继承解析与热重载。
#[derive(Debug, Clone)]
pub struct MarkdownStyleRegistry {
    entries: BTreeMap<String, StyleEntry>,
    diagnostics: Vec<PackLoadDiagnostic>,
}

impl Default for MarkdownStyleRegistry {
    fn default() -> Self {
        Self::with_builtins()
    }
}

impl MarkdownStyleRegistry {
    /// 构建仅包含 3 套内置零 IO 样式预设（`default` / `editorial` / `compact`）的注册表。
    #[must_use]
    pub fn with_builtins() -> Self {
        let mut registry = Self {
            entries: BTreeMap::new(),
            diagnostics: Vec::new(),
        };
        for raw in [
            BUILTIN_STYLE_DEFAULT_JSON,
            BUILTIN_STYLE_EDITORIAL_JSON,
            BUILTIN_STYLE_COMPACT_JSON,
        ] {
            if let Ok(pack) = MarkdownStylePack::from_json_str(raw) {
                registry.entries.insert(
                    pack.id.clone(),
                    StyleEntry {
                        pack,
                        is_builtin: true,
                        source_path: None,
                    },
                );
            }
        }
        registry
    }

    /// 重新扫描用户样式目录；目录级 IO/符号链接错误会保留上一份已加载快照并仅更新诊断。
    pub fn reload_from_dir(&mut self, dir: Option<&Path>) {
        let Some(dir) = dir else {
            *self = Self::with_builtins();
            return;
        };
        let files = match list_pack_files(dir) {
            Ok(files) => files,
            Err(error) => {
                self.diagnostics = vec![PackLoadDiagnostic {
                    path: dir.to_path_buf(),
                    message: pack_error_diagnostic_message(&error, dir),
                }];
                return;
            }
        };
        let mut candidate = Self::with_builtins();
        let mut seen_ids: BTreeMap<String, PathBuf> = BTreeMap::new();
        let mut staged = Vec::new();
        for path in files {
            match MarkdownStylePack::from_file(&path) {
                Ok((_format, _raw, pack)) => {
                    if let Some(existing) = seen_ids.get(&pack.id) {
                        let existing_name = existing
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| existing.display().to_string());
                        candidate.diagnostics.push(PackLoadDiagnostic {
                            path,
                            message: format!(
                                "duplicate style pack id '{}' (already loaded from '{existing_name}')",
                                pack.id
                            ),
                        });
                        continue;
                    }
                    seen_ids.insert(pack.id.clone(), path.clone());
                    staged.push((path, pack));
                }
                Err(error) => candidate.diagnostics.push(PackLoadDiagnostic {
                    message: pack_error_diagnostic_message(&error, &path),
                    path,
                }),
            }
        }
        for (path, pack) in &staged {
            candidate.entries.insert(
                pack.id.clone(),
                StyleEntry {
                    pack: pack.clone(),
                    is_builtin: false,
                    source_path: Some(path.clone()),
                },
            );
        }
        let mut invalid_ids = Vec::new();
        for (path, pack) in &staged {
            if let Err(error) = candidate.resolve_tokens(&pack.id) {
                candidate.diagnostics.push(PackLoadDiagnostic {
                    path: path.clone(),
                    message: pack_error_diagnostic_message(&error, path),
                });
                invalid_ids.push(pack.id.clone());
            }
        }
        for id in invalid_ids {
            candidate.entries.remove(&id);
        }
        for raw in [
            BUILTIN_STYLE_DEFAULT_JSON,
            BUILTIN_STYLE_EDITORIAL_JSON,
            BUILTIN_STYLE_COMPACT_JSON,
        ] {
            if let Ok(pack) = MarkdownStylePack::from_json_str(raw) {
                candidate
                    .entries
                    .entry(pack.id.clone())
                    .or_insert(StyleEntry {
                        pack,
                        is_builtin: true,
                        source_path: None,
                    });
            }
        }
        *self = candidate;
    }

    /// 临时注册单个样式包并校验其继承链，供导入前预检或单测使用。
    pub fn register_user_pack(
        &mut self,
        pack: MarkdownStylePack,
    ) -> Result<MarkdownStyleSummary, PackError> {
        pack.validate()?;
        let id = pack.id.clone();
        let previous = self.entries.insert(
            id.clone(),
            StyleEntry {
                pack: pack.clone(),
                is_builtin: false,
                source_path: None,
            },
        );
        if let Err(error) = self.resolve_tokens(&id) {
            match previous {
                Some(prev) => {
                    self.entries.insert(id, prev);
                }
                None => {
                    self.entries.remove(&id);
                }
            }
            return Err(error);
        }
        Ok(MarkdownStyleSummary {
            id: pack.id,
            name: pack.name,
            author: pack.author,
            description: pack.description,
            is_builtin: false,
        })
    }

    /// 返回指定用户样式包的真实磁盘加载路径（内置或内存注册包返回 `None`）。
    #[must_use]
    pub fn source_path(&self, id: &str) -> Option<&Path> {
        self.entries
            .get(id)
            .and_then(|entry| entry.source_path.as_deref())
    }

    /// 按精确 ID 将指定样式包导出为格式化 JSON 文本（从不回退到激活样式）。
    pub fn export_pack_json(&self, id: &str) -> Result<String, PackError> {
        let entry = self
            .entries
            .get(id)
            .ok_or_else(|| PackError::NotFound { id: id.to_owned() })?;
        entry.pack.to_json_pretty()
    }

    /// 按 ID 解析最终的 `MarkdownStyleTokens`，自动展开 `extends` 并拦截循环继承。
    pub fn resolve_tokens(&self, id: &str) -> Result<MarkdownStyleTokens, PackError> {
        let mut visiting = Vec::new();
        self.resolve_tokens_inner(id, &mut visiting)
    }

    fn resolve_tokens_inner(
        &self,
        id: &str,
        visiting: &mut Vec<String>,
    ) -> Result<MarkdownStyleTokens, PackError> {
        if let Some(pos) = visiting.iter().position(|seen| seen == id) {
            let mut chain = visiting[pos..].to_vec();
            chain.push(id.to_owned());
            return Err(PackError::CyclicInheritance { chain });
        }
        if visiting.len() >= MAX_EXTENDS_DEPTH {
            return Err(PackError::InheritanceTooDeep {
                id: id.to_owned(),
                limit: MAX_EXTENDS_DEPTH,
            });
        }
        let entry = self
            .entries
            .get(id)
            .ok_or_else(|| PackError::NotFound { id: id.to_owned() })?;
        visiting.push(id.to_owned());
        let mut tokens = match entry.pack.extends.as_deref() {
            Some(base_id) => {
                if !self.entries.contains_key(base_id) {
                    visiting.pop();
                    return Err(PackError::MissingBase {
                        id: id.to_owned(),
                        extends: base_id.to_owned(),
                    });
                }
                self.resolve_tokens_inner(base_id, visiting)?
            }
            None => MarkdownStyleTokens::default(),
        };
        visiting.pop();
        entry.pack.apply_patch(&mut tokens);
        Ok(tokens)
    }

    /// 返回按 ID 稳定排序的所有可用样式包摘要。
    #[must_use]
    pub fn summaries(&self) -> Vec<MarkdownStyleSummary> {
        self.entries
            .values()
            .map(|entry| MarkdownStyleSummary {
                id: entry.pack.id.clone(),
                name: entry.pack.name.clone(),
                author: entry.pack.author.clone(),
                description: entry.pack.description.clone(),
                is_builtin: entry.is_builtin,
            })
            .collect()
    }

    /// 按 ID 查询摘要信息。
    #[must_use]
    pub fn summary(&self, id: &str) -> Option<MarkdownStyleSummary> {
        self.entries.get(id).map(|entry| MarkdownStyleSummary {
            id: entry.pack.id.clone(),
            name: entry.pack.name.clone(),
            author: entry.pack.author.clone(),
            description: entry.pack.description.clone(),
            is_builtin: entry.is_builtin,
        })
    }

    /// 判断指定 ID 的样式是否来自用户外置文件覆写（含 `styles/default.{json,toml}`）。
    #[must_use]
    pub fn is_user_override(&self, id: &str) -> bool {
        self.entries.get(id).is_some_and(|entry| !entry.is_builtin)
    }

    /// 返回最近一次扫描用户目录时记录的非致命诊断列表。
    #[must_use]
    pub fn diagnostics(&self) -> &[PackLoadDiagnostic] {
        &self.diagnostics
    }
}
