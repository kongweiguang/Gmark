// @author kongweiguang

//! 1.5 projection scheduling/budget/subscription recovery and 2.1 stable entity reuse regression tests.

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

/// Consecutive block heading edits may be merged into the same undo group by default; explicitly split non-merging groups before the step-by-step undo regression.
fn prepare_non_coalescible_undo(block: &Entity<crate::Block>, vcx: &mut VisualTestContext) {
    vcx.update(|_window, cx| {
        block.update(cx, |block, cx| {
            block.prepare_undo_capture(crate::blocks::UndoCaptureKind::NonCoalescible, cx);
        });
    });
}

/// The real input handler appends a character at the end of the heading block, pinning the coordinate path of an empty-range insertion at the no-trailing-newline end-of-document boundary.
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

    // The first large-scale change triggers a background projection task.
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

    // The next two consecutive changes keep only one latest pending item and do not start a second parallel execution.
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
    // Only the first duplicate paragraph is modified: the second duplicate paragraph must keep its own entity.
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

    // Swapping list item sources: identical line ranges or content hashes must not wrongly swap the A/B entities.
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
    // The other view installs from the shared immutable result after the task completes, without starting a second parse.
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

#[path = "projection_runtime_tests/derived_state.rs"]
mod derived_state;
#[path = "projection_runtime_tests/headings.rs"]
mod headings;
#[path = "projection_runtime_tests/installation.rs"]
mod installation;
#[path = "projection_runtime_tests/materialization.rs"]
mod materialization;
#[path = "projection_runtime_tests/outline.rs"]
mod outline;
