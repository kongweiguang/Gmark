// @author kongweiguang

//! Regression testing for font stack expansion, font weight suffix parsing, and filtering.

use super::*;

#[test]
fn font_stack_expands_concrete_families_and_strips_generic_keywords() {
    let raw = "Liga SFMono Nerd Font, 'LXGW WenKai Mono Medium', monospace";
    assert_eq!(
        parse_font_family_list(raw),
        vec!["Liga SFMono Nerd Font", "LXGW WenKai Mono Medium"]
    );

    let cn_raw = "Liga SFMono Nerd Font，\"LXGW WenKai Mono Medium\"，ui-monospace，sans-serif";
    assert_eq!(
        parse_font_family_list(cn_raw),
        vec!["Liga SFMono Nerd Font", "LXGW WenKai Mono Medium"]
    );

    let body = default_body_font_families(Some(raw));
    assert_eq!(
        &body[..2],
        &["Liga SFMono Nerd Font", "LXGW WenKai Mono Medium"]
    );
    assert!(
        !body
            .iter()
            .any(|name| name.eq_ignore_ascii_case("monospace")),
        "generic CSS keyword must not leak into Typst body font list: {body:?}"
    );

    let mono = default_mono_font_families(Some(raw));
    assert_eq!(
        &mono[..2],
        &["Liga SFMono Nerd Font", "LXGW WenKai Mono Medium"]
    );
    assert_eq!(
        format_typst_font_list(&mono[..2]),
        "(\"Liga SFMono Nerd Font\", \"LXGW WenKai Mono Medium\")"
    );
}

#[test]
fn parse_font_family_list_deduplicates_and_strips_controls_and_quotes() {
    let raw = "  'Fira\tCode' , , \"firacode\", monospace, cursive, fantasy, 'LXGW\nWenKai' ";
    assert_eq!(parse_font_family_list(raw), vec!["FiraCode", "LXGWWenKai"]);
}

#[test]
fn filter_available_families_keeps_installed_or_falls_back_to_first_preferred() {
    let fonts = shared_fonts();

    let with_installed = fonts.available_body_font_families(Some(
        "Missing First Font, Libertinus Serif, Missing Second Font, monospace",
    ));
    assert!(with_installed.iter().any(|f| f == "Libertinus Serif"));
    assert!(!with_installed.iter().any(|f| f == "Missing First Font"));
    assert!(!with_installed.iter().any(|f| f == "Missing Second Font"));

    let none_installed = fonts.available_mono_font_families(Some(
        "GmarkMissingPrimaryFont, GmarkMissingSecondaryFont, monospace",
    ));
    assert_eq!(
        none_installed.first().map(String::as_str),
        Some("GmarkMissingPrimaryFont")
    );
    assert!(
        !none_installed
            .iter()
            .any(|f| f == "GmarkMissingSecondaryFont")
    );
}

#[test]
fn resolve_family_name_maps_weight_suffixed_entries_to_canonical_families() {
    let fonts = shared_fonts();

    assert_eq!(
        fonts
            .resolve_family_name("Libertinus Serif Medium")
            .as_deref(),
        Some("Libertinus Serif")
    );
    assert_eq!(
        fonts
            .resolve_family_name("'DejaVu Sans Mono Bold'")
            .as_deref(),
        Some("DejaVu Sans Mono")
    );
    assert_eq!(
        fonts
            .resolve_family_name("Libertinus Serif Bold Italic")
            .as_deref(),
        Some("Libertinus Serif")
    );
    assert_eq!(fonts.resolve_family_name("GmarkNonExistentFont Bold"), None);

    let stack = "Libertinus Serif Medium, 'DejaVu Sans Mono Bold'";
    let body = fonts.available_body_font_families(Some(stack));
    assert_eq!(
        &body[..2],
        &["Libertinus Serif", "DejaVu Sans Mono"],
        "body families should retain resolved canonical names in order: {body:?}"
    );
    let mono = fonts.available_mono_font_families(Some(stack));
    assert_eq!(
        &mono[..2],
        &["Libertinus Serif", "DejaVu Sans Mono"],
        "mono families should retain resolved canonical names in order: {mono:?}"
    );

    let mixed = fonts.available_body_font_families(Some(
        "Libertinus Serif, 'DejaVu Sans Mono Medium', Libertinus Serif Medium",
    ));
    assert_eq!(
        &mixed[..2],
        &["Libertinus Serif", "DejaVu Sans Mono"],
        "mixed stack should keep resolved secondary and deduplicate same canonical base: {mixed:?}"
    );
    assert_eq!(
        mixed
            .iter()
            .filter(|f| f.as_str() == "Libertinus Serif")
            .count(),
        1
    );
}

#[cfg(windows)]
#[test]
fn workspace_local_fonts_rejects_ntfs_junction_fonts_dir() {
    let outer = tempfile::tempdir().expect("outer tempdir");
    let external_fonts = outer.path().join("external_fonts");
    fs::create_dir_all(&external_fonts).expect("external fonts dir");
    fs::write(external_fonts.join("dummy.ttf"), b"not-a-real-font").expect("dummy font");

    let workspace = outer.path().join("workspace");
    fs::create_dir_all(&workspace).expect("workspace");
    let junction = workspace.join("fonts");
    let created = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&external_fonts)
        .output()
        .is_ok_and(|out| out.status.success());
    if !created {
        return;
    }

    let canonical_root = fs::canonicalize(&workspace).expect("canonical root");
    let loaded = load_workspace_local_fonts(&canonical_root);
    assert!(
        loaded.is_empty(),
        "project font loader must ignore junctioned fonts directory"
    );
}
