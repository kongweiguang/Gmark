// @author kongweiguang

//! 主题家族（`ThemeFamily`）聚合与稳定排序逻辑。
//!
//! 将共享同一调色板家族的浅色/深色主题变体合并为单一卡片模型，固定排序为：
//! 6 原生家族（`GMark / Paper / Xcode / Fleet / Obsidian / Claude`）→ 内置包家族（`Solarized / Nord`）→ 用户家族。

use std::collections::BTreeMap;

use super::pack::{ThemePackAppearance, ThemeSummary};

const NATIVE_FAMILY_ORDER: [&str; 6] = ["gmark", "paper", "xcode", "fleet", "obsidian", "claude"];
const BUILTIN_PACK_FAMILY_ORDER: [&str; 2] = ["solarized", "nord"];

/// 按调色板家族聚合后的主题摘要（同一家族最多包含 `light` 与 `dark` 两个变体）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeFamily {
    pub id: String,
    pub name: String,
    pub author: Option<String>,
    pub light: Option<ThemeSummary>,
    pub dark: Option<ThemeSummary>,
    pub is_builtin: bool,
}

impl ThemeFamily {
    /// 按目标明暗极性解析首选变体；单极性家族安全返回唯一可用变体。
    #[must_use]
    pub fn resolve_variant(&self, appearance: ThemePackAppearance) -> Option<&ThemeSummary> {
        match appearance {
            ThemePackAppearance::Light => self.light.as_ref().or(self.dark.as_ref()),
            ThemePackAppearance::Dark => self.dark.as_ref().or(self.light.as_ref()),
        }
    }

    /// 返回该家族是否同时提供浅色与深色两个变体。
    #[must_use]
    pub const fn is_dual_polarity(&self) -> bool {
        self.light.is_some() && self.dark.is_some()
    }

    /// 判断给定主题 ID（家族 ID 或具体变体 ID）是否属于本家族。
    #[must_use]
    pub fn contains_theme_id(&self, id: &str) -> bool {
        self.id == id
            || self.light.as_ref().is_some_and(|s| s.id == id)
            || self.dark.as_ref().is_some_and(|s| s.id == id)
    }
}

/// 将注册表条目按 `explicit_family` 或 `-light`/`-dark` 后缀聚合为固定排序的家族清单。
#[must_use]
pub(super) fn group_theme_families<'a>(
    items: impl IntoIterator<Item = (&'a ThemeSummary, Option<&'a str>)>,
) -> Vec<ThemeFamily> {
    let mut map: BTreeMap<String, ThemeFamily> = BTreeMap::new();

    for (summary, explicit_family) in items {
        let candidate_id = derive_family_id(&summary.id, explicit_family);
        let slot_occupied =
            map.get(&candidate_id)
                .is_some_and(|existing| match summary.appearance {
                    ThemePackAppearance::Light => existing.light.is_some(),
                    ThemePackAppearance::Dark => existing.dark.is_some(),
                });
        let family_id = if slot_occupied {
            summary.id.clone()
        } else {
            candidate_id
        };

        let entry = map.entry(family_id.clone()).or_insert_with(|| ThemeFamily {
            name: derive_family_name(&family_id, &summary.name),
            id: family_id,
            author: summary.author.clone(),
            light: None,
            dark: None,
            is_builtin: summary.is_builtin,
        });

        match summary.appearance {
            ThemePackAppearance::Light => entry.light = Some(summary.clone()),
            ThemePackAppearance::Dark => entry.dark = Some(summary.clone()),
        }
        entry.is_builtin = entry.is_builtin && summary.is_builtin;
        if entry.author.is_none() {
            entry.author = summary.author.clone();
        }
    }

    let mut families: Vec<ThemeFamily> = map.into_values().collect();
    families.sort_by(|a, b| family_sort_key(a).cmp(&family_sort_key(b)));
    families
}

fn derive_family_id(id: &str, explicit_family: Option<&str>) -> String {
    if let Some(fam) = explicit_family.map(str::trim).filter(|s| !s.is_empty()) {
        return fam.to_ascii_lowercase();
    }
    id.strip_suffix("-light")
        .or_else(|| id.strip_suffix("-dark"))
        .filter(|base| !base.is_empty())
        .unwrap_or(id)
        .to_owned()
}

/// 家族显示名可随品牌调整，持久化的 family_id 仍保持稳定。
fn derive_family_name(family_id: &str, summary_name: &str) -> String {
    match family_id {
        "gmark" => return "Gmark".to_owned(),
        "paper" => return "Paper".to_owned(),
        "xcode" => return "Xcode".to_owned(),
        "fleet" => return "Fleet".to_owned(),
        "obsidian" => return "Obsidian".to_owned(),
        "claude" => return "Claude".to_owned(),
        "solarized" => return "Solarized".to_owned(),
        "nord" => return "Nord".to_owned(),
        _ => {}
    }
    let trimmed = summary_name.trim();
    for suffix in [" Light", " Dark", " (Light)", " (Dark)", " light", " dark"] {
        if let Some(base) = trimmed.strip_suffix(suffix).map(str::trim)
            && !base.is_empty()
        {
            return base.to_owned();
        }
    }
    trimmed.to_owned()
}

fn family_sort_key(family: &ThemeFamily) -> (u8, usize, &str) {
    if family.is_builtin {
        if let Some(pos) = NATIVE_FAMILY_ORDER.iter().position(|&id| id == family.id) {
            return (0, pos, family.id.as_str());
        }
        if let Some(pos) = BUILTIN_PACK_FAMILY_ORDER
            .iter()
            .position(|&id| id == family.id)
        {
            return (1, pos, family.id.as_str());
        }
        return (2, 0, family.id.as_str());
    }
    (3, 0, family.id.as_str())
}
