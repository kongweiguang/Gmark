// @author kongweiguang

//! 声明式片段包的纯域数据结构与契约校验。

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::pack_id::{PACK_SCHEMA_VERSION, validate_pack_id};

/// 单个片段包允许声明的最大片段数量。
pub const MAX_SNIPPETS_PER_PACK: usize = 200;

/// 片段本地 ID 最大字节长度。
pub const MAX_SNIPPET_ID_BYTES: usize = 64;

/// 片段图标键最大字节长度。
pub const MAX_SNIPPET_ICON_BYTES: usize = 64;

/// 片段适用的编辑器作用域。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnippetScope {
    Markdown,
    Typst,
    Source,
}

/// 单条片段的声明式规范。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetSpec {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    pub scopes: Vec<SnippetScope>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

impl SnippetSpec {
    /// 校验并原地归一化单条片段规范，统一换行符、裁剪空白并去重集合字段。
    pub(crate) fn validate_and_normalize(&mut self, pack_id: &str) -> Result<()> {
        self.id = validate_local_snippet_id(&self.id, pack_id)?;
        self.title = validate_non_empty_text(&self.title, "snippet title", pack_id, &self.id)?;
        self.description = normalize_optional_text(self.description.take());
        self.aliases = normalize_string_list(std::mem::take(&mut self.aliases), false);

        if self.scopes.is_empty() {
            bail!(
                "snippet '{pack_id}.{}' must declare at least one scope",
                self.id
            );
        }
        self.scopes = dedup_preserve_order(std::mem::take(&mut self.scopes));
        self.languages = normalize_string_list(std::mem::take(&mut self.languages), true);

        self.body = self.body.replace("\r\n", "\n");
        if self.body.is_empty() {
            bail!("snippet '{pack_id}.{}' body must not be empty", self.id);
        }

        self.icon = validate_optional_icon_key(self.icon.take(), pack_id, &self.id)?;
        Ok(())
    }
}

/// 声明式片段包清单（支持 JSON 与 TOML）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetPack {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub snippets: Vec<SnippetSpec>,
}

impl SnippetPack {
    /// 校验并原地归一化整个片段包，拒绝版本不匹配、超量或包内重复 ID。
    pub(crate) fn validate_and_normalize(&mut self) -> Result<()> {
        if self.schema_version != PACK_SCHEMA_VERSION {
            bail!(
                "unsupported snippet pack schema_version {} (expected {PACK_SCHEMA_VERSION})",
                self.schema_version
            );
        }
        self.id = validate_pack_id(&self.id)?;
        self.name = self.name.trim().to_owned();
        if self.name.is_empty() {
            bail!("snippet pack '{}' name must not be empty", self.id);
        }
        self.author = normalize_optional_text(self.author.take());
        self.description = normalize_optional_text(self.description.take());

        if self.snippets.len() > MAX_SNIPPETS_PER_PACK {
            bail!(
                "snippet pack '{}' declares {} snippets (maximum is {MAX_SNIPPETS_PER_PACK})",
                self.id,
                self.snippets.len()
            );
        }

        let pack_id = self.id.clone();
        let mut seen_ids = BTreeSet::new();
        for snippet in &mut self.snippets {
            snippet.validate_and_normalize(&pack_id)?;
            if !seen_ids.insert(snippet.id.clone()) {
                bail!(
                    "snippet pack '{pack_id}' contains duplicate snippet id '{}'",
                    snippet.id
                );
            }
        }
        Ok(())
    }

    /// 收集该包内所有片段声明过的作用域（去重且按枚举顺序稳定排序）。
    #[must_use]
    pub fn collected_scopes(&self) -> Vec<SnippetScope> {
        let mut scopes = BTreeSet::new();
        for snippet in &self.snippets {
            scopes.extend(snippet.scopes.iter().copied());
        }
        scopes.into_iter().collect()
    }
}

/// 面向设置界面的片段包摘要信息。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetPackSummary {
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub snippet_count: usize,
    pub path: PathBuf,
    pub scopes: Vec<SnippetScope>,
}

/// 单文件或目录级片段包加载诊断信息。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetLoadDiagnostic {
    pub path: PathBuf,
    pub message: String,
}

/// 已展开到注册表中的片段运行时条目，通过 `Arc` 共享只读规范避免高频克隆。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetEntry {
    pub pack_id: String,
    pub pack_name: String,
    pub spec: Arc<SnippetSpec>,
    pub qualified_id: String,
}

impl SnippetEntry {
    /// 判断该片段是否匹配指定作用域与可选源码语言。
    ///
    /// 对于 `Source` 作用域：当 `languages` 为空时匹配所有语言（含 `None`）；
    /// 当 `languages` 非空时仅匹配指定且大小写不敏感命中的语言。
    #[must_use]
    pub fn matches_scope(&self, scope: SnippetScope, language: Option<&str>) -> bool {
        if !self.spec.scopes.contains(&scope) {
            return false;
        }
        if scope == SnippetScope::Source && !self.spec.languages.is_empty() {
            let Some(lang) = language.map(str::trim).filter(|value| !value.is_empty()) else {
                return false;
            };
            let normalized = lang.to_ascii_lowercase();
            return self.spec.languages.iter().any(|entry| entry == &normalized);
        }
        true
    }
}

/// `reload_from_dir` 的执行结果摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetReloadReport {
    pub loaded_packs: usize,
    pub loaded_snippets: usize,
    pub diagnostics: Vec<SnippetLoadDiagnostic>,
    /// 当目录级 IO 失败导致保留旧注册表状态时为 `true`。
    pub preserved_previous: bool,
}

fn validate_local_snippet_id(raw: &str, pack_id: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("snippet pack '{pack_id}' contains a snippet with empty id");
    }
    if trimmed.len() > MAX_SNIPPET_ID_BYTES {
        bail!(
            "snippet id '{trimmed}' in pack '{pack_id}' exceeds maximum length of {MAX_SNIPPET_ID_BYTES} bytes"
        );
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        bail!(
            "snippet id '{trimmed}' in pack '{pack_id}' may only contain ASCII letters, digits, '.', '_', or '-'"
        );
    }
    Ok(trimmed.to_owned())
}

fn validate_non_empty_text(
    raw: &str,
    field: &str,
    pack_id: &str,
    snippet_id: &str,
) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("snippet '{pack_id}.{snippet_id}' {field} must not be empty");
    }
    Ok(trimmed.to_owned())
}

fn validate_optional_icon_key(
    raw: Option<String>,
    pack_id: &str,
    snippet_id: &str,
) -> Result<Option<String>> {
    let Some(icon) = normalize_optional_text(raw) else {
        return Ok(None);
    };
    if icon.len() > MAX_SNIPPET_ICON_BYTES {
        bail!(
            "snippet '{pack_id}.{snippet_id}' icon key exceeds maximum length of {MAX_SNIPPET_ICON_BYTES} bytes"
        );
    }
    if !icon
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        bail!(
            "snippet '{pack_id}.{snippet_id}' icon key '{icon}' may only contain ASCII letters, digits, '.', '_', or '-'"
        );
    }
    Ok(Some(icon))
}

fn normalize_optional_text(raw: Option<String>) -> Option<String> {
    raw.map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn normalize_string_list(values: Vec<String>, lowercase: bool) -> Vec<String> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized = if lowercase {
            trimmed.to_ascii_lowercase()
        } else {
            trimmed.to_owned()
        };
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    out
}

fn dedup_preserve_order<T: Eq>(values: Vec<T>) -> Vec<T> {
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}
