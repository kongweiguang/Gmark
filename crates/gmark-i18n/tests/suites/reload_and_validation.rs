// @author kongweiguang

use std::fs;
use std::sync::Arc;

use gmark_i18n::{
    BUILTIN_LANGUAGE_EN_US_ID, BUILTIN_LANGUAGE_ZH_CN_ID, CustomLanguagePack, I18nCatalog,
    I18nError, LanguagePack, MAX_LANGUAGE_PACK_BYTES, delete_custom_language_from_dir,
    is_valid_custom_language_id, sanitize_language_file_stem,
};
use tempfile::tempdir;

#[test]
fn reload_filters_non_pack_entries_and_detects_in_place_edits_and_deletions() {
    let root = tempdir().expect("tempdir should be created");
    let dir = root.path().join("languages");
    fs::create_dir_all(&dir).expect("language dir should be created");

    // Non-pack noise that must be silently ignored.
    fs::write(dir.join(".DS_Store"), "noise").unwrap();
    fs::write(dir.join(".tmp"), "noise").unwrap();
    fs::write(
        dir.join(".hidden.json"),
        r#"{ "id": "xx-XX", "name": "Hidden" }"#,
    )
    .unwrap();
    fs::write(dir.join("notes.txt"), "not a pack").unwrap();
    fs::write(dir.join("draft.json.tmp"), "{ broken").unwrap();
    fs::create_dir_all(dir.join("nested.json")).unwrap();

    fs::write(
        dir.join("ja-JP.json"),
        r#"{
            "id": "ja-JP",
            "name": "日本語",
            "version": "1.0.0",
            "strings": {
                "menu_file": "ファイル",
                "settings_tab": { "tab_title": "設定" }
            }
        }"#,
    )
    .unwrap();

    let mut catalog = I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_ZH_CN_ID);
    let report = catalog.reload_language_directory(&dir);
    assert!(report.content_changed);
    assert!(report.diagnostics.is_empty());
    assert_eq!(report.loaded.len(), 1);
    assert_eq!(report.loaded[0].id, "ja-JP");
    assert_eq!(report.loaded[0].version.as_deref(), Some("1.0.0"));
    assert!(!report.loaded[0].is_builtin);
    assert_eq!(catalog.custom_language_summaries(), report.loaded);

    assert!(catalog.set_language_by_id("ja-JP"));
    let generation_before = catalog.reload_generation();
    let settings_ptr_before = catalog.settings_tab_strings();

    // Reload with identical files: no change, generation and Arc pointer stay stable.
    let same_report = catalog.reload_language_directory(&dir);
    assert!(!same_report.content_changed);
    assert!(same_report.diagnostics.is_empty());
    assert_eq!(catalog.reload_generation(), generation_before);
    assert!(Arc::ptr_eq(
        &settings_ptr_before,
        &catalog.settings_tab_strings()
    ));

    // In-place edit to the SAME language id must report content_changed and refresh active strings.
    fs::write(
        dir.join("ja-JP.json"),
        r#"{
            "id": "ja-JP",
            "name": "日本語",
            "version": "1.0.1",
            "strings": {
                "menu_file": "ファイル（更新）",
                "settings_tab": { "tab_title": "環境設定" }
            }
        }"#,
    )
    .unwrap();
    let edit_report = catalog.reload_language_directory(&dir);
    assert!(edit_report.content_changed);
    assert!(edit_report.diagnostics.is_empty());
    assert!(catalog.reload_generation() > generation_before);
    assert_eq!(catalog.strings().get("menu_file"), Some("ファイル（更新）"));
    assert_eq!(
        catalog
            .settings_tab_strings()
            .get("tab_title")
            .map(String::as_str),
        Some("環境設定")
    );

    // Deleting the active custom pack removes it and falls back to the catalog's default (zh-CN).
    fs::remove_file(dir.join("ja-JP.json")).unwrap();
    let delete_report = catalog.reload_language_directory(&dir);
    assert!(delete_report.content_changed);
    assert!(delete_report.loaded.is_empty());
    assert!(catalog.custom_languages().is_empty());
    assert_eq!(catalog.current_language_id(), BUILTIN_LANGUAGE_ZH_CN_ID);
    assert_eq!(
        catalog
            .settings_tab_strings()
            .get("tab_title")
            .map(String::as_str),
        Some("设置")
    );
}

#[test]
fn reload_preserves_previous_packs_on_directory_io_error_and_reports_file_diagnostics() {
    let root = tempdir().expect("tempdir should be created");
    let dir = root.path().join("languages");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("a-first.json"),
        r#"{ "id": "fr-FR", "name": "Français A", "strings": { "menu_file": "Fichier A" } }"#,
    )
    .unwrap();
    fs::write(
        dir.join("b-dup.json"),
        r#"{ "id": "fr-FR", "name": "Français B", "strings": { "menu_file": "Fichier B" } }"#,
    )
    .unwrap();
    fs::write(
        dir.join("c-huge.json"),
        vec![b' '; MAX_LANGUAGE_PACK_BYTES + 1],
    )
    .unwrap();

    let mut catalog = I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_EN_US_ID);
    let report = catalog.reload_language_directory(&dir);
    assert!(report.content_changed);
    assert_eq!(report.loaded.len(), 1);
    assert_eq!(report.loaded[0].name, "Français A");
    assert_eq!(report.diagnostics.len(), 2);
    assert_eq!(catalog.diagnostics(), report.diagnostics.as_slice());

    // Passing a regular file as the directory triggers a non-NotFound error and preserves state.
    let not_a_dir = root.path().join("file-not-dir");
    fs::write(&not_a_dir, "hello").unwrap();
    let err_report = catalog.reload_language_directory(&not_a_dir);
    assert!(!err_report.content_changed);
    assert_eq!(err_report.diagnostics.len(), 1);
    assert_eq!(err_report.diagnostics[0].path, not_a_dir);
    assert_eq!(catalog.custom_languages().len(), 1);
    assert_eq!(catalog.custom_languages()[0].id, "fr-FR");

    // A missing directory clears previously installed custom packs.
    let missing = root.path().join("does-not-exist");
    let missing_report = catalog.reload_language_directory(&missing);
    assert!(missing_report.content_changed);
    assert!(missing_report.diagnostics.is_empty());
    assert!(catalog.custom_languages().is_empty());
}

#[cfg(unix)]
#[test]
fn reload_and_read_ignore_and_reject_symlinks() {
    use std::os::unix::fs::symlink;

    let root = tempdir().unwrap();
    let dir = root.path().join("languages");
    fs::create_dir_all(&dir).unwrap();
    let external = root.path().join("external.json");
    fs::write(&external, r#"{ "id": "de-DE", "name": "Deutsch" }"#).unwrap();
    let link = dir.join("de-DE.json");
    symlink(&external, &link).unwrap();

    let mut catalog = I18nCatalog::default();
    let report = catalog.reload_language_directory(&dir);
    assert!(report.loaded.is_empty());
    assert!(report.diagnostics.is_empty());
    assert!(matches!(
        CustomLanguagePack::from_file(&link),
        Err(I18nError::NotRegularFile { .. })
    ));
}

#[test]
fn strict_id_and_file_stem_validation_enforce_safety_rules() {
    assert!(is_valid_custom_language_id("ja-JP"));
    assert!(is_valid_custom_language_id("pt_BR"));
    assert!(is_valid_custom_language_id("x-custom.v1"));
    assert!(is_valid_custom_language_id(&format!("a{}", "b".repeat(63))));

    for invalid in [
        "",
        " ",
        "ja JP",
        "../escape",
        "a..b",
        "ja-JP.",
        ".ja-JP",
        "-ja-JP",
        "_ja-JP",
        "123-456",
        "CON",
        "con",
        "PRN",
        "AUX",
        "NUL",
        "COM1",
        "com9",
        "LPT1",
        "lpt9",
        "con.test",
        "zh-CN",
        "en-US",
        "zh-cn",
        "en-us",
    ] {
        assert!(
            !is_valid_custom_language_id(invalid),
            "expected '{invalid}' to be rejected"
        );
    }

    let overlong = format!("a{}", "b".repeat(64));
    assert_eq!(overlong.len(), 65);
    assert!(!is_valid_custom_language_id(&overlong));

    assert_eq!(sanitize_language_file_stem("ja-JP"), "ja-JP");
    assert_eq!(sanitize_language_file_stem("a..b"), "a.b");
    assert_eq!(sanitize_language_file_stem("a..."), "a");
    assert_eq!(sanitize_language_file_stem("CON"), "lang_CON");
    assert_eq!(sanitize_language_file_stem("nul.pack"), "lang_nul.pack");
    assert_eq!(sanitize_language_file_stem("..."), "custom");

    let long_stem = sanitize_language_file_stem(&"a".repeat(120));
    assert!(long_stem.len() <= 64);

    let utf8_long_stem = sanitize_language_file_stem(&"日".repeat(40));
    assert!(utf8_long_stem.len() <= 64);
    assert!(!utf8_long_stem.is_empty());

    let builtin_lower = CustomLanguagePack::from_json(r#"{ "id": "en-us", "name": "Override" }"#)
        .expect_err("case-variant built-in id should be rejected");
    assert!(matches!(
        builtin_lower,
        I18nError::BuiltinLanguageOverride { .. }
    ));
}

#[test]
fn atomic_write_replaces_existing_file_and_cleans_stale_jsonc() {
    let root = tempdir().unwrap();
    let dir = root.path().join("languages");
    fs::create_dir_all(&dir).unwrap();

    let stale_jsonc = dir.join("pt-BR.jsonc");
    fs::write(
        &stale_jsonc,
        "{\n  // old comment\n  \"id\": \"pt-BR\",\n  \"name\": \"Old\"\n}",
    )
    .unwrap();

    let pack = CustomLanguagePack::from_json(
        r#"{ "id": "pt-BR", "name": "Português", "strings": { "menu_file": "Arquivo" } }"#,
    )
    .unwrap();
    let written = pack.write_to_directory(&dir).unwrap();
    assert_eq!(
        fs::canonicalize(&written).unwrap(),
        fs::canonicalize(dir.join("pt-BR.json")).unwrap()
    );
    assert!(written.is_file());
    assert!(!stale_jsonc.exists());

    // No stray .tmp files left behind.
    let entries: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["pt-BR.json".to_owned()]);
}

#[test]
fn export_and_delete_round_trip() {
    let root = tempdir().unwrap();
    let dir = root.path().join("languages");
    fs::create_dir_all(&dir).unwrap();

    let mut catalog = I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_EN_US_ID);
    let builtin_json = catalog.export_active_language_json().unwrap();
    let reparsed_builtin = LanguagePack::from_json(&builtin_json).unwrap();
    assert_eq!(reparsed_builtin.id, BUILTIN_LANGUAGE_EN_US_ID);
    assert_eq!(reparsed_builtin.strings.get("menu_file"), Some("File"));

    assert!(matches!(
        catalog.export_language_json("no-such-lang"),
        Err(I18nError::LanguageNotFound { .. })
    ));

    let custom = CustomLanguagePack::from_json(
        r#"{
            "id": "ko-KR",
            "name": "한국어",
            "author": "Tester",
            "strings": {
                "menu_file": "파일",
                "settings_tab": { "tab_title": "설정" }
            }
        }"#,
    )
    .unwrap();
    catalog.upsert_custom_language(custom.into_pack()).unwrap();
    let exported = catalog.export_language_json("ko-KR").unwrap();
    let reimported = CustomLanguagePack::from_json(&exported).unwrap();
    assert_eq!(reimported.pack().id, "ko-KR");
    assert_eq!(reimported.pack().author.as_deref(), Some("Tester"));
    assert_eq!(reimported.pack().strings.get("menu_file"), Some("파일"));

    // Write under a non-matching filename to verify deletion matches declared id too.
    fs::write(dir.join("custom_name.jsonc"), exported).unwrap();
    // Write a corrupt file whose stem matches the id; deletion must NOT blindly trust filename stem.
    fs::write(dir.join("ko-KR.json"), "{ invalid").unwrap();

    assert!(matches!(
        delete_custom_language_from_dir(&dir, "en-US"),
        Err(I18nError::BuiltinLanguageOverride { .. })
    ));
    assert!(matches!(
        delete_custom_language_from_dir(&dir, "en-us"),
        Err(I18nError::BuiltinLanguageOverride { .. })
    ));
    assert!(matches!(
        delete_custom_language_from_dir(&dir, "../evil"),
        Err(I18nError::InvalidLanguageId { .. })
    ));

    assert!(delete_custom_language_from_dir(&dir, "ko-KR").unwrap());
    assert!(!dir.join("custom_name.jsonc").exists());
    assert!(
        dir.join("ko-KR.json").exists(),
        "corrupt file with unverified declared id must not be deleted by filename stem alone"
    );
    assert!(!delete_custom_language_from_dir(&dir, "ko-KR").unwrap());
}

#[test]
fn delete_custom_language_uses_loaded_source_path_and_protects_swapped_and_sibling_files() {
    let root = tempdir().unwrap();
    let dir = root.path().join("languages");
    fs::create_dir_all(&dir).unwrap();

    // Adversarial swap: personal.json declares "work-lang", work-lang.json declares "personal-lang".
    fs::write(
        dir.join("personal.json"),
        r#"{ "id": "work-lang", "name": "Work Lang" }"#,
    )
    .unwrap();
    fs::write(
        dir.join("work-lang.json"),
        r#"{ "id": "personal-lang", "name": "Personal Lang" }"#,
    )
    .unwrap();

    let mut catalog = I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_EN_US_ID);
    catalog.reload_language_directory(&dir);
    assert_eq!(
        catalog.custom_language_source_path("work-lang"),
        Some(dir.join("personal.json").as_path())
    );
    assert!(catalog.delete_custom_language("work-lang", &dir).unwrap());
    assert!(!dir.join("personal.json").exists());
    assert!(
        dir.join("work-lang.json").exists(),
        "work-lang.json declaring 'personal-lang' must stay untouched"
    );

    // Tamper test: rewriting loaded file's declared id causes delete to refuse.
    fs::write(
        dir.join("work-lang.json"),
        r#"{ "id": "other-lang", "name": "Other Lang" }"#,
    )
    .unwrap();
    assert!(
        catalog
            .delete_custom_language("personal-lang", &dir)
            .is_err()
    );
    assert!(dir.join("work-lang.json").exists());

    // Sibling cleanup safety: pt-BR.jsonc declaring a different id must survive writing pt-BR.json.
    fs::write(
        dir.join("pt-BR.jsonc"),
        r#"{ "id": "unrelated-lang", "name": "Unrelated" }"#,
    )
    .unwrap();
    let pack = CustomLanguagePack::from_json(r#"{ "id": "pt-BR", "name": "Português" }"#).unwrap();
    let written = pack.write_to_directory(&dir).unwrap();
    assert!(written.exists());
    assert!(
        dir.join("pt-BR.jsonc").exists(),
        "sibling .jsonc declaring a different id must not be deleted"
    );
}

#[test]
fn settings_tab_strings_are_exposed_for_builtin_and_custom_packs() {
    let mut catalog = I18nCatalog::new_with_language_id(BUILTIN_LANGUAGE_EN_US_ID);
    assert_eq!(
        catalog
            .strings_for_group("settings_tab")
            .and_then(|map| map.get("tab_title"))
            .map(String::as_str),
        Some("Settings")
    );
    assert_eq!(
        catalog
            .settings_tab_strings_for(BUILTIN_LANGUAGE_ZH_CN_ID)
            .and_then(|map| map.get("tab_title").cloned()),
        Some("设置".to_owned())
    );
    assert!(catalog.settings_tab_strings_for("missing").is_none());

    let pack = CustomLanguagePack::from_json(
        r#"{
            "id": "es-ES",
            "name": "Español",
            "strings": {
                "settings_tab": { "tab_title": "Ajustes" }
            }
        }"#,
    )
    .unwrap();
    catalog.upsert_custom_language(pack.into_pack()).unwrap();

    let es_settings = catalog
        .settings_tab_strings_for("es-ES")
        .expect("es-ES settings_tab should resolve");
    assert_eq!(
        es_settings.get("tab_title").map(String::as_str),
        Some("Ajustes")
    );
    // Untranslated key falls back to built-in English.
    assert_eq!(
        es_settings.get("nav_appearance").map(String::as_str),
        Some("Appearance & Themes")
    );

    assert!(catalog.set_language_by_id("es-ES"));
    assert_eq!(
        catalog
            .settings_tab_strings()
            .get("tab_title")
            .map(String::as_str),
        Some("Ajustes")
    );
}
