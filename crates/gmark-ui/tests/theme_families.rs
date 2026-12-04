// @author kongweiguang

//! 主题家族（`ThemeFamily`）合并排序、明暗极性解析、单极性安全停留与旧 `-light`/`-dark` 兼容测试。

use anyhow::Result;
use gmark_ui::theme::{
    ThemeAppearance, ThemeManager, ThemePack, ThemePackAppearance, ThemePackRegistry,
};
use gpui::WindowAppearance;

/// 家族顺序按稳定 ID 决定，展示名应与浅深两种内置主题一致。
#[test]
fn registry_families_merge_variants_in_fixed_order_and_support_explicit_family() -> Result<()> {
    let mut registry = ThemePackRegistry::with_builtins();
    let families = registry.families();
    let ids: Vec<&str> = families.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "gmark",
            "paper",
            "xcode",
            "fleet",
            "obsidian",
            "claude",
            "solarized",
            "nord"
        ],
        "builtin families must keep fixed order: GMark first -> 5 native -> solarized -> nord"
    );
    let gmark = registry.family("gmark").expect("gmark family");
    assert_eq!(gmark.name, "Gmark");
    assert_eq!(
        gmark.light.as_ref().map(|item| item.name.as_str()),
        Some("Gmark Light")
    );
    assert_eq!(
        gmark.dark.as_ref().map(|item| item.name.as_str()),
        Some("Gmark Dark")
    );

    // 双极性家族包含 light & dark；单极性 Nord 仅有 dark
    for id in [
        "gmark",
        "paper",
        "xcode",
        "fleet",
        "obsidian",
        "claude",
        "solarized",
    ] {
        let fam = registry.family(id).expect("dual-polarity family");
        assert!(fam.is_dual_polarity(), "{id} must have light and dark");
        assert!(fam.is_builtin);
    }
    let nord = registry.family("nord").expect("nord family");
    assert!(!nord.is_dual_polarity());
    assert!(nord.light.is_none());
    assert!(nord.dark.is_some());
    assert_eq!(
        nord.resolve_variant(ThemePackAppearance::Light)
            .map(|s| s.id.as_str()),
        Some("nord-dark")
    );

    // 显式 `family` 字段可将不带 -light/-dark 后缀的用户主题聚合至同一家族，排在内置族之后
    registry.register_user_pack(ThemePack::from_json_str(
        r#"{
            "schema_version": 1,
            "id": "tokyo-day",
            "name": "Tokyo Day",
            "family": "tokyo",
            "appearance": "light",
            "extends": "paper-light"
        }"#,
    )?)?;
    registry.register_user_pack(ThemePack::from_json_str(
        r#"{
            "schema_version": 1,
            "id": "tokyo-night",
            "name": "Tokyo Night",
            "family": "tokyo",
            "appearance": "dark",
            "extends": "paper-dark"
        }"#,
    )?)?;

    let updated = registry.families();
    let last = updated.last().expect("user family appended after builtins");
    assert_eq!(last.id, "tokyo");
    assert!(!last.is_builtin);
    assert!(last.is_dual_polarity());
    assert_eq!(
        last.resolve_variant(ThemePackAppearance::Light)
            .map(|s| s.id.as_str()),
        Some("tokyo-day")
    );
    assert_eq!(
        last.resolve_variant(ThemePackAppearance::Dark)
            .map(|s| s.id.as_str()),
        Some("tokyo-night")
    );
    Ok(())
}

/// 显示名称与持久化 ID 分别校验，确保改名不影响旧配置解析。
#[test]
fn theme_manager_resolves_families_single_polarity_and_legacy_ids() -> Result<()> {
    let mut manager = ThemeManager::default();
    assert_eq!(manager.current_theme_id(), "gmark-dark");
    assert_eq!(manager.available_theme_families().len(), 8);
    assert_eq!(manager.available_theme_families()[0].id, "gmark");
    assert_eq!(manager.available_theme_families()[0].name, "Gmark");

    // 单极性家族 nord 在 Light 与 System(Light) 下均安全停留在 nord-dark，不回退为 Paper Light
    assert!(manager.set_theme_by_id("nord", ThemeAppearance::Light)?);
    assert_eq!(manager.current_theme_id(), "nord-dark");
    assert_eq!(manager.custom_theme_id(), Some("nord"));
    assert_eq!(manager.resolved_appearance(), ThemePackAppearance::Light);

    let _ = manager.set_theme_by_id("nord", ThemeAppearance::System)?;
    let _ = manager.update_system_appearance(WindowAppearance::Light);
    assert_eq!(manager.current_theme_id(), "nord-dark");
    assert_eq!(manager.resolved_appearance(), ThemePackAppearance::Light);

    // 双极性家族 solarized 跟随明暗极性自动切换
    assert!(manager.set_theme_by_id("solarized", ThemeAppearance::Light)?);
    assert_eq!(manager.current_theme_id(), "solarized-light");
    assert!(manager.set_theme_by_id("solarized", ThemeAppearance::Dark)?);
    assert_eq!(manager.current_theme_id(), "solarized-dark");

    // 兼容旧配置具体 ID（-light/-dark）
    assert!(manager.set_theme_by_id("solarized-light", ThemeAppearance::Light)?);
    assert_eq!(manager.current_theme_id(), "solarized-light");
    assert!(manager.set_theme_by_id("xcode-dark", ThemeAppearance::Dark)?);
    assert_eq!(manager.current_theme_id(), "xcode-dark");
    assert_eq!(manager.custom_theme_id(), None);
    Ok(())
}
