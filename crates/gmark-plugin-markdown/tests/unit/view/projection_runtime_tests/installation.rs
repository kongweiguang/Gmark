// @author kongweiguang

use super::*;

#[gpui::test]
fn large_result_install_is_staged_in_bounded_batches_and_preserves_unchanged_entities(
    cx: &mut TestAppContext,
) {
    let mut source = String::new();
    for index in 0..100 {
        if index > 0 {
            source.push_str("\n\n");
        }
        source.push_str(&format!("Paragraph {index}"));
    }
    source.push('\n');
    let (dir, view, vcx) = open_view(&source, cx);
    let first_entity_id = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .first()
            .expect("first block")
            .entity
            .entity_id()
    });
    replace_document_range(
        &view,
        source.len() as u64..source.len() as u64,
        "\n\nTail added\n",
        vcx,
    );
    let (initial_pending, initial_batches) = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.sync_from_shared_document(cx));
            (
                view.projection_staged_install_pending(),
                view.projection_staged_install_batches(),
            )
        })
    });
    assert!(initial_pending, "大结果安装必须留待后续分帧批次");
    assert_eq!(initial_batches, 1, "首批只允许一个有界批次");
    vcx.run_until_parked();
    for _ in 0..16 {
        let done = vcx.read(|cx| !view.read(cx).projection_staged_install_pending());
        if done {
            break;
        }
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.poll_staged_projection_install(cx));
        });
    }
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.projection_staged_install_pending());
        assert!(view_ref.projection_staged_install_batches() >= 3);
        assert_eq!(
            view_ref.prepared_projection_revision(),
            Some(view_ref.document().revision())
        );
        assert_eq!(
            view_ref
                .tree()
                .visible_blocks()
                .first()
                .expect("first block")
                .entity
                .entity_id(),
            first_entity_id
        );
        assert!(view_ref.tree().markdown_text(cx).contains("Paragraph 99"));
        assert!(view_ref.tree().markdown_text(cx).contains("Tail added"));
    });
    drop(dir);
}

#[gpui::test]
fn stable_identity_and_line_contract_survive_projection_reconcile(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Alpha\n\nBeta\n", cx);
    let (entity_id, record_id, descriptor) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        let entity = view_ref.tree().visible_blocks()[0].entity.clone();
        let entity_id = entity.entity_id();
        let identity = view_ref
            .stable_block_identity(entity_id)
            .expect("stable identity");
        let descriptor = view_ref.source_line_descriptor(2).expect("line descriptor");
        (entity_id, identity.record_id, descriptor)
    });
    assert_eq!(descriptor.zero_based_line, 2);
    assert!(descriptor.entity_id.is_some());
    assert_eq!(descriptor.root_index, Some(1));
    let beta_id = descriptor.entity_id.expect("beta entity");
    let beta_start = vcx.read(|cx| {
        view.read(cx)
            .document()
            .text()
            .find("Beta")
            .expect("beta start") as u64
    });
    replace_document_range(&view, beta_start + 4..beta_start + 4, "2", vcx);
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let identity = view_ref
            .stable_block_identity(entity_id)
            .expect("identity after reconcile");
        assert_eq!(identity.record_id, record_id);
        assert_eq!(
            view_ref
                .stable_block_entity_by_record_id(record_id)
                .expect("entity by record id")
                .entity_id(),
            entity_id
        );
        let beta_entity = view_ref
            .tree()
            .block_entity_by_id(beta_id)
            .expect("beta entity preserved");
        assert_eq!(beta_entity.read(cx).display_text(), "Beta2");
        let updated = view_ref.source_line_descriptor(2).expect("updated line");
        assert_eq!(updated.entity_id, Some(beta_id));
        assert!(
            view_ref
                .projection_entry_root_range(updated.entry_index)
                .is_some()
        );
    });
}

/// When an identical paragraph is inserted before the active paragraph, the old entity must follow the original source range mapped through the offset chain and must not be assigned to the inserted block.
#[gpui::test]
fn duplicate_insert_before_active_block_keeps_original_entity(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Same\n\nTail\n", cx);
    let first_id = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .first()
            .expect("first")
            .entity
            .entity_id()
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.set_active_block_id(Some(first_id), cx));
    });
    replace_document_range(&view, 0..0, "Same\n\n", vcx);
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let visible = view_ref.tree().visible_blocks();
        assert_eq!(visible.len(), 3);
        assert_ne!(visible[0].entity.entity_id(), first_id);
        assert_eq!(visible[1].entity.entity_id(), first_id);
        assert_eq!(visible[1].entity.read(cx).display_text(), "Same");
        assert_eq!(visible[2].entity.read(cx).display_text(), "Tail");
        assert_eq!(view_ref.active_block_id(), Some(first_id));
    });
}

/// Editing the old tree during frame-by-frame installation must commit safely without entering pending recovery; subsequent new commits must not leave metadata and tree half-new half-old.
#[gpui::test]
fn staged_install_allows_safe_edit_and_reconciles_to_latest_tree(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..70 {
        if index > 0 {
            source.push_str("\n\n");
        }
        source.push_str(&format!("Paragraph {index}"));
    }
    source.push('\n');
    let (_dir, view, vcx) = open_view(&source, cx);
    let first_id = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .first()
            .expect("first")
            .entity
            .entity_id()
    });
    replace_document_range(
        &view,
        source.len() as u64..source.len() as u64,
        "\n\nTail added\n",
        vcx,
    );
    let (accepted, pending_after_sync) = vcx.update(|_window, cx| {
        let result = view.update(cx, |view, cx| {
            let accepted = view.sync_from_shared_document(cx);
            (accepted, view.projection_staged_install_pending())
        });
        let first = view
            .read(cx)
            .tree()
            .block_entity_by_id(first_id)
            .expect("old tree first");
        first.update(cx, |block, cx| {
            block
                .record
                .set_title(InlineTextTree::plain("Paragraph edited"));
            block.sync_render_cache();
            cx.emit(BlockEvent::Changed);
        });
        result
    });
    assert!(accepted);
    assert!(pending_after_sync);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.has_pending_recovery_input());
        assert!(view_ref.document().text().starts_with("Paragraph edited"));
    });
    vcx.run_until_parked();
    for _ in 0..16 {
        let done = vcx.read(|cx| {
            let view_ref = view.read(cx);
            !view_ref.projection_staged_install_pending()
                && view_ref.prepared_projection_revision() == Some(view_ref.document().revision())
                && view_ref.tree().markdown_text(cx).contains("Tail added")
        });
        if done {
            break;
        }
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| {
                let _ = view.poll_staged_projection_install(cx);
            });
        });
    }
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!view_ref.projection_staged_install_pending());
        assert_eq!(
            view_ref.prepared_projection_revision(),
            Some(view_ref.document().revision())
        );
        assert!(
            view_ref
                .tree()
                .markdown_text(cx)
                .contains("Paragraph edited")
        );
        assert!(view_ref.tree().markdown_text(cx).contains("Tail added"));
    });
}

/// Virtual on-demand entities: the first frame/window creates only bounded roots, offscreen content loses no text and can be released and rebuilt, and editing and accessibility do not degrade.
#[gpui::test]
fn virtual_materialization_bounds_entities_and_preserves_unloaded_content(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..80 {
        if index > 0 {
            source.push_str("\n\n");
        }
        source.push_str(&format!("Paragraph {index}"));
    }
    source.push('\n');
    let (_dir, view, vcx) = open_view(&source, cx);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.enable_virtual_materialization(cx));
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.virtual_materialization_enabled());
        assert!(view_ref.tree().is_virtual());
        assert_eq!(view_ref.logical_root_count(), 80);
        assert_eq!(
            view_ref.virtual_materialized_root_indices(),
            (0..8).collect::<Vec<_>>()
        );
        assert_eq!(view_ref.virtual_entity_creations(), 8);
        assert_eq!(view_ref.tree().visible_blocks().len(), 8);
        assert_eq!(view_ref.block_subscriptions.len(), 8);
        assert_eq!(view_ref.tree().markdown_text(cx), source);
        let metas = view_ref.virtual_visible_block_metas(Some(80));
        assert_eq!(metas.len(), 80);
        assert_eq!(metas[79].kind, BlockKind::Paragraph);
        assert_eq!(view_ref.virtual_entity_creations(), 8);
        let snapshot = view_ref.accessibility_snapshot(cx);
        assert_eq!(snapshot.lines.len(), 80);
        assert_eq!(snapshot.lines[79].1, "Paragraph 79");
        assert_eq!(view_ref.virtual_entity_creations(), 8);
    });
    let materialized_count = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_active_block_id(None, cx);
            view.update_virtual_materialization_window(60..66, cx)
        })
    });
    assert!((6..=30).contains(&materialized_count));
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let materialized = view_ref.virtual_materialized_root_indices();
        assert!(materialized.contains(&60));
        assert!(!materialized.contains(&0));
        assert!(view_ref.virtual_entity_releases() >= 8);
        assert!(view_ref.virtual_window_updates() >= 1);
        assert_eq!(view_ref.tree().visible_blocks().len(), materialized.len());
        assert_eq!(view_ref.block_subscriptions.len(), materialized.len());
        assert_eq!(view_ref.tree().markdown_text(cx), source);
    });
    let paragraph_60 = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).display_text() == "Paragraph 60")
            .expect("visible paragraph 60")
            .entity
            .clone()
    });
    vcx.update(|_window, cx| {
        paragraph_60.update(cx, |block, cx| {
            block
                .record
                .set_title(InlineTextTree::plain("Paragraph 60 edited"));
            block.sync_render_cache();
            cx.emit(BlockEvent::Changed);
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.document().text().contains("Paragraph 60 edited"));
        assert!(view_ref.document().text().contains("Paragraph 79"));
        assert!(!view_ref.has_pending_recovery_input());
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_active_block_id(None, cx);
            view.update_virtual_materialization_window(0..8, cx);
        });
    });
    vcx.read(|cx| {
        assert!(
            !view
                .read(cx)
                .virtual_materialized_root_indices()
                .contains(&60)
        );
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.update_virtual_materialization_window(60..66, cx);
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let visible_text = view_ref
            .tree()
            .visible_blocks()
            .iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect::<Vec<_>>();
        assert!(
            visible_text
                .iter()
                .any(|text| text == "Paragraph 60 edited")
        );
        let text = view_ref.tree().markdown_text(cx);
        assert!(text.contains("Paragraph 60 edited"));
        assert!(text.contains("Paragraph 79"));
    });
}

/// Common split/merge edits keep virtual mode, committing locally by authoritative source ranges only and preserving remote logical roots.
#[gpui::test]
fn virtual_newline_and_merge_keep_virtual_and_preserve_remote_roots(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..80 {
        if index > 0 {
            source.push_str("\n\n");
        }
        source.push_str(&format!("Paragraph {index}"));
    }
    source.push('\n');
    let (_dir, view, vcx) = open_view(&source, cx);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| view.enable_virtual_materialization(cx));
    });
    let first = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        view_ref
            .tree()
            .visible_blocks()
            .first()
            .expect("first materialized root")
            .entity
            .clone()
    });
    vcx.update(|_window, cx| {
        first.update(cx, |_block, cx| {
            cx.emit(BlockEvent::RequestNewline {
                trailing: InlineTextTree::plain("New block"),
                source_already_mutated: false,
                insert_before: false,
            });
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let text = view_ref.document().text();
        assert!(view_ref.tree().is_virtual());
        assert!(!view_ref.has_pending_recovery_input());
        assert!(text.starts_with("Paragraph 0\n\nNew block"));
        assert!(text.contains("Paragraph 79"));
        assert_eq!(view_ref.logical_root_count(), 81);
        assert!(view_ref.tree().virtual_materialized_root_indices().len() < 81);
    });
    let inserted = block_entity_by_text(&view, "New block", vcx);
    vcx.update(|_window, cx| {
        inserted.update(cx, |_block, cx| {
            cx.emit(BlockEvent::RequestMergeIntoPrev {
                content: InlineTextTree::plain("New block"),
            });
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let text = view_ref.document().text();
        assert!(view_ref.tree().is_virtual());
        assert!(!view_ref.has_pending_recovery_input());
        assert!(text.starts_with("Paragraph 0New block"));
        assert!(text.contains("Paragraph 79"));
        assert_eq!(view_ref.logical_root_count(), 80);
        assert!(view_ref.tree().virtual_materialized_root_indices().len() < 80);
    });
}

/// Virtual footnotes build numbering/back-references from projection semantic data; jumps materialize only the target root without falling back to a complete tree.
#[gpui::test]
fn virtual_footnotes_use_projection_semantics_without_full_upgrade(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..298 {
        source.push_str(&format!("Paragraph {index}\n\n"));
    }
    source.push_str("Reference [^n].\n\n[^n]: Note body.\n");
    let (_dir, view, vcx) = open_view(&source, cx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        let binding = view_ref
            .footnote_registry()
            .binding("n")
            .expect("footnote binding");
        assert_eq!(binding.ordinal, Some(1));
        assert!(binding.first_reference.is_some());
        assert!(view_ref.tree().virtual_materialized_root_indices().len() < 40);
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.jump_to_footnote_definition("n", cx));
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        assert!(view_ref.tree().virtual_materialized_root_indices().len() < 40);
        let active = view_ref.active_block_id().expect("definition active");
        let block = view_ref
            .tree()
            .block_entity_by_id(active)
            .expect("definition root materialized");
        assert!(block.read(cx).kind().is_footnote_definition());
        assert_eq!(view_ref.tree().root_index_for_entity(active), Some(299));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.jump_to_footnote_backref("n", cx));
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        let active = view_ref.active_block_id().expect("reference active");
        let block = view_ref
            .tree()
            .block_entity_by_id(active)
            .expect("reference root materialized");
        assert_eq!(block.read(cx).kind(), crate::blocks::BlockKind::Paragraph);
        assert_eq!(view_ref.tree().root_index_for_entity(active), Some(298));
        assert!(view_ref.tree().virtual_materialized_root_indices().len() < 40);
    });
}

/// Cross-screen select-all/copy reads unmaterialized intermediate block text in logical plan order, losing no content and not creating entities wholesale.
#[gpui::test]
fn virtual_select_all_copy_and_navigation_cover_unloaded_middle_blocks(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..300 {
        source.push_str(&format!("Paragraph {index}\n\n"));
    }
    let (_dir, view, vcx) = open_view(&source, cx);
    let first = vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .first()
            .expect("first block")
            .entity
            .clone()
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.select_all_rendered_blocks(cx));
            let selected = view.selected_text_snapshot(cx).expect("selected text");
            assert!(selected.starts_with("Paragraph 0"));
            assert!(selected.ends_with("Paragraph 299"));
            assert!(selected.contains("Paragraph 150"));
            assert!(view.tree().is_virtual());
            assert!(view.tree().virtual_materialized_root_indices().len() < 40);
            view.focus_adjacent_block(first.entity_id(), true, None, false, cx);
            let active = view.active_block_id().expect("next focused block");
            assert_eq!(
                view.tree()
                    .block_entity_by_id(active)
                    .expect("focused entity")
                    .read(cx)
                    .display_text(),
                "Paragraph 1"
            );
        });
    });
}

/// Complex nested copies must read the original text by absolute projection line ranges, and must not drop child blocks or markers through manual approximate formatting.
#[gpui::test]
fn virtual_complex_nested_copy_markdown_returns_exact_source_ranges(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..300 {
        source.push_str(&format!("Filler {index}\n\n"));
    }
    source.push_str("- outer\n  - simple child\n\n");
    source.push_str(
        "> [!NOTE] 嵌套提示\n\
> 第一段 **粗体**\n\
>\n\
> - 外层项\n\
>   - 内层项 A\n\
>   - 内层项 B\n\
>\n\
> > 内层引用\n\
> > 尾巴\n\
>\n\
> | A | B |\n\
> | --- | --- |\n\
> | 1 | 2 |\n",
    );
    let (_dir, view, vcx) = open_view(&source, cx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        let metas = view_ref.tree().virtual_visible_block_metas(None);
        let simple_root = metas
            .iter()
            .find(|meta| meta.fold_text.is_none() && meta.kind == BlockKind::BulletedListItem)
            .expect("simple list root");
        let simple_markdowns: Vec<String> = metas
            .iter()
            .filter(|meta| meta.root_index == simple_root.root_index)
            .map(|meta| {
                view_ref
                    .tree()
                    .virtual_block_markdown(meta.root_index, meta.record_id)
                    .expect("simple nested markdown")
            })
            .collect();
        assert!(simple_markdowns.contains(&"- outer\n  - simple child".to_owned()));
        assert!(simple_markdowns.contains(&"  - simple child".to_owned()));

        let complex_root = metas
            .iter()
            .find(|meta| matches!(meta.kind, BlockKind::Callout(_)))
            .expect("complex nested callout");
        let complex_markdowns: Vec<String> = metas
            .iter()
            .filter(|meta| meta.root_index == complex_root.root_index)
            .map(|meta| {
                view_ref
                    .tree()
                    .virtual_block_markdown(meta.root_index, meta.record_id)
                    .expect("complex nested markdown")
            })
            .collect();
        assert!(complex_markdowns.iter().any(|markdown| {
            markdown.starts_with("> [!NOTE] 嵌套提示") && markdown.ends_with("> | 1 | 2 |")
        }));
        assert!(
            complex_markdowns.contains(&"> - 外层项\n>   - 内层项 A\n>   - 内层项 B".to_owned())
        );
        assert!(complex_markdowns.contains(&">   - 内层项 A".to_owned()));
        assert!(complex_markdowns.contains(&">   - 内层项 B".to_owned()));
        assert!(complex_markdowns.contains(&"> > 内层引用\n> > 尾巴".to_owned()));
        assert!(
            complex_markdowns.contains(&"> | A | B |\n> | --- | --- |\n> | 1 | 2 |".to_owned())
        );
        assert!(view_ref.tree().virtual_materialized_root_indices().len() < 64);
    });
}
