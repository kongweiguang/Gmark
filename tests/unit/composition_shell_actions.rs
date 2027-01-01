// @author kongweiguang

//! Custom-made menu bar shell commands, appearance polarity switching, regression testing:
//! 1. `shell:new_tab` / `shell:close_tab` / `shell:close_window` / `shell:about` take effect directly within the window's frame;
//! 2. `apply_theme_appearance_to_manager` retains `Solarized` / `Nord` / custom packages completely. It serves as a safety fallback option only when the specified packages are missing.

use gmark_document_core::{FormatId, LoadingPolicy};
use gmark_ui::{
    theme::{ThemeAppearance, ThemeManager, ThemePalette},
    visual_preferences::VisualPreferencesManager,
};
use gmark_workbench::{DocumentOpenRequest, ModalDialogState};
use gpui::{TestAppContext, VisualTestContext, WindowAppearance, WindowOptions};

use super::{apply_theme_appearance_to_manager, dispatch_custom_shell_action};
use crate::composition::DesktopComposition;
use crate::i18n::I18nManager;

#[gpui::test]
fn custom_shell_actions_execute_in_frame_without_active_window_reentry(cx: &mut TestAppContext) {
    cx.update(|cx| {
        I18nManager::init_with_language_id(cx, "zh-CN");
        VisualPreferencesManager::init(cx, Default::default());
        ThemeManager::init_with_preference(cx, ThemeAppearance::Light, ThemePalette::GMark);
        gmark_ui::theme::init_gpui_kit(cx);
        gmark_ui::actions::init(cx);
    });

    let composition = cx.update(DesktopComposition::ensure);
    let wb_entity_slot = std::sync::Arc::new(std::sync::Mutex::new(None));
    let wb_entity_capture = std::sync::Arc::clone(&wb_entity_slot);
    let handle = cx
        .update(|cx| {
            composition.open_workbench_window(
                cx,
                WindowOptions::default(),
                LoadingPolicy::default(),
                move |wb, window, cx| {
                    *wb_entity_capture.lock().expect("lock") = Some(cx.entity());
                    wb.open_document(
                        DocumentOpenRequest::new_untitled(FormatId::MARKDOWN),
                        None,
                        window,
                        cx,
                    )
                    .expect("open initial untitled markdown tab");
                },
            )
        })
        .expect("open workbench window");

    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    let wb_entity = wb_entity_slot
        .lock()
        .expect("lock")
        .clone()
        .expect("workbench entity");
    let weak_wb = wb_entity.downgrade();

    // 1. In the window update frame, dispatch shell:new_tab: to create a new tab directly (1 -> 2).
    vcx.update(|window, cx| {
        dispatch_custom_shell_action("shell:new_tab", &weak_wb, window, cx);
    });
    let tab_count = wb_entity.read_with(&vcx, |wb, _cx| wb.pane_tree().all_tabs().len());
    assert_eq!(
        tab_count, 2,
        "shell:new_tab must add an untitled tab in-frame"
    );

    // 2. In the window, during frame updates, the shell:about function will directly pop up a dialog box displaying information about GMark.
    vcx.update(|window, cx| {
        dispatch_custom_shell_action("shell:about", &weak_wb, window, cx);
    });
    let about_body = wb_entity.read_with(&vcx, |wb, _cx| match wb.overlays().modal() {
        Some(ModalDialogState::Info(info)) => Some(info.body.to_string()),
        _ => None,
    });
    assert!(
        about_body
            .as_deref()
            .is_some_and(|body| body.contains(env!("CARGO_PKG_VERSION"))),
        "shell:about must open Info modal with package version, got {about_body:?}"
    );
    vcx.update(|window, cx| {
        let _ = weak_wb.update(cx, |wb, cx| wb.dismiss_escape(window, cx));
    });

    // 3. In the window update frame, dispatch shell:close_tab: to directly close the active tab (2 -> 1).
    vcx.update(|window, cx| {
        dispatch_custom_shell_action("shell:close_tab", &weak_wb, window, cx);
    });
    let tab_count_after_close =
        wb_entity.read_with(&vcx, |wb, _cx| wb.pane_tree().all_tabs().len());
    assert_eq!(
        tab_count_after_close, 1,
        "shell:close_tab must close active tab in-frame"
    );

    // 4. In the window update frame, the command shell:close_window is executed. This command closes the window completely and removes it from the window list.
    vcx.update(|window, cx| {
        dispatch_custom_shell_action("shell:close_window", &weak_wb, window, cx);
    });
    drop(vcx);
    let remaining_windows = cx.update(|cx| cx.windows().len());
    assert_eq!(
        remaining_windows, 0,
        "shell:close_window must close and remove the clean workbench window in-frame"
    );
}

#[test]
fn apply_theme_appearance_preserves_custom_theme_and_falls_back_when_missing() {
    let mut manager = ThemeManager::default();
    manager.set_theme_preference(
        ThemeAppearance::Light,
        ThemePalette::Paper,
        WindowAppearance::Light,
    );

    // 1. Bipolar Built-in Theme Family: Solarized. When switching between dark/light/following themes, always keep the custom_theme_id set to "Some('Solarized')".
    manager
        .set_theme_by_id("solarized", ThemeAppearance::Light)
        .expect("select solarized light");
    let (changed, _palette, custom_id) = apply_theme_appearance_to_manager(
        &mut manager,
        ThemeAppearance::Dark,
        WindowAppearance::Light,
        None,
    );
    assert!(changed);
    assert_eq!(manager.current_theme_id(), "solarized-dark");
    assert_eq!(manager.selected_appearance(), ThemeAppearance::Dark);
    assert_eq!(manager.custom_theme_id(), Some("solarized"));
    assert_eq!(custom_id.as_deref(), Some("solarized"));

    let (changed, _palette, custom_id) = apply_theme_appearance_to_manager(
        &mut manager,
        ThemeAppearance::System,
        WindowAppearance::Light,
        None,
    );
    assert!(changed);
    assert_eq!(manager.current_theme_id(), "solarized-light");
    assert_eq!(manager.selected_appearance(), ThemeAppearance::System);
    assert_eq!(custom_id.as_deref(), Some("solarized"));

    // 2. Unipolar family: Nord – The light-colored version does not reset back to GMark. It remains in the nord-dark state, and its preference for Light is also retained.
    manager
        .set_theme_by_id("nord", ThemeAppearance::Dark)
        .expect("select nord dark");
    let (changed, _palette, custom_id) = apply_theme_appearance_to_manager(
        &mut manager,
        ThemeAppearance::Light,
        WindowAppearance::Light,
        None,
    );
    assert!(changed);
    assert_eq!(manager.current_theme_id(), "nord-dark");
    assert_eq!(manager.selected_appearance(), ThemeAppearance::Light);
    assert_eq!(custom_id.as_deref(), Some("nord"));

    // 3. Compatibility with old configurations. Specific IDs such as solarized-light should automatically parse the related variant solarized-dark when dark colors are used.
    manager.set_theme_preference(
        ThemeAppearance::Light,
        ThemePalette::Paper,
        WindowAppearance::Light,
    );
    let (changed, _palette, custom_id) = apply_theme_appearance_to_manager(
        &mut manager,
        ThemeAppearance::Dark,
        WindowAppearance::Dark,
        Some("solarized-light"),
    );
    assert!(changed);
    assert_eq!(manager.current_theme_id(), "solarized-dark");
    assert_eq!(custom_id.as_deref(), Some("solarized"));

    // 4. The fallback will be used only if the target theme package actually does not exist. This will safely revert to the current built-in palette and clear the custom_theme_id setting.
    manager.set_theme_preference(
        ThemeAppearance::Light,
        ThemePalette::Paper,
        WindowAppearance::Light,
    );
    let (changed, palette, custom_id) = apply_theme_appearance_to_manager(
        &mut manager,
        ThemeAppearance::Dark,
        WindowAppearance::Dark,
        Some("missing-custom-pack"),
    );
    assert!(changed);
    assert_eq!(palette, ThemePalette::Paper);
    assert_eq!(manager.current_theme_id(), "paper-dark");
    assert_eq!(manager.custom_theme_id(), None);
    assert_eq!(custom_id, None);
}
