// @author kongweiguang

use std::fs;
use std::path::Path;

use gmark_config::{
    MAX_PACK_BYTES, MAX_SNIPPET_ID_BYTES, MAX_SNIPPETS_PER_PACK, PACK_SCHEMA_VERSION, SnippetPack,
    SnippetRegistry, SnippetScope, SnippetSpec, expand_snippet_body,
};
use tempfile::TempDir;

fn sample_snippet(id: &str, scopes: Vec<SnippetScope>, body: &str) -> SnippetSpec {
    SnippetSpec {
        id: id.to_owned(),
        title: format!("Title {id}"),
        description: Some("Sample description".to_owned()),
        aliases: vec![
            "alias-a".to_owned(),
            " alias-a ".to_owned(),
            "alias-b".to_owned(),
        ],
        scopes,
        languages: Vec::new(),
        body: body.to_owned(),
        icon: Some("code-2".to_owned()),
    }
}

fn sample_pack(id: &str, snippets: Vec<SnippetSpec>) -> SnippetPack {
    SnippetPack {
        schema_version: PACK_SCHEMA_VERSION,
        id: id.to_owned(),
        name: format!("Pack {id}"),
        author: Some("tester".to_owned()),
        description: Some("Unit test pack".to_owned()),
        snippets,
    }
}

fn write_json(path: &Path, pack: &SnippetPack) {
    let text = serde_json::to_string_pretty(pack).expect("serialize pack JSON");
    fs::write(path, text).expect("write JSON pack");
}

fn write_toml(path: &Path, pack: &SnippetPack) {
    let text = toml::to_string_pretty(pack).expect("serialize pack TOML");
    fs::write(path, text).expect("write TOML pack");
}

#[test]
fn parses_and_normalizes_json_and_toml_packs() {
    let temp = TempDir::new().expect("tempdir");

    let mut json_spec = sample_snippet(
        "callout",
        vec![SnippetScope::Markdown, SnippetScope::Markdown],
        "> [!NOTE]\r\n> ${1:内容}\r\n",
    );
    json_spec.languages = vec![" Rust ".to_owned(), "rust".to_owned(), "Python".to_owned()];
    let json_path = temp.path().join("alpha.json");
    write_json(&json_path, &sample_pack("alpha-pack", vec![json_spec]));

    let toml_path = temp.path().join("beta.toml");
    write_toml(
        &toml_path,
        &sample_pack(
            "beta-pack",
            vec![sample_snippet("eq", vec![SnippetScope::Typst], "$ $0 $")],
        ),
    );

    let parsed_json = SnippetRegistry::validate_pack_file(&json_path).expect("valid json pack");
    let spec = &parsed_json.snippets[0];
    assert_eq!(spec.body, "> [!NOTE]\n> ${1:内容}\n");
    assert_eq!(spec.scopes, vec![SnippetScope::Markdown]);
    assert_eq!(spec.aliases, vec!["alias-a", "alias-b"]);
    assert_eq!(spec.languages, vec!["rust", "python"]);

    let parsed_toml = SnippetRegistry::validate_pack_file(&toml_path).expect("valid toml pack");
    assert_eq!(parsed_toml.id, "beta-pack");
    assert_eq!(parsed_toml.collected_scopes(), vec![SnippetScope::Typst]);
}

#[test]
fn rejects_invalid_schema_ids_counts_duplicates_and_sizes() {
    let temp = TempDir::new().expect("tempdir");

    // Wrong schema_version
    let mut bad_version = sample_pack(
        "bad-ver",
        vec![sample_snippet("a", vec![SnippetScope::Markdown], "x")],
    );
    bad_version.schema_version = PACK_SCHEMA_VERSION + 1;
    let p = temp.path().join("bad-ver.json");
    write_json(&p, &bad_version);
    assert!(SnippetRegistry::validate_pack_file(&p).is_err());

    // Invalid pack id (traversal & Windows reserved name)
    for bad_id in ["", "../escape", "CON", "bad/id", "a..b"] {
        let pack = sample_pack(
            bad_id,
            vec![sample_snippet("a", vec![SnippetScope::Markdown], "x")],
        );
        let p = temp.path().join("bad-id.json");
        write_json(&p, &pack);
        assert!(
            SnippetRegistry::validate_pack_file(&p).is_err(),
            "expected pack id '{bad_id}' to be rejected"
        );
    }

    // Empty pack name
    let mut bad_name = sample_pack("bad-name", vec![]);
    bad_name.name = "   ".to_owned();
    let p = temp.path().join("bad-name.json");
    write_json(&p, &bad_name);
    assert!(SnippetRegistry::validate_pack_file(&p).is_err());

    // Too many snippets
    let many: Vec<SnippetSpec> = (0..=MAX_SNIPPETS_PER_PACK)
        .map(|i| sample_snippet(&format!("s{i}"), vec![SnippetScope::Markdown], "body"))
        .collect();
    let p = temp.path().join("too-many.json");
    write_json(&p, &sample_pack("too-many", many));
    assert!(SnippetRegistry::validate_pack_file(&p).is_err());

    // Duplicate local snippet id
    let dup = sample_pack(
        "dup-pack",
        vec![
            sample_snippet("same", vec![SnippetScope::Markdown], "one"),
            sample_snippet("same", vec![SnippetScope::Typst], "two"),
        ],
    );
    let p = temp.path().join("dup.json");
    write_json(&p, &dup);
    assert!(SnippetRegistry::validate_pack_file(&p).is_err());

    // Invalid local snippet id, title, scopes, body, icon
    let overlong_id = "a".repeat(MAX_SNIPPET_ID_BYTES + 1);
    let invalid_specs = vec![
        sample_snippet("", vec![SnippetScope::Markdown], "ok"),
        sample_snippet(&overlong_id, vec![SnippetScope::Markdown], "ok"),
        sample_snippet("bad id", vec![SnippetScope::Markdown], "ok"),
        sample_snippet("bad/id", vec![SnippetScope::Markdown], "ok"),
        sample_snippet("empty-scope", vec![], "ok"),
        sample_snippet("empty-body", vec![SnippetScope::Markdown], ""),
        SnippetSpec {
            title: "   ".to_owned(),
            ..sample_snippet("empty-title", vec![SnippetScope::Markdown], "ok")
        },
        SnippetSpec {
            icon: Some("bad icon!".to_owned()),
            ..sample_snippet("bad-icon", vec![SnippetScope::Markdown], "ok")
        },
    ];
    for (idx, spec) in invalid_specs.into_iter().enumerate() {
        let p = temp.path().join(format!("invalid-{idx}.json"));
        write_json(&p, &sample_pack("valid-pack", vec![spec]));
        assert!(
            SnippetRegistry::validate_pack_file(&p).is_err(),
            "expected invalid spec #{idx} to fail"
        );
    }

    // Oversized file
    let oversized_path = temp.path().join("huge.json");
    fs::write(&oversized_path, vec![b' '; MAX_PACK_BYTES + 1]).expect("write oversized");
    let err = SnippetRegistry::validate_pack_file(&oversized_path)
        .expect_err("oversized file should fail");
    assert!(err.to_string().contains("maximum size"));

    // Unsupported extension & invalid UTF-8
    let txt_path = temp.path().join("note.txt");
    fs::write(&txt_path, "{}").expect("write txt");
    assert!(SnippetRegistry::validate_pack_file(&txt_path).is_err());

    let bad_utf8 = temp.path().join("bad-utf8.json");
    fs::write(&bad_utf8, [0xFF, 0xFE, 0xFD]).expect("write invalid utf-8");
    assert!(SnippetRegistry::validate_pack_file(&bad_utf8).is_err());
}

#[test]
fn reload_replaces_deterministically_ignores_noise_and_preserves_on_dir_error() {
    let temp = TempDir::new().expect("tempdir");
    let missing = temp.path().join("does-not-exist");

    let mut registry = SnippetRegistry::new();
    let report = registry.reload_from_dir(&missing);
    assert_eq!(report.loaded_packs, 0);
    assert_eq!(report.loaded_snippets, 0);
    assert!(report.diagnostics.is_empty());
    assert!(!report.preserved_previous);

    let dir = temp.path().join("snippets");
    fs::create_dir_all(&dir).expect("create dir");
    fs::create_dir_all(dir.join("nested.json")).expect("create subdir named .json");
    fs::write(dir.join("ignored.txt"), "not a pack").expect("write txt");
    fs::write(dir.join("broken.json"), "{not json").expect("write broken");
    fs::write(dir.join("huge.toml"), vec![b'a'; MAX_PACK_BYTES + 10]).expect("write huge");

    // Duplicate pack id across two files: lexicographically first ("a-first.json") wins.
    write_json(
        &dir.join("a-first.json"),
        &sample_pack(
            "shared-id",
            vec![sample_snippet("one", vec![SnippetScope::Markdown], "1")],
        ),
    );
    write_toml(
        &dir.join("b-second.toml"),
        &sample_pack(
            "shared-id",
            vec![sample_snippet("two", vec![SnippetScope::Markdown], "2")],
        ),
    );
    write_toml(
        &dir.join("c-extra.toml"),
        &sample_pack(
            "extra-pack",
            vec![sample_snippet("three", vec![SnippetScope::Typst], "3")],
        ),
    );

    let report = registry.reload_from_dir(&dir);
    assert!(!report.preserved_previous);
    assert_eq!(report.loaded_packs, 2);
    assert_eq!(report.loaded_snippets, 2);
    // broken.json, huge.toml, b-second.toml (dup), nested.json (not a regular file)
    assert_eq!(report.diagnostics.len(), 4);
    assert!(registry.get("shared-id/one").is_some());
    assert!(registry.get("shared-id/two").is_none());
    assert!(registry.get("extra-pack/three").is_some());
    assert_eq!(registry.diagnostics().len(), 4);

    let broken_diag = registry
        .diagnostics()
        .iter()
        .find(|d| d.path.ends_with("broken.json"))
        .expect("broken.json diagnostic");
    assert!(
        !broken_diag.message.contains(&dir.display().to_string()),
        "diagnostic message must not duplicate full path: {}",
        broken_diag.message
    );
    assert!(
        broken_diag.message.contains("key must be a string"),
        "diagnostic message should preserve underlying JSON parse error: {}",
        broken_diag.message
    );

    // Directory-level IO error (passing a regular file as dir) preserves previous valid state.
    let not_a_dir = temp.path().join("regular-file");
    fs::write(&not_a_dir, "hello").expect("write file");
    let err_report = registry.reload_from_dir(&not_a_dir);
    assert!(err_report.preserved_previous);
    assert_eq!(err_report.loaded_packs, 2);
    assert_eq!(err_report.loaded_snippets, 2);
    assert_eq!(err_report.diagnostics.len(), 1);
    assert!(registry.get("shared-id/one").is_some());

    // Removing a file and reloading performs a true full replace.
    fs::remove_file(dir.join("c-extra.toml")).expect("remove extra");
    let replaced = registry.reload_from_dir(&dir);
    assert!(!replaced.preserved_previous);
    assert_eq!(replaced.loaded_packs, 1);
    assert!(registry.get("extra-pack/three").is_none());
}

#[test]
fn scopes_and_language_filtering_work_correctly() {
    let temp = TempDir::new().expect("tempdir");
    let dir = temp.path().join("snippets");
    fs::create_dir_all(&dir).expect("create dir");

    let mut rust_only = sample_snippet("fn", vec![SnippetScope::Source], "fn ${1:name}() {}");
    rust_only.languages = vec!["RUST".to_owned(), "rs".to_owned()];
    let any_source = sample_snippet(
        "todo",
        vec![SnippetScope::Source, SnippetScope::Markdown],
        "TODO: $0",
    );
    let typst_only = sample_snippet("fig", vec![SnippetScope::Typst], "#figure[$0]");

    write_json(
        &dir.join("lang.json"),
        &sample_pack("lang-pack", vec![rust_only, any_source, typst_only]),
    );

    let mut registry = SnippetRegistry::new();
    registry.reload_from_dir(&dir);

    assert_eq!(registry.all_entries().len(), 3);
    assert_eq!(
        registry
            .entries_for_scope(SnippetScope::Markdown, None)
            .len(),
        1
    );
    assert_eq!(
        registry.entries_for_scope(SnippetScope::Typst, None).len(),
        1
    );

    let rust_entries = registry.entries_for_scope(SnippetScope::Source, Some("Rust"));
    let rust_ids: Vec<&str> = rust_entries
        .iter()
        .map(|e| e.qualified_id.as_str())
        .collect();
    assert_eq!(rust_ids, vec!["lang-pack/fn", "lang-pack/todo"]);

    let py_entries = registry.entries_for_scope(SnippetScope::Source, Some("python"));
    let py_ids: Vec<&str> = py_entries.iter().map(|e| e.qualified_id.as_str()).collect();
    assert_eq!(py_ids, vec!["lang-pack/todo"]);

    let none_entries = registry.entries_for_scope(SnippetScope::Source, None);
    let none_ids: Vec<&str> = none_entries
        .iter()
        .map(|e| e.qualified_id.as_str())
        .collect();
    assert_eq!(none_ids, vec!["lang-pack/todo"]);
}

#[test]
fn import_export_delete_round_trip_cleans_alternate_extension() {
    let temp = TempDir::new().expect("tempdir");
    let src_dir = temp.path().join("src");
    let dest_dir = temp.path().join("dest");
    fs::create_dir_all(&src_dir).expect("create src");

    let json_src = src_dir.join("my-pack.json");
    write_json(
        &json_src,
        &sample_pack(
            "my-pack",
            vec![sample_snippet(
                "hello",
                vec![SnippetScope::Markdown],
                "hi $0",
            )],
        ),
    );

    let toml_src = src_dir.join("renamed-input.toml");
    write_toml(
        &toml_src,
        &sample_pack(
            "my-pack",
            vec![sample_snippet(
                "world",
                vec![SnippetScope::Typst],
                "world $0",
            )],
        ),
    );

    let mut registry = SnippetRegistry::new();

    // Import JSON creates dest dir and stores my-pack.json.
    let summary_json = registry
        .import_pack_file(&json_src, &dest_dir)
        .expect("import json");
    assert_eq!(summary_json.id, "my-pack");
    assert_eq!(summary_json.snippet_count, 1);
    assert!(dest_dir.join("my-pack.json").exists());
    assert!(registry.get("my-pack/hello").is_some());

    // Import TOML for same id writes my-pack.toml and deletes stale my-pack.json.
    let summary_toml = registry
        .import_pack_file(&toml_src, &dest_dir)
        .expect("import toml");
    assert_eq!(summary_toml.id, "my-pack");
    assert_eq!(summary_toml.path, dest_dir.join("my-pack.toml"));
    assert!(dest_dir.join("my-pack.toml").exists());
    assert!(!dest_dir.join("my-pack.json").exists());
    assert!(registry.get("my-pack/hello").is_none());
    assert!(registry.get("my-pack/world").is_some());

    // Export as JSON round-trips cleanly.
    let exported = registry.export_pack_json("my-pack").expect("export json");
    let reexport_path = src_dir.join("exported.json");
    fs::write(&reexport_path, exported).expect("write exported");
    let reparsed = SnippetRegistry::validate_pack_file(&reexport_path).expect("reparse exported");
    assert_eq!(reparsed.id, "my-pack");
    assert_eq!(reparsed.snippets[0].id, "world");
    assert!(registry.export_pack_json("missing-pack").is_err());

    // Delete rejects traversal and reserved names without deleting anything.
    assert!(registry.delete_pack("../my-pack", &dest_dir).is_err());
    assert!(registry.delete_pack("CON", &dest_dir).is_err());
    assert!(dest_dir.join("my-pack.toml").exists());

    // Delete valid pack removes file and reloads registry.
    assert!(registry.delete_pack("my-pack", &dest_dir).expect("delete"));
    assert!(!dest_dir.join("my-pack.toml").exists());
    assert!(registry.summaries().is_empty());
    assert!(
        !registry
            .delete_pack("my-pack", &dest_dir)
            .expect("delete again")
    );

    // Invalid import leaves registry untouched.
    let bad_src = src_dir.join("bad.json");
    fs::write(&bad_src, "{bad").expect("write bad");
    assert!(registry.import_pack_file(&bad_src, &dest_dir).is_err());
    assert!(registry.summaries().is_empty());
}

#[test]
fn expand_snippet_body_handles_tokens_utf8_and_malformed_inputs() {
    // Plain text places caret at end.
    let (out, range) = expand_snippet_body("你好🎉", "");
    assert_eq!(out, "你好🎉");
    assert_eq!(range, out.len()..out.len());

    // $SELECTION with Chinese and Emoji, plus identifier boundary protection.
    let (out, range) = expand_snippet_body("**$SELECTION**的 $SELECTION_END", "中文🚀");
    assert_eq!(out, "**中文🚀**的 $SELECTION_END");
    assert_eq!(range, out.len()..out.len());
    assert!(out.is_char_boundary(range.start) && out.is_char_boundary(range.end));

    // Placeholder precedence: smallest positive N wins over higher N and $0.
    let (out, range) = expand_snippet_body("prefix ${2:第二个} ${1:你好世界} ${0:兜底} $0", "");
    assert_eq!(out, "prefix 第二个 你好世界 兜底 ");
    assert!(out.is_char_boundary(range.start) && out.is_char_boundary(range.end));
    assert_eq!(&out[range], "你好世界");

    // Fallback to ${0:...} when no positive placeholders exist.
    let (out, range) = expand_snippet_body("🎉${0:表情🚀}$0", "");
    assert_eq!(out, "🎉表情🚀");
    assert!(out.is_char_boundary(range.start) && out.is_char_boundary(range.end));
    assert_eq!(&out[range], "表情🚀");

    // Empty placeholder yields zero-length range at exact position.
    let (out, range) = expand_snippet_body("前${1:}后", "");
    assert_eq!(out, "前后");
    assert_eq!(range, 3..3);

    // $0 caret marker (and $01 is left intact).
    let (out, range) = expand_snippet_body("中文$0后 $01", "");
    assert_eq!(out, "中文后 $01");
    assert_eq!(range, 6..6);
    assert!(out.is_char_boundary(range.start));

    // Escaped $$ tokens.
    let (out, range) = expand_snippet_body("价格 $$100 $$0 $$SELECTION $$$0!", "sel");
    assert_eq!(out, "价格 $100 $0 $SELECTION $!");
    let bang_pos = out.len() - 1;
    assert_eq!(range, bang_pos..bang_pos);

    // Malformed tokens never panic or loop infinitely and preserve subsequent tokens.
    let cases = [
        ("${", "${"),
        ("${abc:foo}", "${abc:foo}"),
        ("${1}", "${1}"),
        ("${1:unclosed", "${1:unclosed"),
        (
            "${99999999999999999999999999999:x}",
            "${99999999999999999999999999999:x}",
        ),
        ("trailing $", "trailing $"),
        ("${bad 中文🎉", "${bad 中文🎉"),
    ];
    for (input, expected) in cases {
        let (out, range) = expand_snippet_body(input, "");
        assert_eq!(out, expected);
        assert_eq!(range, out.len()..out.len());
    }

    // Valid token after malformed `${` still expands.
    let (out, range) = expand_snippet_body("${bad $SELECTION ${1:完成}", "已选");
    assert_eq!(out, "${bad 已选 完成");
    assert_eq!(&out[range], "完成");
}

#[test]
fn qualified_ids_avoid_dot_collisions_and_legacy_lookup_rejects_ambiguity() {
    let temp = TempDir::new().expect("tempdir");
    let dir = temp.path().join("snippets");
    fs::create_dir_all(&dir).expect("create dir");

    write_json(
        &dir.join("a.json"),
        &sample_pack(
            "team.docs",
            vec![sample_snippet("note", vec![SnippetScope::Markdown], "A")],
        ),
    );
    write_json(
        &dir.join("b.json"),
        &sample_pack(
            "team",
            vec![sample_snippet(
                "docs.note",
                vec![SnippetScope::Markdown],
                "B",
            )],
        ),
    );
    write_json(
        &dir.join("c.json"),
        &sample_pack(
            "solo",
            vec![sample_snippet("item", vec![SnippetScope::Markdown], "C")],
        ),
    );

    let mut registry = SnippetRegistry::new();
    let report = registry.reload_from_dir(&dir);
    assert_eq!(report.loaded_packs, 3);
    assert_eq!(report.loaded_snippets, 3);

    let a = registry
        .find_by_qualified_id("team.docs/note")
        .expect("team.docs/note");
    let b = registry
        .find_by_qualified_id("team/docs.note")
        .expect("team/docs.note");
    assert_eq!(a.qualified_id, "team.docs/note");
    assert_eq!(a.spec.body, "A");
    assert_eq!(b.qualified_id, "team/docs.note");
    assert_eq!(b.spec.body, "B");

    // Ambiguous legacy `.` lookup must return None instead of silently guessing.
    assert!(registry.find_by_qualified_id("team.docs.note").is_none());
    assert!(registry.get("team.docs.note").is_none());

    // Unambiguous legacy `.` lookup still resolves.
    let solo = registry
        .find_by_qualified_id("solo.item")
        .expect("unambiguous legacy lookup");
    assert_eq!(solo.qualified_id, "solo/item");
}

#[test]
fn delete_uses_loaded_source_path_and_verifies_declared_id_and_sibling_safety() {
    let temp = TempDir::new().expect("tempdir");
    let dir = temp.path().join("snippets");
    let staging = temp.path().join("staging");
    fs::create_dir_all(&dir).expect("create dir");
    fs::create_dir_all(&staging).expect("create staging");

    // Adversarial swap: personal.json declares "work", work.json declares "personal".
    write_json(
        &dir.join("personal.json"),
        &sample_pack(
            "work",
            vec![sample_snippet("w", vec![SnippetScope::Markdown], "work")],
        ),
    );
    write_json(
        &dir.join("work.json"),
        &sample_pack(
            "personal",
            vec![sample_snippet(
                "p",
                vec![SnippetScope::Markdown],
                "personal",
            )],
        ),
    );

    let mut registry = SnippetRegistry::new();
    registry.reload_from_dir(&dir);

    assert!(registry.delete_pack("work", &dir).expect("delete work"));
    assert!(
        !dir.join("personal.json").exists(),
        "personal.json (declaring id 'work') must be deleted"
    );
    assert!(
        dir.join("work.json").exists(),
        "work.json (declaring id 'personal') must stay untouched"
    );
    assert!(registry.get("personal/p").is_some());
    assert!(registry.get("work/w").is_none());

    // Tamper test: rewriting loaded file to declare a different id causes delete to refuse.
    write_json(
        &dir.join("work.json"),
        &sample_pack(
            "renamed-id",
            vec![sample_snippet("r", vec![SnippetScope::Markdown], "r")],
        ),
    );
    assert!(
        registry.delete_pack("personal", &dir).is_err(),
        "must refuse to delete file whose declared id no longer matches"
    );
    assert!(dir.join("work.json").exists());

    // Sibling cleanup safety: importing dual.toml must NOT remove dual.json if it declares another id.
    write_json(
        &dir.join("dual.json"),
        &sample_pack(
            "foreign-pack",
            vec![sample_snippet("f", vec![SnippetScope::Markdown], "f")],
        ),
    );
    let dual_toml_src = staging.join("dual.toml");
    write_toml(
        &dual_toml_src,
        &sample_pack(
            "dual",
            vec![sample_snippet("d", vec![SnippetScope::Markdown], "d")],
        ),
    );
    registry
        .import_pack_file(&dual_toml_src, &dir)
        .expect("import dual.toml");
    assert!(dir.join("dual.toml").exists());
    assert!(
        dir.join("dual.json").exists(),
        "sibling file declaring a different id must not be deleted"
    );
}
