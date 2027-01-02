// @author kongweiguang

//! Embedded GMark built-in translation resources registered onto `kong_i18n::I18nCatalog`.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use kong_i18n::{
    BUILTIN_LANGUAGE_EN_US_ID, BUILTIN_LANGUAGE_ZH_CN_ID, I18nError, Result, TranslationBundle,
};
use serde_json::Value;

pub(crate) struct BuiltinCatalog {
    bundles: BTreeMap<String, TranslationBundle>,
}

impl BuiltinCatalog {
    pub(crate) fn bundle(&self, language_id: &str) -> Option<&TranslationBundle> {
        self.bundles.get(language_id)
    }
}

/// Loads and validates GMark's embedded built-in translation bundles once.
///
/// Degrades to an empty catalog instead of panicking in production library paths
/// if an embedded resource unexpectedly fails validation.
pub(crate) fn builtin_catalog() -> &'static BuiltinCatalog {
    static CATALOG: OnceLock<BuiltinCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let catalog = load_builtin_catalog();
        debug_assert!(
            catalog.is_ok(),
            "embedded built-in i18n catalog is invalid: {:?}",
            catalog.as_ref().err()
        );
        catalog.unwrap_or_else(|_| BuiltinCatalog {
            bundles: BTreeMap::new(),
        })
    })
}

/// Registers GMark's built-in Simplified Chinese and English resources on `catalog`.
///
/// Registers `zh-CN` before `en-US` to preserve GMark's established language menu order.
pub(crate) fn register_gmark_builtins(catalog: &mut kong_i18n::I18nCatalog) {
    let builtins = builtin_catalog();
    if let Some(zh) = builtins.bundle(BUILTIN_LANGUAGE_ZH_CN_ID) {
        let _ = catalog.register_builtin_bundle(BUILTIN_LANGUAGE_ZH_CN_ID, "简体中文", zh.clone());
    }
    if let Some(en) = builtins.bundle(BUILTIN_LANGUAGE_EN_US_ID) {
        let _ = catalog.register_builtin_bundle(BUILTIN_LANGUAGE_EN_US_ID, "English", en.clone());
    }
}

fn load_builtin_catalog() -> Result<BuiltinCatalog> {
    let mut root: Value = serde_json::from_str(include_str!("builtins.json")).map_err(|error| {
        I18nError::InvalidBuiltinCatalog {
            message: error.to_string(),
        }
    })?;
    merge_builtin_supplement(
        &mut root,
        include_str!("visual_accessibility.json"),
        "visual accessibility",
    )?;
    merge_builtin_supplement(
        &mut root,
        include_str!("shell_closure.json"),
        "shell closure",
    )?;
    merge_builtin_supplement(&mut root, include_str!("settings_tab.json"), "settings tab")?;
    merge_builtin_supplement(&mut root, include_str!("typst_export.json"), "typst export")?;

    let catalogs = root
        .get("catalogs")
        .and_then(Value::as_object)
        .ok_or_else(|| I18nError::InvalidBuiltinCatalog {
            message: "missing catalogs object".to_owned(),
        })?;
    let mut bundles = BTreeMap::new();
    for (language_id, value) in catalogs {
        let bundle = TranslationBundle::from_json_value(value).map_err(|error| {
            I18nError::InvalidBuiltinCatalog {
                message: error.to_string(),
            }
        })?;
        bundles.insert(language_id.clone(), bundle);
    }

    let english =
        bundles
            .get(BUILTIN_LANGUAGE_EN_US_ID)
            .ok_or_else(|| I18nError::InvalidBuiltinCatalog {
                message: "missing en-US translations".to_owned(),
            })?;
    let chinese =
        bundles
            .get(BUILTIN_LANGUAGE_ZH_CN_ID)
            .ok_or_else(|| I18nError::InvalidBuiltinCatalog {
                message: "missing zh-CN translations".to_owned(),
            })?;
    if english.scalars().keys().collect::<Vec<_>>() != chinese.scalars().keys().collect::<Vec<_>>()
        || english.groups().keys().collect::<Vec<_>>()
            != chinese.groups().keys().collect::<Vec<_>>()
    {
        return Err(I18nError::InvalidBuiltinCatalog {
            message: "built-in language key sets differ".to_owned(),
        });
    }

    Ok(BuiltinCatalog { bundles })
}

fn merge_builtin_supplement(root: &mut Value, supplement: &str, label: &str) -> Result<()> {
    let supplement: Value =
        serde_json::from_str(supplement).map_err(|error| I18nError::InvalidBuiltinCatalog {
            message: format!("invalid {label} supplement: {error}"),
        })?;
    let additions = supplement
        .get("catalogs")
        .and_then(Value::as_object)
        .ok_or_else(|| I18nError::InvalidBuiltinCatalog {
            message: format!("{label} supplement is missing catalogs"),
        })?;
    let catalogs = root
        .get_mut("catalogs")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| I18nError::InvalidBuiltinCatalog {
            message: "missing catalogs object".to_owned(),
        })?;
    for (language_id, additions) in additions {
        let additions = additions
            .as_object()
            .ok_or_else(|| I18nError::InvalidBuiltinCatalog {
                message: format!("{label} supplement '{language_id}' must be an object"),
            })?;
        let target = catalogs
            .get_mut(language_id)
            .and_then(Value::as_object_mut)
            .ok_or_else(|| I18nError::InvalidBuiltinCatalog {
                message: format!("{label} supplement has unknown language '{language_id}'"),
            })?;
        for (key, value) in additions {
            if target.insert(key.clone(), value.clone()).is_some() {
                return Err(I18nError::InvalidBuiltinCatalog {
                    message: format!("{label} supplement duplicates '{language_id}.{key}'"),
                });
            }
        }
    }
    Ok(())
}
