// @author kongweiguang

//! 1.5 投影调度/预算/订阅恢复与 2.1 稳定实体复用回归测试。

use crate::{
    BlockEvent, BlockKind, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, MarkdownViewConfig, SharedMarkdownViewState, SharedRenderAssetManager,
};
use gmark_application::OpenEntryPoint;
use gmark_document_core::{DocumentRevision, FormatId, SourceEdit, SourceSelection, Transaction};
use gmark_document_runtime::{DocumentCommand as RuntimeCommand, DocumentViewInstanceId};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::{DocumentOpenRequest, PaneItemHandle as _};
use gpui::{
    App, CompositionEnd, Entity, EntityInputHandler as _, TestAppContext, VisualTestContext,
};
use tempfile::TempDir;

use crate::blocks::InlineTextTree;

fn init_test_globals(cx: &mut App) {
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    cx.set_global(SharedMarkdownViewState::default());
}

fn open_view<'a>(
    content: &str,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("projection-runtime.md");
    std::fs::write(&path, content).expect("write markdown fixture");
    cx.update(init_test_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let view = cx.update(|cx| {
        let handle = factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown view");
        handle.markdown_view().clone()
    });
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    vcx.run_until_parked();
    (dir, view, vcx)
}

fn block_entity_by_text(
    view: &Entity<MarkdownView>,
    text: &str,
    vcx: &mut VisualTestContext,
) -> Entity<crate::Block> {
    vcx.read(|cx| {
        view.read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).display_text() == text)
            .expect("target block")
            .entity
            .clone()
    })
}

fn emit_block_text_change(
    block: &Entity<crate::Block>,
    updated: &str,
    vcx: &mut VisualTestContext,
) {
    let updated = updated.to_owned();
    vcx.update(|_window, cx| {
        block.update(cx, |block, cx| {
            block.record.set_title(InlineTextTree::plain(updated));
            block.sync_render_cache();
            cx.emit(BlockEvent::Changed);
        });
    });
}

/// 连续块标题修改默认可能合并进同一撤销组；逐次撤销回归前显式切开非合并组。
fn prepare_non_coalescible_undo(block: &Entity<crate::Block>, vcx: &mut VisualTestContext) {
    vcx.update(|_window, cx| {
        block.update(cx, |block, cx| {
            block.prepare_undo_capture(crate::blocks::UndoCaptureKind::NonCoalescible, cx);
        });
    });
}

/// 真实输入处理器在标题块末尾追加字符，固定空范围插入在文末无换行边界时的坐标路径。
fn type_at_block_end(block: &Entity<crate::Block>, text: &str, vcx: &mut VisualTestContext) {
    let text = text.to_owned();
    vcx.update(|window, cx| {
        block.update(cx, |block, cx| {
            let caret = block.display_text().len();
            block.selected_range = caret..caret;
            block.replace_text_in_range(None, &text, window, cx);
        });
    });
}

fn replace_document_range(
    view: &Entity<MarkdownView>,
    range: std::ops::Range<u64>,
    replacement: &str,
    vcx: &mut VisualTestContext,
) {
    let replacement = replacement.to_owned();
    vcx.update(|_window, cx| {
        view.read(cx)
            .document()
            .replace_range(range, replacement)
            .expect("direct authoritative edit");
    });
}

#[gpui::test]
fn external_sync_reuses_entities_subscriptions_folds_table_and_selection(cx: &mut TestAppContext) {
    let source = "# Title\n\nSame\n\nSame\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\nTail\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let (
        heading_id,
        first_same_id,
        second_same_id,
        table_id,
        cell_ids,
        tail_id,
        heading_key,
        subscription_ids,
        subscription_count,
    ) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        let visible = view_ref.tree().visible_blocks();
        let heading = visible
            .iter()
            .find(|item| matches!(item.entity.read(cx).kind(), BlockKind::Heading { level: 1 }))
            .expect("heading")
            .entity
            .clone();
        let heading_key = heading
            .read(cx)
            .presentation_fold_key
            .clone()
            .expect("heading fold key")
            .to_string();
        let sames = visible
            .iter()
            .filter(|item| item.entity.read(cx).display_text() == "Same")
            .collect::<Vec<_>>();
        assert_eq!(sames.len(), 2);
        let table = visible
            .iter()
            .find(|item| item.entity.read(cx).kind() == BlockKind::Table)
            .expect("table")
            .entity
            .clone();
        let runtime = table.read(cx).table_runtime.clone().expect("table runtime");
        let mut cell_ids = runtime
            .header
            .iter()
            .map(Entity::entity_id)
            .collect::<Vec<_>>();
        for row in runtime.rows {
            cell_ids.extend(row.iter().map(Entity::entity_id));
        }
        let tail = visible
            .iter()
            .find(|item| item.entity.read(cx).display_text() == "Tail")
            .expect("tail")
            .entity
            .clone();
        let subscription_ids = view_ref
            .block_subscriptions
            .keys()
            .copied()
            .collect::<std::collections::HashSet<_>>();
        let subscription_count = view_ref.block_subscriptions.len();
        (
            heading.entity_id(),
            sames[0].entity.entity_id(),
            sames[1].entity.entity_id(),
            table.entity_id(),
            cell_ids,
            tail.entity_id(),
            heading_key,
            subscription_ids,
            subscription_count,
        )
    });

    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.toggle_rendered_collapse(&heading_key, true, cx));
            view.set_active_block_id(Some(first_same_id), cx);
        });
        let first_same = view
            .read(cx)
            .tree()
            .block_entity_by_id(first_same_id)
            .expect("first same");
        first_same.update(cx, |block, cx| {
            block.selected_range = 1..4;
            block.selection_reversed = true;
            cx.notify();
        });
    });

    let second_offset = source.match_indices("Same").nth(1).expect("second same").0 as u64;
    replace_document_range(&view, second_offset + 4..second_offset + 4, "2", vcx);
    let synced =
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    assert!(synced, "small external edit must sync synchronously");

    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.document().text().matches("Same2").count(), 1);
        assert_eq!(view_ref.prepared_projection_revision(), Some(1));
        assert_eq!(view_ref.projection_tasks_started(), 0);
        let visible = view_ref.tree().visible_blocks();
        let heading = view_ref
            .tree()
            .block_entity_by_id(heading_id)
            .expect("reused heading entity");
        assert_eq!(heading.entity_id(), heading_id);
        assert!(heading.read(cx).presentation_collapsed);
        let first_same = view_ref
            .tree()
            .block_entity_by_id(first_same_id)
            .expect("reused first duplicate entity");
        assert_eq!(first_same.read(cx).display_text(), "Same");
        let second_same = view_ref
            .tree()
            .block_entity_by_id(second_same_id)
            .expect("reused changed duplicate entity");
        assert_eq!(second_same.read(cx).display_text(), "Same2");
        let table = view_ref
            .tree()
            .block_entity_by_id(table_id)
            .expect("reused table entity");
        let runtime = table
            .read(cx)
            .table_runtime
            .clone()
            .expect("preserved table runtime");
        let mut reused_cells = runtime
            .header
            .iter()
            .map(Entity::entity_id)
            .collect::<Vec<_>>();
        for row in runtime.rows {
            reused_cells.extend(row.iter().map(Entity::entity_id));
        }
        assert_eq!(reused_cells, cell_ids);
        assert!(view_ref.tree().block_entity_by_id(tail_id).is_some());
        assert_eq!(view_ref.active_block_id(), Some(first_same_id));
        assert_eq!(first_same.read(cx).selected_range, 1..4);
        assert!(first_same.read(cx).selection_reversed);
        assert_eq!(view_ref.block_subscriptions.len(), subscription_count);
        for id in [heading_id, first_same_id, second_same_id, table_id, tail_id] {
            assert!(view_ref.block_subscriptions.contains_key(&id));
        }
        for id in &subscription_ids {
            assert!(view_ref.block_subscriptions.contains_key(id));
        }
        assert!(visible.len() >= 5);
        assert_eq!(view_ref.projection_installs(), 2);
    });
}

#[gpui::test]
fn local_commit_updates_prepared_projection_without_tree_rebuild(cx: &mut TestAppContext) {
    let source = "Alpha\n\nBeta\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let alpha = block_entity_by_text(&view, "Alpha", vcx);
    let beta = block_entity_by_text(&view, "Beta", vcx);
    let beta_id = beta.entity_id();
    let local_sub_count = vcx.read(|cx| view.read(cx).block_subscriptions.len());

    emit_block_text_change(&alpha, "Alpha2", vcx);

    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.document().text(), "Alpha2\n\nBeta\n");
        assert_eq!(
            view_ref.prepared_projection_revision(),
            Some(view_ref.document().revision())
        );
        assert_eq!(view_ref.projection_tasks_started(), 0);
        assert_eq!(view_ref.block_subscriptions.len(), local_sub_count);
        assert!(view_ref.tree().block_entity_by_id(beta_id).is_some());
    });
}

#[gpui::test]
fn large_change_schedules_one_running_one_latest_and_discards_stale_result(
    cx: &mut TestAppContext,
) {
    let source = format!("{}\n", "A".repeat(70 * 1024));
    let (_dir, view, vcx) = open_view(&source, cx);

    // 第一次大范围改动触发后台投影任务。
    let large_replacement = "B".repeat(65 * 1024);
    replace_document_range(&view, 0..65 * 1024, &large_replacement, vcx);
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.projection_active_jobs(), 1);
        assert_eq!(view_ref.projection_tasks_started(), 1);
        assert_eq!(view_ref.projection_pending_jobs(), 0);
    });

    // 后续连续两次改动只保留一个最新待办，不启动第二个并行执行项。
    replace_document_range(&view, 0..1, "C", vcx);
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    replace_document_range(&view, 0..1, "D", vcx);
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    let latest_revision = vcx.read(|cx| view.read(cx).document().revision());
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.projection_active_jobs(), 1);
        assert_eq!(view_ref.projection_tasks_started(), 1);
        assert_eq!(view_ref.projection_pending_jobs(), 1);
        assert_eq!(
            view_ref.projection_pending_revision(),
            Some(latest_revision)
        );
    });

    vcx.run_until_parked();
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.prepared_projection_revision(),
            Some(latest_revision)
        );
        assert_eq!(view_ref.projection_active_jobs(), 0);
        assert_eq!(view_ref.projection_pending_jobs(), 0);
        assert!(view_ref.projection_tasks_started() >= 2);
        assert!(view_ref.projection_results_rejected() >= 1);
        assert!(view_ref.tree().markdown_text(cx).starts_with('D'));
    });
}

#[gpui::test]
fn stale_background_projection_result_is_rejected_after_current_edit(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("First\n\nSecond\n", cx);
    let (document_id, old_projection, view_generation) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        (
            view_ref.document().document_id().expect("doc id"),
            view_ref
                .prepared_projection
                .clone()
                .expect("initial projection"),
            view_ref.projection_runtime.view_generation,
        )
    });
    replace_document_range(&view, 13..13, "!", vcx);
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    let revisions_before = vcx.read(|cx| {
        (
            view.read(cx).projection_results_rejected(),
            view.read(cx).prepared_projection_revision(),
        )
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.inject_projection_result_for_test(
                document_id,
                0,
                view_generation,
                0,
                old_projection,
                cx,
            );
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.projection_results_rejected() > revisions_before.0);
        assert_eq!(view_ref.prepared_projection_revision(), revisions_before.1);
        assert!(view_ref.document().text().contains("Second!"));
        assert!(view_ref.tree().markdown_text(cx).contains("Second!"));
    });
}

#[gpui::test]
fn subscription_lag_resyncs_atomically_from_current_snapshot(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Before\n\nAfter\n", cx);
    let view_generation_before = vcx.read(|cx| view.read(cx).projection_runtime.view_generation);
    replace_document_range(&view, 13..13, "X", vcx);
    let current_revision = vcx.read(|cx| view.read(cx).document().revision());
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.resync_after_subscription_lag(current_revision, cx);
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.prepared_projection_revision(),
            Some(current_revision)
        );
        assert_eq!(view_ref.last_observed_revision, current_revision);
        assert!(view_ref.projection_runtime.view_generation > view_generation_before);
        assert!(view_ref.document().text().contains("AfterX"));
        assert!(view_ref.tree().markdown_text(cx).contains("AfterX"));
        assert_eq!(view_ref.projection_active_jobs(), 0);
        assert_eq!(view_ref.projection_pending_jobs(), 0);
    });
}

#[gpui::test]
fn duplicate_paragraphs_and_moved_list_items_do_not_swap_identities(cx: &mut TestAppContext) {
    let source = "Same\n\nSame\n\n- A\n- B\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let (same0, same1, list_a, list_b) = vcx.read(|cx| {
        let visible = view.read(cx).tree().visible_blocks();
        let sames = visible
            .iter()
            .filter(|item| item.entity.read(cx).display_text() == "Same")
            .collect::<Vec<_>>();
        let a = visible
            .iter()
            .find(|item| item.entity.read(cx).display_text() == "A")
            .expect("A")
            .entity
            .entity_id();
        let b = visible
            .iter()
            .find(|item| item.entity.read(cx).display_text() == "B")
            .expect("B")
            .entity
            .entity_id();
        (
            sames[0].entity.entity_id(),
            sames[1].entity.entity_id(),
            a,
            b,
        )
    });
    // 仅修改第一个重复段落：第二个重复段落必须保留自己的实体。
    replace_document_range(&view, 4..4, "X", vcx);
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let first = view_ref
            .tree()
            .block_entity_by_id(same0)
            .expect("first duplicate entity")
            .read(cx)
            .display_text()
            .to_owned();
        let second = view_ref
            .tree()
            .block_entity_by_id(same1)
            .expect("second duplicate entity")
            .read(cx)
            .display_text()
            .to_owned();
        assert_eq!(first, "SameX");
        assert_eq!(second, "Same");
    });

    // 交换列表项源码：不得因相同行范围或内容哈希把 A/B 实体错误互换。
    let list_start = vcx.read(|cx| {
        view.read(cx)
            .document()
            .text()
            .find("- A")
            .expect("list start") as u64
    });
    let swapped = "- B\n- A\n";
    replace_document_range(
        &view,
        list_start..list_start + "- A\n- B\n".len() as u64,
        swapped,
        vcx,
    );
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let new_b = view_ref
            .tree()
            .visible_blocks()
            .iter()
            .find(|item| item.entity.read(cx).display_text() == "B")
            .expect("new B")
            .entity
            .entity_id();
        let new_a = view_ref
            .tree()
            .visible_blocks()
            .iter()
            .find(|item| item.entity.read(cx).display_text() == "A")
            .expect("new A")
            .entity
            .entity_id();
        assert_ne!(new_b, list_a);
        assert_ne!(new_a, list_b);
        assert_ne!(new_b, new_a);
    });
}

#[gpui::test]
fn external_sync_preserves_active_ime_composition_on_unchanged_block(cx: &mut TestAppContext) {
    let (_dir, view, vcx) = open_view("Before\n\nTail\n", cx);
    let block = block_entity_by_text(&view, "Before", vcx);
    vcx.update(|window, cx| {
        window.activate_window();
        block.update(cx, |block, cx| {
            block.focus_handle.focus(window, cx);
            block.composition_started(window, cx);
            block.replace_and_mark_text_in_range(None, "zhong", None, window, cx);
        });
    });
    replace_document_range(&view, 12..12, "2", vcx);
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    vcx.read(|cx| {
        let block_ref = block.read(cx);
        assert!(block_ref.has_ime_composition());
        assert!(view.read(cx).document().text().contains("Tail2"));
    });
    vcx.update(|window, cx| {
        block.update(cx, |block, cx| {
            block.composition_ended(CompositionEnd::Cancelled, window, cx);
        });
    });
}

#[gpui::test]
fn document_level_scheduler_shares_single_job_and_result_across_views(cx: &mut TestAppContext) {
    let source = format!("{}\n", "A".repeat(70 * 1024));
    let (_dir, view, vcx) = open_view(&source, cx);
    let second = vcx.update(|_window, cx| {
        MarkdownView::fork_from_existing(&view, MarkdownViewConfig::default(), cx)
            .expect("fork shared view")
    });
    let large_replacement = "B".repeat(65 * 1024);
    replace_document_range(&view, 0..65 * 1024, &large_replacement, vcx);
    assert!(
        vcx.update(|_window, cx| {
            view.update(cx, |view, cx| view.sync_from_shared_document(cx))
        })
    );
    assert!(vcx.update(|_window, cx| {
        second.update(cx, |view, cx| view.sync_from_shared_document(cx))
    }));
    vcx.read(|cx| {
        let first = view.read(cx);
        let second = second.read(cx);
        assert_eq!(first.projection_active_jobs(), 1);
        assert_eq!(second.projection_active_jobs(), 1);
        assert_eq!(first.projection_tasks_started(), 1);
        assert_eq!(second.projection_tasks_started(), 1);
        assert_eq!(second.projection_pending_jobs(), 0);
    });
    vcx.run_until_parked();
    // 另一个视图在任务完成后从共享不可变结果安装，不启动第二次解析。
    let _ =
        vcx.update(|_window, cx| second.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    for _ in 0..8 {
        let done = vcx.read(|cx| {
            let view = second.read(cx);
            !view.projection_staged_install_pending()
                && view.prepared_projection_revision() == Some(view.document().revision())
        });
        if done {
            break;
        }
        vcx.update(|_window, cx| {
            second.update(cx, |view, cx| view.poll_staged_projection_install(cx));
        });
    }
    vcx.read(|cx| {
        let current_revision = view.read(cx).document().revision();
        let first = view.read(cx);
        let second = second.read(cx);
        assert_eq!(first.prepared_projection_revision(), Some(current_revision));
        assert_eq!(
            second.prepared_projection_revision(),
            Some(current_revision)
        );
        assert_eq!(first.projection_tasks_started(), 1);
        assert_eq!(second.projection_tasks_started(), 1);
        assert_eq!(first.projection_active_jobs(), 0);
        assert_eq!(second.projection_active_jobs(), 0);
        assert!(second.tree().markdown_text(cx).starts_with('B'));
    });
}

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

/// 活动段前插入同文段时，旧实体必须跟随经偏移链映射后的原源码区间，不能配给插入块。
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

/// 分帧安装期间编辑旧树必须安全提交且不进入待恢复；随后新提交不得让元数据与树半新半旧。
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

/// 虚拟按需实体：首帧/窗口只创建有界根、离屏不丢字且可释放重建，编辑与无障碍不退化。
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

/// 常见拆分/合并编辑保持虚拟模式，只按权威源码范围局部提交并保留远端逻辑根。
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

/// 虚拟脚注从投影语义资料构建编号/回跳，跳转只物化目标根而不回退完整树。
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

/// 跨屏全选/复制按逻辑计划顺序读取未物化中间块文本，不丢内容也不全量创建实体。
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

/// 复杂嵌套复制必须按投影绝对行范围读取原文，不能手工近似格式化丢子块或标记。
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

/// 混排文档中普通段落输入只做增量字数/大纲位移，不提前构建未请求的大纲；
/// 真正读取大纲、新增脚注引用与修改标题时才按依赖更新，且正文/脚注/大纲保持一致。
#[gpui::test]
fn mixed_document_derived_caches_stay_consistent_with_lazy_outline(cx: &mut TestAppContext) {
    let source = "# Heading One\n\nAlpha paragraph.\n\n## Heading Two\n\nBeta paragraph.\n\n[^n]: note body.\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let paragraph = block_entity_by_text(&view, "Alpha paragraph.", vcx);
    let before = vcx.read(|cx| view.read(cx).derived_info_metrics());
    assert_eq!(
        before.outline_rebuilds, 0,
        "opening a mixed document must not eagerly build an unrequested outline"
    );
    emit_block_text_change(&paragraph, "Alpha paragraph edited.", vcx);
    let after_first = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(
            view_ref
                .document()
                .text()
                .contains("Alpha paragraph edited.")
        );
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
            metrics.footnote_dependency_refreshes,
            before.footnote_dependency_refreshes
        );
        assert_eq!(
            metrics.outline_rebuilds, before.outline_rebuilds,
            "ordinary paragraph edit must defer an unrequested outline"
        );
        metrics
    });

    let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let titles: Vec<String> = outline
        .entries
        .iter()
        .map(|entry| entry.title.to_string())
        .collect();
    assert_eq!(
        titles,
        vec!["Heading One".to_owned(), "Heading Two".to_owned()]
    );
    assert_eq!(
        outline.entries[1].source_line, 5,
        "heading source line must reflect current document"
    );
    let after_demand = vcx.read(|cx| view.read(cx).derived_info_metrics());
    assert_eq!(
        after_demand.outline_rebuilds,
        after_first.outline_rebuilds + 1,
        "demand builds the lazy outline once"
    );

    let paragraph = block_entity_by_text(&view, "Alpha paragraph edited.", vcx);
    let before_second = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&paragraph, "Alpha paragraph edited2.", vcx);
    let after_second = vcx.read(|cx| {
        let metrics = view.read(cx).derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before_second.outline_rebuilds,
            "initialized outline must shift instead of rebuilding"
        );
        assert!(
            metrics.outline_shift_updates > before_second.outline_shift_updates,
            "ordinary edit before a heading must shift cached outline entries"
        );
        assert_eq!(
            metrics.footnote_dependency_refreshes,
            before_second.footnote_dependency_refreshes
        );
        metrics
    });
    vcx.read(|cx| {
        let titles: Vec<String> = view
            .read(cx)
            .outline_contribution(cx)
            .entries
            .into_iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert_eq!(
            titles,
            vec!["Heading One".to_owned(), "Heading Two".to_owned()]
        );
        assert_eq!(
            view.read(cx).derived_info_metrics().outline_rebuilds,
            after_second.outline_rebuilds
        );
    });

    let before_note = vcx.read(|cx| view.read(cx).derived_info_metrics());
    let insert_offset = vcx.read(|cx| {
        let text = view.read(cx).document().text();
        (text
            .find("Alpha paragraph edited2.")
            .expect("edited paragraph")
            + "Alpha paragraph edited2.".len()) as u64
    });
    replace_document_range(&view, insert_offset..insert_offset, " [^n]", vcx);
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(
            view_ref
                .document()
                .text()
                .contains("Alpha paragraph edited2. [^n]")
        );
        assert!(view_ref.document().text().contains("[^n]: note body."));
        let metrics = view_ref.derived_info_metrics();
        assert!(
            metrics.footnote_dependency_refreshes > before_note.footnote_dependency_refreshes,
            "new footnote reference must refresh footnote registry"
        );
        assert_eq!(metrics.outline_rebuilds, before_note.outline_rebuilds);
        assert_eq!(view_ref.footnote_registry().ordinal("n"), Some(1));
    });

    let heading = block_entity_by_text(&view, "Heading Two", vcx);
    let before_heading = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&heading, "Heading Two Renamed", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(
            view_ref
                .document()
                .text()
                .contains("## Heading Two Renamed")
        );
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before_heading.outline_rebuilds,
            "initialized outline must update heading title in place"
        );
        assert!(
            metrics.outline_shift_updates > before_heading.outline_shift_updates,
            "title length change must shift cached outline source ranges"
        );
        let titles: Vec<String> = view_ref
            .outline_contribution(cx)
            .entries
            .into_iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert!(
            titles.contains(&"Heading Two Renamed".to_owned()),
            "updated outline must expose renamed heading"
        );
        let heading_key = heading
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .map(ToString::to_string)
            .expect("renamed heading fold key");
        assert!(
            heading_key.contains("heading two renamed"),
            "heading fold key must follow renamed title: {heading_key}"
        );
    });
}

/// 标题纯文字变化在已初始化大纲、重复标题与折叠状态下只更新该标题及必要重复编号，
/// 保留折叠键/折叠态与导航枚举；Undo/Redo 与层级变化仍走正确的增量/结构路径。
#[gpui::test]
fn heading_title_edits_preserve_outline_fold_keys_duplicates_and_history(cx: &mut TestAppContext) {
    let source = "# Top\n\n## Same\n\nChild A\n\n## Same\n\nChild B\n\n## Same\n\nChild C\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let outline0 = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let ids0: Vec<String> = outline0
        .entries
        .iter()
        .map(|entry| entry.id.to_string())
        .collect();
    let lines0: Vec<usize> = outline0
        .entries
        .iter()
        .map(|entry| entry.source_line)
        .collect();
    let titles0: Vec<String> = outline0
        .entries
        .iter()
        .map(|entry| entry.title.to_string())
        .collect();
    assert_eq!(
        titles0,
        vec!["Top", "Same", "Same", "Same"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    );
    assert_eq!(lines0, vec![1, 3, 7, 11]);
    assert_eq!(
        ids0.iter().collect::<std::collections::HashSet<_>>().len(),
        4,
        "duplicate heading keys must include distinct ordinals"
    );

    let (first, second, third, first_key, second_key, third_key) = vcx.read(|cx| {
        let headings: Vec<Entity<crate::Block>> = view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .filter(|visible| {
                matches!(
                    visible.entity.read(cx).kind(),
                    BlockKind::Heading { level: 2 }
                )
            })
            .map(|visible| visible.entity.clone())
            .collect();
        assert_eq!(headings.len(), 3);
        let keys: Vec<String> = headings
            .iter()
            .map(|heading| {
                heading
                    .read(cx)
                    .presentation_fold_key
                    .as_ref()
                    .expect("heading fold key")
                    .to_string()
            })
            .collect();
        (
            headings[0].clone(),
            headings[1].clone(),
            headings[2].clone(),
            keys[0].clone(),
            keys[1].clone(),
            keys[2].clone(),
        )
    });
    assert_eq!(first_key, ids0[1]);
    assert_eq!(second_key, ids0[2]);
    assert_eq!(third_key, ids0[3]);

    assert!(vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.toggle_rendered_collapse(&second_key, true, cx)
        })
    }));
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(second.read(cx).presentation_collapsed);
        assert!(!first.read(cx).presentation_collapsed);
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child B".to_owned()));
        assert!(visible.contains(&"Child C".to_owned()));
    });

    let before_rename = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&second, "Same Renamed", vcx);
    let (renamed_key, renamed_ids, third_key_after_rename) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.document().text().contains("## Same Renamed"));
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before_rename.outline_rebuilds,
            "initialized outline must update a title-only heading edit in place"
        );
        let outline = view_ref.outline_contribution(cx);
        let titles: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert_eq!(
            titles,
            vec!["Top", "Same", "Same Renamed", "Same"]
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        );
        let lines: Vec<usize> = outline
            .entries
            .iter()
            .map(|entry| entry.source_line)
            .collect();
        assert_eq!(lines, lines0);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids[0], ids0[0]);
        assert_eq!(ids[1], ids0[1]);
        assert_ne!(ids[2], ids0[2]);
        assert_ne!(ids[3], ids0[3]);
        assert_eq!(
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            4
        );
        let renamed_key = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("renamed heading key")
            .to_string();
        let third_key_now = third
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("third heading key")
            .to_string();
        assert!(renamed_key.contains("same renamed#0"));
        assert!(third_key_now.contains("same#1"));
        assert_eq!(ids[2], renamed_key, "outline id must match block fold key");
        assert_eq!(ids[3], third_key_now, "duplicate ordinal must update");
        assert!(second.read(cx).presentation_collapsed);
        assert!(!third.read(cx).presentation_collapsed);
        assert_eq!(
            view_ref
                .view_state
                .collapsed_headings
                .get(&renamed_key)
                .copied(),
            Some(true)
        );
        assert!(
            !view_ref
                .view_state
                .collapsed_headings
                .get(&third_key_now)
                .copied()
                .unwrap_or(false)
        );
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child B".to_owned()));
        assert!(visible.contains(&"Child C".to_owned()));
        (renamed_key, ids, third_key_now)
    });

    let before_undo = vcx.read(|cx| view.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        assert!(view.read(cx).document().undo().expect("undo title edit"));
        assert!(view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.document().text(), source);
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before_undo.outline_rebuilds,
            "undo title-only edit must keep initialized outline incremental"
        );
        let outline = view_ref.outline_contribution(cx);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids, ids0, "undo must restore duplicate outline ids");
        let key = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("restored heading key")
            .to_string();
        assert_eq!(key, second_key);
        assert!(second.read(cx).presentation_collapsed);
        let third_key_now = third
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("third restored key")
            .to_string();
        assert_eq!(third_key_now, third_key);
        assert_eq!(
            view_ref
                .view_state
                .collapsed_headings
                .get(&second_key)
                .copied(),
            Some(true)
        );
        assert!(
            !view_ref
                .view_state
                .collapsed_headings
                .get(&renamed_key)
                .copied()
                .unwrap_or(false)
        );
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child B".to_owned()));
    });

    let before_redo = vcx.read(|cx| view.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        assert!(view.read(cx).document().redo().expect("redo title edit"));
        assert!(view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_redo.outline_rebuilds,
            "redo title-only edit must keep initialized outline incremental"
        );
        let outline = view_ref.outline_contribution(cx);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids, renamed_ids);
        let key = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("redo heading key")
            .to_string();
        assert_eq!(key, renamed_key);
        assert!(second.read(cx).presentation_collapsed);
        let third_key_now = third
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("third redo key")
            .to_string();
        assert_eq!(third_key_now, third_key_after_rename);
        assert_eq!(
            view_ref
                .view_state
                .collapsed_headings
                .get(&renamed_key)
                .copied(),
            Some(true)
        );
    });

    let before_level = vcx.read(|cx| view.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.execute_editing_command(
                second.entity_id(),
                &second,
                crate::blocks::EditingCommandId::Heading3,
                cx,
            );
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(second.read(cx).kind(), BlockKind::Heading { level: 3 });
        assert!(view_ref.document().text().contains("### Same Renamed"));
        let metrics = view_ref.derived_info_metrics();
        assert!(
            metrics.outline_rebuilds > before_level.outline_rebuilds,
            "heading level change remains a structural outline rebuild"
        );
        let outline = view_ref.outline_contribution(cx);
        let levels: Vec<u8> = outline.entries.iter().map(|entry| entry.level).collect();
        assert_eq!(levels, vec![1, 2, 3, 2]);
        let key = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("level-changed heading key")
            .to_string();
        assert!(key.contains("heading/h3/same renamed#0"), "{key}");
        assert!(
            second.read(cx).presentation_collapsed,
            "heading level change must preserve folded state"
        );
        assert_eq!(
            view_ref.view_state.collapsed_headings.get(&key).copied(),
            Some(true)
        );
        let third_key_now = third
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("third key after level change")
            .to_string();
        assert_eq!(third_key_now, third_key_after_rename);
    });
}

/// 未初始化大纲时标题纯文字变化也必须保持按需构建：只迁移折叠键/重复编号与折叠态，
/// 之后真正请求大纲时再一次性构建并暴露更新后的标题。
#[gpui::test]
fn uninitialized_outline_heading_title_edit_preserves_fold_state_until_demand(
    cx: &mut TestAppContext,
) {
    let source = "# Top\n\n## Same\n\nChild A\n\n## same\n\nChild B\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let (first, second, first_key, second_key) = vcx.read(|cx| {
        let headings: Vec<Entity<crate::Block>> = view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .filter(|visible| {
                matches!(
                    visible.entity.read(cx).kind(),
                    BlockKind::Heading { level: 2 }
                )
            })
            .map(|visible| visible.entity.clone())
            .collect();
        assert_eq!(headings.len(), 2);
        let keys: Vec<String> = headings
            .iter()
            .map(|heading| {
                heading
                    .read(cx)
                    .presentation_fold_key
                    .as_ref()
                    .expect("heading fold key")
                    .to_string()
            })
            .collect();
        (
            headings[0].clone(),
            headings[1].clone(),
            keys[0].clone(),
            keys[1].clone(),
        )
    });
    assert_eq!(
        vcx.read(|cx| view.read(cx).derived_info_metrics().outline_rebuilds),
        0,
        "opening with headings must still defer outline construction"
    );
    assert!(vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.toggle_rendered_collapse(&first_key, true, cx)
        })
    }));
    let before = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&first, "First Renamed", vcx);
    let (renamed_key, second_key_now) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(view_ref.document().text().contains("## First Renamed"));
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before.outline_rebuilds,
            "title-only edit must not initialize an unrequested outline"
        );
        assert_eq!(metrics.outline_shift_updates, before.outline_shift_updates);
        let renamed_key = first
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("renamed heading key")
            .to_string();
        let second_key_now = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("second heading key")
            .to_string();
        assert!(renamed_key.contains("first renamed#0"));
        assert!(second_key_now.contains("same#0"));
        assert_ne!(second_key_now, second_key);
        assert!(first.read(cx).presentation_collapsed);
        assert!(!second.read(cx).presentation_collapsed);
        assert_eq!(
            view_ref
                .view_state
                .collapsed_headings
                .get(&renamed_key)
                .copied(),
            Some(true)
        );
        assert!(
            !view_ref
                .view_state
                .collapsed_headings
                .get(&second_key_now)
                .copied()
                .unwrap_or(false)
        );
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child A".to_owned()));
        assert!(visible.contains(&"Child B".to_owned()));
        (renamed_key, second_key_now)
    });
    let after_edit = vcx.read(|cx| view.read(cx).derived_info_metrics());
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let outline = view_ref.outline_contribution(cx);
        let titles: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert_eq!(
            titles,
            vec!["Top", "First Renamed", "same"]
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        );
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids[1], renamed_key);
        assert_eq!(ids[2], second_key_now);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            after_edit.outline_rebuilds + 1,
            "first explicit outline demand builds once"
        );
    });
}

/// 文末标题行没有尾随换行时，末尾字符插入仍是文末零长度范围；大纲已初始化时
/// 必须命中原缓存项并连续增量更新标题/键，不能因空范围边界判定回退整棵大纲重建。
#[gpui::test]
fn last_line_heading_without_newline_typing_keeps_incremental_outline(cx: &mut TestAppContext) {
    let source = "# Top\n\n## Last Heading";
    let (_dir, view, vcx) = open_view(source, cx);
    let outline0 = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let titles0: Vec<String> = outline0
        .entries
        .iter()
        .map(|entry| entry.title.to_string())
        .collect();
    assert_eq!(
        titles0,
        vec!["Top", "Last Heading"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    );
    let lines0: Vec<usize> = outline0
        .entries
        .iter()
        .map(|entry| entry.source_line)
        .collect();
    assert_eq!(lines0, vec![1, 3]);
    let heading = block_entity_by_text(&view, "Last Heading", vcx);
    for (ch, expected_title) in [("x", "Last Headingx"), ("y", "Last Headingxy")] {
        let before = vcx.read(|cx| view.read(cx).derived_info_metrics());
        type_at_block_end(&heading, ch, vcx);
        vcx.read(|cx| {
            let view_ref = view.read(cx);
            assert_eq!(
                view_ref.document().text(),
                format!("# Top\n\n## {expected_title}")
            );
            let metrics = view_ref.derived_info_metrics();
            assert_eq!(
                metrics.outline_rebuilds, before.outline_rebuilds,
                "EOF heading insertion must reuse the initialized outline cache"
            );
            let outline = view_ref.outline_contribution(cx);
            let titles: Vec<String> = outline
                .entries
                .iter()
                .map(|entry| entry.title.to_string())
                .collect();
            assert_eq!(titles, vec!["Top".to_owned(), expected_title.to_owned()]);
            let lines: Vec<usize> = outline
                .entries
                .iter()
                .map(|entry| entry.source_line)
                .collect();
            assert_eq!(lines, vec![1, 3]);
            let key = heading
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .expect("EOF heading fold key")
                .to_string();
            assert_eq!(outline.entries[1].id.as_ref(), key);
        });
    }
}

/// 同级重复标题经大小写/空白归一后仍必须有不同序号键；连续改标题、折叠迁移、
/// 大纲跳转与 Undo/Redo 都必须保持块键与大纲 id 一致，且不触发整棵大纲重建。
#[gpui::test]
fn duplicate_headings_case_and_whitespace_keep_distinct_keys_folds_and_jump(
    cx: &mut TestAppContext,
) {
    let source =
        "# Top\n\n## Same Title\n\nChild A\n\n## same   title\n\nChild B\n\n## End\n\nTail\n";
    let (_dir, view, vcx) = open_view(source, cx);
    let (first, second, _third, first_key, second_key, third_key) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.derived_info_metrics().outline_rebuilds, 0);
        let headings: Vec<Entity<crate::Block>> = view_ref
            .tree()
            .visible_blocks()
            .iter()
            .filter(|visible| {
                matches!(
                    visible.entity.read(cx).kind(),
                    BlockKind::Heading { level: 2 }
                )
            })
            .map(|visible| visible.entity.clone())
            .collect();
        assert_eq!(headings.len(), 3);
        let keys: Vec<String> = headings
            .iter()
            .map(|heading| {
                heading
                    .read(cx)
                    .presentation_fold_key
                    .as_ref()
                    .expect("heading fold key")
                    .to_string()
            })
            .collect();
        (
            headings[0].clone(),
            headings[1].clone(),
            headings[2].clone(),
            keys[0].clone(),
            keys[1].clone(),
            keys[2].clone(),
        )
    });
    assert_eq!(first_key, "heading/h2/same title#0");
    assert_eq!(second_key, "heading/h2/same title#1");
    assert_eq!(third_key, "heading/h2/end#0");

    let outline = vcx.read(|cx| view.read(cx).outline_contribution(cx));
    let ids: Vec<String> = outline
        .entries
        .iter()
        .map(|entry| entry.id.to_string())
        .collect();
    let lines: Vec<usize> = outline
        .entries
        .iter()
        .map(|entry| entry.source_line)
        .collect();
    let titles: Vec<String> = outline
        .entries
        .iter()
        .map(|entry| entry.title.to_string())
        .collect();
    assert_eq!(titles, vec!["Top", "Same Title", "same   title", "End"]);
    assert_eq!(lines, vec![1, 3, 7, 11]);
    assert_eq!(ids[1], first_key);
    assert_eq!(ids[2], second_key);
    assert_eq!(ids[3], third_key);

    assert!(vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.toggle_rendered_collapse(&second_key, true, cx)
        })
    }));
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(!first.read(cx).presentation_collapsed);
        assert!(second.read(cx).presentation_collapsed);
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(visible.contains(&"Child A".to_owned()));
        assert!(!visible.contains(&"Child B".to_owned()));
        assert!(visible.contains(&"End".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.jump_to_heading_block(second.entity_id(), cx));
        });
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(view_ref.pending_rendered_scroll_source_line, Some(6));
        assert_eq!(view_ref.active_block_id, Some(second.entity_id()));
    });

    let before_rename = vcx.read(|cx| view.read(cx).derived_info_metrics());
    prepare_non_coalescible_undo(&first, vcx);
    emit_block_text_change(&first, "Other", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let metrics = view_ref.derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before_rename.outline_rebuilds,
            "duplicate rename must update initialized outline in place"
        );
        let outline = view_ref.outline_contribution(cx);
        let titles: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert_eq!(titles, vec!["Top", "Other", "same   title", "End"]);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        let lines: Vec<usize> = outline
            .entries
            .iter()
            .map(|entry| entry.source_line)
            .collect();
        assert_eq!(lines, vec![1, 3, 7, 11]);
        assert_eq!(ids[1], "heading/h2/other#0");
        assert_eq!(ids[2], "heading/h2/same title#0");
        assert_eq!(ids[3], "heading/h2/end#0");
        let first_key_now = first
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("first key")
            .to_string();
        let second_key_now = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("second key")
            .to_string();
        assert_eq!(first_key_now, ids[1]);
        assert_eq!(second_key_now, ids[2]);
        assert!(!first.read(cx).presentation_collapsed);
        assert!(second.read(cx).presentation_collapsed);
        assert_eq!(
            view_ref
                .view_state
                .collapsed_headings
                .get(&second_key_now)
                .copied(),
            Some(true)
        );
        assert!(
            !view_ref
                .view_state
                .collapsed_headings
                .get(&second_key)
                .copied()
                .unwrap_or(false)
        );
        let visible: Vec<String> = view_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child B".to_owned()));
        assert!(visible.contains(&"End".to_owned()));
    });
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.jump_to_heading_block(second.entity_id(), cx));
        });
    });
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).pending_rendered_scroll_source_line,
            Some(6),
            "jump to renamed duplicate must resolve the second outline id"
        );
    });

    // 仅改大小写/空白归一后的文字不改变标题键与折叠选择。
    let before_case = vcx.read(|cx| view.read(cx).derived_info_metrics());
    prepare_non_coalescible_undo(&first, vcx);
    emit_block_text_change(&first, "other", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_case.outline_rebuilds
        );
        assert_eq!(
            first
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .map(ToString::to_string),
            Some("heading/h2/other#0".to_owned())
        );
        assert_eq!(
            second
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .map(ToString::to_string),
            Some("heading/h2/same title#0".to_owned())
        );
        assert!(second.read(cx).presentation_collapsed);
    });

    // 连续改回与重复标题归一同组时，两条标题键与折叠态仍需一一对应。
    let before_merge = vcx.read(|cx| view.read(cx).derived_info_metrics());
    prepare_non_coalescible_undo(&first, vcx);
    emit_block_text_change(&first, "same title", vcx);
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_merge.outline_rebuilds
        );
        let outline = view_ref.outline_contribution(cx);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids[1], "heading/h2/same title#0");
        assert_eq!(ids[2], "heading/h2/same title#1");
        let first_key_now = first
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("first key")
            .to_string();
        let second_key_now = second
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("second key")
            .to_string();
        assert_eq!(first_key_now, ids[1]);
        assert_eq!(second_key_now, ids[2]);
        assert!(!first.read(cx).presentation_collapsed);
        assert!(second.read(cx).presentation_collapsed);
        assert_eq!(
            view_ref
                .view_state
                .collapsed_headings
                .get(&second_key_now)
                .copied(),
            Some(true)
        );
    });

    let before_undo = vcx.read(|cx| view.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        assert!(view.read(cx).document().undo().expect("undo last title"));
        assert!(view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_undo.outline_rebuilds
        );
        assert_eq!(
            first
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .map(ToString::to_string),
            Some("heading/h2/other#0".to_owned())
        );
        assert_eq!(
            second
                .read(cx)
                .presentation_fold_key
                .as_ref()
                .map(ToString::to_string),
            Some("heading/h2/same title#0".to_owned())
        );
        assert!(!first.read(cx).presentation_collapsed);
        assert!(second.read(cx).presentation_collapsed);
    });
    let before_redo = vcx.read(|cx| view.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        assert!(view.read(cx).document().redo().expect("redo last title"));
        assert!(view.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_redo.outline_rebuilds
        );
        let outline = view_ref.outline_contribution(cx);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        assert_eq!(ids[1], "heading/h2/same title#0");
        assert_eq!(ids[2], "heading/h2/same title#1");
        assert!(!first.read(cx).presentation_collapsed);
        assert!(second.read(cx).presentation_collapsed);
    });
}

/// 跨窗格共享文档中，一窗格打开大纲、另一窗格未请求大纲时连续编辑重复标题，
/// 两侧折叠键/折叠态/大纲 id 必须收敛一致；并按跨窗格撤销核对历史同步。
#[gpui::test]
fn duplicate_heading_title_edits_sync_across_forked_views_with_outline_open_or_closed(
    cx: &mut TestAppContext,
) {
    cx.update(init_test_globals);
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("shared-headings.md");
    let source = "# Top\n\n## Same\n\nChild A\n\n## same\n\nChild B\n\n## End\n\nTail\n";
    std::fs::write(&path, source).expect("write shared markdown");
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let (_, vcx) = cx.add_window_view(|_, _| gpui::EmptyView);
    let pane_a = vcx.update(|_window, cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path.clone(),
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open pane_a")
    });
    let view_a = pane_a.markdown_view().clone();
    let second_key = vcx.read(|cx| {
        let _ = view_a.read(cx).outline_contribution(cx);
        let view_ref = view_a.read(cx);
        let headings: Vec<Entity<crate::Block>> = view_ref
            .tree()
            .visible_blocks()
            .iter()
            .filter(|visible| {
                matches!(
                    visible.entity.read(cx).kind(),
                    BlockKind::Heading { level: 2 }
                )
            })
            .map(|visible| visible.entity.clone())
            .collect();
        assert_eq!(headings.len(), 3);
        headings[1]
            .read(cx)
            .presentation_fold_key
            .as_ref()
            .expect("second heading key")
            .to_string()
    });
    assert_eq!(second_key, "heading/h2/same#1");
    assert!(vcx.update(|_window, cx| {
        view_a.update(cx, |view, cx| {
            view.toggle_rendered_collapse(&second_key, true, cx)
        })
    }));
    let pane_b = vcx.update(|window, cx| pane_a.fork_view(window, cx).expect("fork pane_b"));
    let view_b = pane_b
        .view()
        .downcast::<MarkdownView>()
        .expect("markdown b");
    vcx.read(|cx| {
        assert!(!view_b.read(cx).tree().is_virtual());
        assert_eq!(view_b.read(cx).derived_info_metrics().outline_rebuilds, 0);
        let second_b = view_b
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).display_text() == "same")
            .expect("pane B second heading")
            .entity
            .clone();
        assert_eq!(
            second_b.read(cx).presentation_fold_key.as_deref(),
            Some("heading/h2/same#1")
        );
        assert!(second_b.read(cx).presentation_collapsed);
    });

    // 当前为小型非虚拟文档：A 已打开大纲，B 尚未请求大纲，但两侧标题键与折叠态一致。
    let before_a = vcx.read(|cx| view_a.read(cx).derived_info_metrics());
    let first_a = block_entity_by_text(&view_a, "Same", vcx);
    emit_block_text_change(&first_a, "Other", vcx);
    vcx.read(|cx| {
        let view_ref = view_a.read(cx);
        assert_eq!(
            view_ref.derived_info_metrics().outline_rebuilds,
            before_a.outline_rebuilds
        );
        let outline = view_ref.outline_contribution(cx);
        assert_eq!(outline.entries[1].id.as_ref(), "heading/h2/other#0");
        assert_eq!(outline.entries[2].id.as_ref(), "heading/h2/same#0");
    });
    assert!(vcx.update(|_window, cx| {
        view_b.update(cx, |view, cx| view.sync_from_shared_document(cx))
    }));
    vcx.read(|cx| {
        let view_b_ref = view_b.read(cx);
        assert_eq!(
            view_b_ref.derived_info_metrics().outline_rebuilds,
            0,
            "syncing title edit into closed-outline pane must stay lazy"
        );
        let outline = view_b_ref.outline_contribution(cx);
        let ids: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.id.to_string())
            .collect();
        let titles: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert_eq!(titles, vec!["Top", "Other", "same", "End"]);
        assert_eq!(ids[1], "heading/h2/other#0");
        assert_eq!(ids[2], "heading/h2/same#0");
        let second_b = view_b_ref
            .tree()
            .visible_blocks()
            .iter()
            .find(|visible| visible.entity.read(cx).display_text() == "same")
            .expect("synced second heading")
            .entity
            .clone();
        assert_eq!(
            second_b.read(cx).presentation_fold_key.as_deref(),
            Some("heading/h2/same#0")
        );
        assert!(second_b.read(cx).presentation_collapsed);
        let visible: Vec<String> = view_b_ref
            .visible_blocks_after_folds(cx)
            .into_iter()
            .map(|visible| visible.entity.read(cx).display_text().to_owned())
            .collect();
        assert!(!visible.contains(&"Child B".to_owned()));
        assert!(visible.contains(&"End".to_owned()));
    });

    // 反向：B 做仅大小写变化并同步 A，两侧标题键与折叠态保持；随后跨窗格撤销。
    let second_b = block_entity_by_text(&view_b, "same", vcx);
    let before_b = vcx.read(|cx| view_b.read(cx).derived_info_metrics());
    emit_block_text_change(&second_b, "SAME", vcx);
    assert!(vcx.update(|_window, cx| {
        view_a.update(cx, |view, cx| view.sync_from_shared_document(cx))
    }));
    vcx.read(|cx| {
        let view_a_ref = view_a.read(cx);
        let view_b_ref = view_b.read(cx);
        assert_eq!(
            view_b_ref.derived_info_metrics().outline_rebuilds,
            before_b.outline_rebuilds
        );
        let outline_a = view_a_ref.outline_contribution(cx);
        let outline_b = view_b_ref.outline_contribution(cx);
        assert_eq!(outline_a.entries[2].title.as_ref(), "SAME");
        assert_eq!(outline_b.entries[2].title.as_ref(), "SAME");
        assert_eq!(outline_a.entries[2].id, outline_b.entries[2].id);
        assert_eq!(outline_a.entries[2].id.as_ref(), "heading/h2/same#0");
        assert!(
            view_a_ref
                .tree()
                .visible_blocks()
                .iter()
                .find(|visible| visible.entity.read(cx).display_text() == "SAME")
                .expect("pane A second heading")
                .entity
                .read(cx)
                .presentation_collapsed
        );
        assert!(second_b.read(cx).presentation_collapsed);
    });
    let before_undo_a = vcx.read(|cx| view_a.read(cx).derived_info_metrics());
    vcx.update(|_window, cx| {
        assert!(view_a.read(cx).document().undo().expect("undo cross-pane"));
        assert!(view_a.update(cx, |view, cx| view.sync_from_shared_document(cx)));
        assert!(view_b.update(cx, |view, cx| view.sync_from_shared_document(cx)));
    });
    vcx.read(|cx| {
        let view_a_ref = view_a.read(cx);
        let view_b_ref = view_b.read(cx);
        assert_eq!(
            view_a_ref.derived_info_metrics().outline_rebuilds,
            before_undo_a.outline_rebuilds
        );
        let outline_a = view_a_ref.outline_contribution(cx);
        let outline_b = view_b_ref.outline_contribution(cx);
        assert_eq!(outline_a.entries[2].title.as_ref(), "same");
        assert_eq!(outline_b.entries[2].title.as_ref(), "same");
        assert_eq!(outline_a.entries[2].id.as_ref(), "heading/h2/same#0");
        assert_eq!(outline_b.entries[2].id.as_ref(), "heading/h2/same#0");
        assert!(
            view_a_ref
                .tree()
                .visible_blocks()
                .iter()
                .find(|visible| visible.entity.read(cx).display_text() == "same")
                .expect("pane A restored heading")
                .entity
                .read(cx)
                .presentation_collapsed
        );
        assert!(
            view_b_ref
                .tree()
                .visible_blocks()
                .iter()
                .find(|visible| visible.entity.read(cx).display_text() == "same")
                .expect("pane B restored heading")
                .entity
                .read(cx)
                .presentation_collapsed
        );
    });
}

/// 虚拟混排文档的大纲按需构建必须走持久区域树候选剪枝，并覆盖普通段落位移与
/// 普通段变标题后的候选集合增量更新，确保不回到全量逻辑根元数据扫描。
#[gpui::test]
fn virtual_mixed_document_lazy_outline_tracks_edits_and_new_headings(cx: &mut TestAppContext) {
    let mut source = String::new();
    for index in 0..320usize {
        if index % 80 == 0 {
            source.push_str(&format!("## Heading {index}\n\n"));
        } else {
            source.push_str(&format!("Paragraph {index}\n\n"));
        }
    }
    let heading_lines: Vec<usize> = source
        .split('\n')
        .enumerate()
        .filter_map(|(line, text)| text.starts_with("## Heading ").then_some(line))
        .collect();
    let (_dir, view, vcx) = open_view(&source, cx);
    assert!(vcx.read(|cx| view.read(cx).tree().is_virtual()));
    let paragraph = block_entity_by_text(&view, "Paragraph 1", vcx);
    let before = vcx.read(|cx| view.read(cx).derived_info_metrics());
    emit_block_text_change(&paragraph, "Paragraph 1 edited", vcx);
    let after = vcx.read(|cx| {
        let metrics = view.read(cx).derived_info_metrics();
        assert_eq!(
            metrics.outline_rebuilds, before.outline_rebuilds,
            "virtual ordinary edit must defer unrequested outline"
        );
        assert_eq!(
            metrics.incremental_char_updates,
            before.incremental_char_updates + 1
        );
        metrics
    });
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let outline = view_ref.outline_contribution(cx);
        let titles: Vec<String> = outline
            .entries
            .iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert_eq!(
            titles,
            vec![
                "Heading 0".to_owned(),
                "Heading 80".to_owned(),
                "Heading 160".to_owned(),
                "Heading 240".to_owned(),
            ]
        );
        let lines: Vec<usize> = outline
            .entries
            .iter()
            .map(|entry| entry.source_line)
            .collect();
        let expected_lines: Vec<usize> = heading_lines.iter().map(|line| line + 1).collect();
        assert_eq!(lines, expected_lines);
    });
    let after_demand = vcx.read(|cx| view.read(cx).derived_info_metrics());
    assert_eq!(after_demand.outline_rebuilds, after.outline_rebuilds + 1);

    let target_offset = vcx.read(|cx| {
        view.read(cx)
            .document()
            .text()
            .find("Paragraph 319")
            .expect("tail paragraph") as u64
    });
    replace_document_range(
        &view,
        target_offset..target_offset + "Paragraph 319".len() as u64,
        "## Added Heading 319",
        vcx,
    );
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        let titles: Vec<String> = view_ref
            .outline_contribution(cx)
            .entries
            .into_iter()
            .map(|entry| entry.title.to_string())
            .collect();
        assert!(
            titles.contains(&"Added Heading 319".to_owned()),
            "incremental projection update must refresh outline candidate set: {titles:?}"
        );
    });
}

/// 单字符慢样本仍按 4ms 预算先转后台，但后台完成后必须恢复极小编辑的增量探测，
/// 不能把后续任意单字符永久推入整文解析。
#[gpui::test]
fn slow_single_char_history_recovers_incremental_probe_without_breaking_budget(
    cx: &mut TestAppContext,
) {
    let mut source = String::new();
    for index in 0..40 {
        source.push_str(&format!("Paragraph {index} {}\n\n", "x".repeat(1800)));
    }
    let (_dir, view, vcx) = open_view(&source, cx);
    // 模拟一次超过 4ms 的单字符增量历史，且该慢样本已消耗探测机会。
    vcx.update(|_window, cx| {
        view.update(cx, |view, _| {
            view.projection_runtime.last_sync_incremental_duration_us = 20_000;
            view.projection_runtime.last_sync_incremental_span_bytes = 1;
            view.projection_runtime.sync_incremental_probe_ready = false;
        });
    });
    let sync_before = vcx.read(|cx| view.read(cx).projection_sync_updates());
    let first_offset =
        source.find("Paragraph 5 ").expect("paragraph") as u64 + "Paragraph 5 ".len() as u64;
    replace_document_range(&view, first_offset..first_offset, "!", vcx);
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.projection_sync_updates(),
            sync_before,
            "超预算单字符不得在 UI 同步重试"
        );
        assert!(view_ref.projection_tasks_started() >= 1);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.prepared_projection_revision(),
            Some(view_ref.document().revision())
        );
    });

    let second_offset = vcx.read(|cx| {
        let text = view.read(cx).document().text();
        text.find("Paragraph 7 ").expect("second paragraph") as u64 + "Paragraph 7 ".len() as u64
    });
    let sync_before_second = vcx.read(|cx| view.read(cx).projection_sync_updates());
    replace_document_range(&view, second_offset..second_offset, "?", vcx);
    assert!(
        vcx.update(|_window, cx| view.update(cx, |view, cx| view.sync_from_shared_document(cx)))
    );
    vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert!(
            view_ref.projection_sync_updates() > sync_before_second,
            "后台完成后单字符必须恢复同步增量探测"
        );
        assert_eq!(
            view_ref.prepared_projection_revision(),
            Some(view_ref.document().revision())
        );
    });
}
