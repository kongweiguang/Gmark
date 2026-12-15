// @author kongweiguang

use super::*;

/// 虚拟整文重建必须严格保留末尾连续空行、Unicode 多行段落与根间空白字节，不得 trim。
#[gpui::test]
fn virtual_markdown_text_preserves_trailing_blank_lines_unicode_and_gaps(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..20 {
        source.push_str(&format!("Filler {index}\n\n"));
    }
    source.push_str("Unicode 😀 第一行\n第二行 **粗体**\n\n\n");
    source.push_str("- 项一\n- 项二\n\n\n\n");
    let (_dir, view, vcx) = open_view(&source, cx);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.enable_virtual_materialization(cx);
            assert!(view.tree().is_virtual());
            assert!(
                view.tree().virtual_materialized_root_indices().len()
                    < view.logical_root_count()
            );
            let text = view.tree().markdown_text(cx);
            assert_eq!(
                text.len(),
                source.len(),
                "virtual markdown text must preserve bytes exactly: materialized={:?} doc_len={} tail={:?}",
                view.tree().virtual_materialized_root_indices(),
                view.document().text().len(),
                text.chars().rev().take(12).collect::<String>(),
            );
            assert_eq!(text, source);
            view.update_virtual_materialization_window(20..22, cx);
            let materialized_text = view.tree().markdown_text(cx);
            assert_eq!(materialized_text.len(), source.len());
            assert_eq!(materialized_text, source);
        });
    });
    let list_item = block_entity_by_text(&view, "项二", vcx);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_active_block_id(Some(list_item.entity_id()), cx);
        });
    });
    emit_block_text_change(&list_item, "项二改", vcx);
    vcx.read(|cx| {
        let text = view.read(cx).document().text();
        assert!(
            text.ends_with("- 项二改\n\n\n\n"),
            "trailing blank lines must survive materialized list edit: {:?}",
            text.chars().rev().take(24).collect::<String>()
        );
        assert!(text.contains("Unicode 😀 第一行\n第二行 **粗体**"));
    });
}

/// 跨屏选择跨过未物化段落与巨型表格切片时文本、计数和投影高亮保持一致，表格仍只建可见切片。
#[gpui::test]
fn virtual_cross_screen_selection_and_table_slices_stay_consistent(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..180 {
        source.push_str(&format!("Before {index}\n\n"));
    }
    source.push_str("| A | B |\n| --- | --- |\n");
    for row in 0..250 {
        source.push_str(&format!("| row {row} | value {row} |\n"));
    }
    for index in 0..180 {
        source.push_str(&format!("\nAfter {index}\n"));
    }
    let (_dir, view, vcx) = open_view(&source, cx);
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.select_all_rendered_blocks(cx));
            let selected = view.selected_text_snapshot(cx).expect("selected text");
            for index in [0, 90, 179] {
                assert!(selected.contains(&format!("Before {index}")));
            }
            for index in [0, 90, 179] {
                assert!(selected.contains(&format!("After {index}")));
            }
            assert_eq!(
                view.status_bar_contribution().selection_chars,
                Some(crate::count_characters(&selected))
            );
            assert!(view.tree().is_virtual());
            assert!(view.tree().virtual_materialized_root_indices().len() < 80);
        });
    });
    // 跳转至表格中后段源码行，只物化目标表格切片单元格，跨块选择计数仍按逻辑块一致。
    let table_start_line = 360;
    let target_line = table_start_line + 2 + 200;
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.jump_to_source_line(target_line, None, cx);
            view.ensure_visible_virtual_table_cells(cx);
        });
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.view_mode(), crate::MarkdownViewMode::Live);
        assert!(view_ref.tree().is_virtual());
        let cells = view_ref.virtual_table_cell_count();
        assert!(cells > 0 && cells < 400, "bounded slice cells: {cells}");
        assert!(view_ref.tree().virtual_materialized_root_indices().len() < 80);
        let selected = view_ref
            .selected_text_snapshot(cx)
            .expect("cross-screen selection survives table slice jump");
        assert!(selected.contains("Before 179"));
        assert!(selected.contains("After 179"));
    });
}

/// 对端编辑前插根位后，虚拟窗格仍保留活动/IME 根实体、选区与焦点且窗口保持有界。
#[gpui::test]
fn virtual_external_sync_preserves_pinned_ime_and_shifts_identity(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..300 {
        source.push_str(&format!("Paragraph {index}\n\n"));
    }
    let (_dir, view, vcx) = open_view(&source, cx);
    let block = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.update_virtual_materialization_window(60..61, cx);
            let block = view
                .tree()
                .virtual_materialized_root(60)
                .expect("root 60 materialized");
            view.set_active_block_id(Some(block.entity_id()), cx);
            block
        })
    });
    vcx.update(|window, cx| {
        window.activate_window();
        block.update(cx, |block, cx| {
            block.focus_handle.focus(window, cx);
            block.composition_started(window, cx);
            block.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
        });
    });
    let active_before = block.entity_id();
    replace_document_range(&view, 0..0, "Prefix\n\n", vcx);
    for _ in 0..4 {
        let _ = vcx
            .update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
        if vcx.read(|cx| {
            view.read(cx).prepared_projection_revision()
                == Some(view.read(cx).document().revision())
        }) {
            break;
        }
        vcx.run_until_parked();
    }
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        assert!(block.read(cx).has_ime_composition());
        assert_eq!(view_ref.active_block_id(), Some(active_before));
        assert_eq!(
            view_ref.tree().root_index_for_entity(active_before),
            Some(61)
        );
        assert!(view_ref.document().text().starts_with("Prefix"));
        assert!(view_ref.tree().virtual_materialized_root_indices().len() < 60);
    });
    vcx.update(|window, cx| {
        block.update(cx, |block, cx| {
            block.composition_ended(CompositionEnd::Cancelled, window, cx);
        });
    });
}

/// 字节阈值优先于根数：少量根的大文档也进入虚拟路径，不回落首帧全量实体。
#[gpui::test]
fn byte_threshold_virtualizes_few_root_large_document(cx: &mut TestAppContext) {
    let block = format!("{}\n\n", "x".repeat(20_000));
    let source = block.repeat(32);
    let (_dir, view, vcx) = open_view(&source, cx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().is_virtual());
        assert_eq!(view_ref.logical_root_count(), 32);
        assert!(view_ref.tree().virtual_materialized_root_indices().len() == 8);
    });
}

/// 混排文档中普通输入不应因附近标题/脚注重建；同行已有脚注引用被普通文字改写也不应刷新注册表，
/// 真正新增脚注引用时按依赖刷新，标题纯文字修改保留大纲/折叠状态而不触发全量重建。
#[gpui::test]
fn mixed_local_typing_skips_unrelated_derived_rebuilds_and_tracks_real_changes(
    cx: &mut TestAppContext,
) {
    let source = "# Heading One\n\nPlain paragraph text.\n\nAnother [^side] line.\n\nTitle Two\n===\n\n[^note]: footnote body\n\n[^side]: side body\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let paragraph = block_entity_by_text(&view, "Plain paragraph text.", vcx);
    let before_local = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&paragraph, "Plain paragraph text2.", vcx);
    let after_local = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.document().text(),
            source.replacen("Plain paragraph text.", "Plain paragraph text2.", 1)
        );
        let metrics = view_ref.derived_info_metrics();
        assert!(metrics.mutation_batches > before_local.mutation_batches);
        assert!(metrics.incremental_char_updates > before_local.incremental_char_updates);
        assert_eq!(
            metrics.footnote_dependency_refreshes,
            before_local.footnote_dependency_refreshes
        );
        assert_eq!(metrics.outline_rebuilds, before_local.outline_rebuilds);
        metrics
    });

    let nearby_offset = vcx.read(|cx| {
        let text = view.read(cx).document().text();
        text.find("line.").expect("existing footnote line") as u64
    });
    let sync_before_nearby = vcx.read(|cx| view.read(cx).projection_sync_updates());
    replace_document_range(
        &view,
        nearby_offset..nearby_offset + "line.".len() as u64,
        "words.",
        vcx,
    );
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    let after_nearby = vcx.read(|cx| {
        let view_ref = view.read(cx);
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(
            metrics.footnote_dependency_refreshes,
            after_local.footnote_dependency_refreshes
        );
        assert_eq!(metrics.outline_rebuilds, after_local.outline_rebuilds);
        assert!(view_ref.projection_sync_updates() > sync_before_nearby);
        metrics
    });

    let insert_offset = vcx.read(|cx| {
        let text = view.read(cx).document().text();
        text.find("Plain paragraph text2.").expect("paragraph") as u64
            + "Plain paragraph text2".len() as u64
    });
    replace_document_range(&view, insert_offset..insert_offset, "[^note]", vcx);
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    let after_note = vcx.read(|cx| {
        let view_ref = view.read(cx);
        let metrics = view_ref.derived_info_metrics();
        assert!(metrics.footnote_dependency_refreshes > after_nearby.footnote_dependency_refreshes);
        assert_eq!(metrics.outline_rebuilds, after_nearby.outline_rebuilds);
        assert_eq!(view_ref.footnote_registry().ordinal("note"), Some(1));
        metrics
    });

    let title_offset = vcx.read(|cx| {
        let text = view.read(cx).document().text();
        text.find("Title Two").expect("setext title") as u64
    });
    replace_document_range(
        &view,
        title_offset..title_offset + "Title Two".len() as u64,
        "Title Renamed",
        vcx,
    );
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let after_title = view_ref.derived_info_metrics();
        assert_eq!(
            after_title.outline_rebuilds, after_note.outline_rebuilds,
            "title text-only Setext edit must update lazily without rebuilding when outline is unrequested"
        );
        let titles = view_ref
            .outline_contribution(cx)
            .entries
            .into_iter()
            .map(|entry| entry.title.to_string())
            .collect::<Vec<_>>();
        assert!(titles.contains(&"Title Renamed".to_owned()));
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            after_note.outline_rebuilds + 1,
            "first explicit outline request builds the cache once"
        );
    });
}

/// 历史慢解析耗时不能永久锁死增量；慢增量历史仍按跨度估算 4ms 预算，
/// 小编辑继续同步，大成本局部更新转后台且不增加 UI 回退。
#[gpui::test]
fn slow_parse_history_keeps_small_edits_incremental_and_defers_large_local_cost(
    cx: &mut TestAppContext,
) {
    let mut source = String::new();
    for index in 0..40 {
        source.push_str(&format!("Paragraph {index} {}\n\n", "x".repeat(1800)));
    }
    let (_dir, view, vcx) = open_view(&source, cx);
    vcx.update(|_window, cx| {
        view.update(cx, |view, _| {
            view.projection_runtime.last_parse_duration_us = u64::MAX;
        });
    });
    let sync_before = vcx.read(|cx| view.read(cx).projection_sync_updates());
    let fallback_before = vcx.read(|cx| view.read(cx).projection_fallbacks());
    let first_offset =
        source.find("Paragraph 5 ").expect("paragraph") as u64 + "Paragraph 5 ".len() as u64;
    replace_document_range(&view, first_offset..first_offset, "!", vcx);
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.projection_sync_updates() > sync_before);
        assert_eq!(view_ref.projection_fallbacks(), fallback_before);
        assert_eq!(view_ref.projection_tasks_started(), 0);
    });

    vcx.update(|_window, cx| {
        view.update(cx, |view, _| {
            view.projection_runtime.last_sync_incremental_duration_us = 20_000;
            view.projection_runtime.last_sync_incremental_span_bytes = 10_000;
        });
    });
    let sync_before_small = vcx.read(|cx| view.read(cx).projection_sync_updates());
    let second_offset = vcx.read(|cx| {
        let text = view.read(cx).document().text();
        text.find("Paragraph 7 ").expect("second paragraph") as u64 + "Paragraph 7 ".len() as u64
    });
    replace_document_range(&view, second_offset..second_offset, "?", vcx);
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.projection_sync_updates() > sync_before_small);
        assert_eq!(view_ref.projection_tasks_started(), 0);
    });

    vcx.update(|_window, cx| {
        view.update(cx, |view, _| {
            view.projection_runtime.last_sync_incremental_duration_us = 20_000;
            view.projection_runtime.last_sync_incremental_span_bytes = 10_000;
        });
    });
    let sync_before_medium = vcx.read(|cx| view.read(cx).projection_sync_updates());
    let medium = "y".repeat(10_000);
    replace_document_range(&view, 0..10_000, &medium, vcx);
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.projection_sync_updates(),
            sync_before_medium,
            "estimated sync cost above 4ms must stay off the UI thread"
        );
        assert!(view_ref.projection_tasks_started() >= 1);
        assert_eq!(view_ref.projection_active_jobs(), 1);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.prepared_projection_revision(),
            Some(view_ref.document().revision())
        );
        assert!(view_ref.document().text().starts_with('y'));
    });
}

/// 共享 mutation 日志 lag 后必须原子重订阅并继续同步外部编辑，后续本地输入不再永久进入待恢复。
#[gpui::test]
fn live_mutation_log_resubscribes_after_lag_and_accepts_followup_edit(cx: &mut TestAppContext) {
    use std::time::Duration;

    let (_dir, view, vcx) = open_view("Before\n\nTail\n", cx);
    let handle = vcx.read(|cx| view.read(cx).document().handle());
    let identity = vcx.read(|cx| view.read(cx).document().identity().expect("identity"));
    for _ in 0..4_200 {
        handle
            .lock()
            .expect("lock controller")
            .dispatch(RuntimeCommand::ExternalConflict {
                identity: identity.clone(),
            })
            .expect("external conflict event");
    }
    let peer_view = DocumentViewInstanceId::new();
    let transaction_id = handle.next_transaction_id().expect("transaction id");
    handle
        .lock()
        .expect("lock peer edit")
        .dispatch(RuntimeCommand::ApplyTransaction {
            view_id: peer_view,
            transaction_id,
            transaction: Transaction::new(
                DocumentRevision(0),
                vec![SourceEdit::new(0..6, "After")],
            ),
            selection_before: SourceSelection::default(),
            selection_after: SourceSelection::default(),
        })
        .expect("peer edit");
    vcx.executor().advance_clock(Duration::from_millis(200));
    vcx.run_until_parked();
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.tree().markdown_text(cx).contains("After"));
    });
    let tail = block_entity_by_text(&view, "Tail", vcx);
    emit_block_text_change(&tail, "Tail2", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.document().text(), "After\n\nTail2\n");
        assert!(!view_ref.has_pending_recovery_input());
    });
}

/// 虚拟投影安装与窗口物化都必须保留仍有效的表格单元格活动身份：单元格由
/// `table_cells` 反向索引持有而不在根/子块树中，若按树查不到就改回首个可见根，
/// 同窗格的外部同步或后台投影完成会丢焦点、选区锚点与后续快捷键归属。
#[gpui::test]
fn virtual_projection_install_preserves_active_table_cell_identity(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..300 {
        source.push_str(&format!("Paragraph {index}\n\n"));
    }
    source.push_str("| A | B |\n| --- | --- |\n| row one | row two |\n| row three | row four |\n");
    let (_dir, view, vcx) = open_view(&source, cx);
    let cell_id = vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.tree().is_virtual());
            view.update_virtual_materialization_window(300..301, cx);
            let table = view
                .tree()
                .visible_blocks()
                .iter()
                .find(|visible| visible.entity.read(cx).kind() == BlockKind::Table)
                .expect("materialized table root")
                .entity
                .clone();
            view.ensure_virtual_table_rows_materialized(&table, 0..1, cx);
            let runtime = table.read(cx).table_runtime.clone().expect("table runtime");
            let cell = runtime.rows[0][0].clone();
            view.set_active_block_id(Some(cell.entity_id()), cx);
            cell.entity_id()
        })
    });

    replace_document_range(&view, 0..0, "Prefix\n\n", vcx);
    for _ in 0..8 {
        let _ = vcx
            .update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
        if vcx.read(|cx| {
            view.read(cx).prepared_projection_revision()
                == Some(view.read(cx).document().revision())
        }) {
            break;
        }
        vcx.run_until_parked();
    }
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.prepared_projection_revision(),
            Some(view_ref.document().revision()),
            "external edit must finish installing the virtual projection"
        );
        assert!(view_ref.tree().is_virtual());
        assert_eq!(
            view_ref.active_block_id(),
            Some(cell_id),
            "virtual projection install must preserve active table cell identity"
        );
        assert!(
            view_ref.table_cells.contains_key(&cell_id),
            "preserved active cell must remain bound in table_cells"
        );
        assert!(
            view_ref.tree().block_entity_by_id(cell_id).is_none(),
            "fixture must exercise a table cell outside the root/child tree"
        );
    });

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.update_virtual_materialization_window(100..101, cx);
        });
    });
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).active_block_id(),
            Some(cell_id),
            "materializing other roots must not reset active table cell identity"
        );
    });
}

/// 首键普通段落编辑不得在尚未请求大纲时初始化/重建大纲缓存：无标题虚拟文档的
/// 全量大纲收集曾占去十万行首键绝大部分时间；只有真正读取大纲时才允许构建一次，
/// 其余派生计数仍走增量，避免把昂贵扫描挪到首帧或测量区外。
#[gpui::test]
fn first_ordinary_edit_defers_uninitialized_outline_until_requested(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..600usize {
        if index > 0 {
            source.push_str("\n\n");
        }
        source.push_str(&format!("Paragraph {index}"));
    }
    source.push('\n');
    let (_dir, view, vcx) = open_view(&source, cx);
    let paragraph = block_entity_by_text(&view, "Paragraph 0", vcx);
    let before = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&paragraph, "Paragraph 0 edited", vcx);
    let after_edit = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.document().text().starts_with("Paragraph 0 edited"));
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(metrics.mutation_batches, before.mutation_batches + 1);
        assert_eq!(
            metrics.incremental_char_updates,
            before.incremental_char_updates + 1
        );
        assert_eq!(metrics.full_char_recomputes, before.full_char_recomputes);
        assert_eq!(
            metrics.background_char_recomputes,
            before.background_char_recomputes
        );
        assert_eq!(metrics.mutation_fallbacks, before.mutation_fallbacks);
        assert_eq!(
            metrics.outline_rebuilds, before.outline_rebuilds,
            "first ordinary edit must not build an unrequested outline"
        );
        metrics
    });

    let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    assert!(
        outline.entries.is_empty(),
        "paragraph-only document has no headings"
    );
    let after_demand = vcx.read(|cx| view.read(cx).derived_info_metrics());
    assert_eq!(
        after_demand.outline_rebuilds,
        after_edit.outline_rebuilds + 1,
        "outline cache may build only when the outline is actually requested"
    );
    let _ = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).derived_info_metrics().outline_rebuilds,
            after_demand.outline_rebuilds,
            "repeated outline reads must reuse the cached empty outline"
        );
    });
}
