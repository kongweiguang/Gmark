// @author kongweiguang

//! Markdown GFM 表格完整运行时装配、真实 GPUI 渲染、行内格式/对齐/脚注/编辑与列宽持久化回归测试。

use std::path::PathBuf;

use gmark_application::OpenEntryPoint;
use gmark_document_core::FormatId;
use gmark_plugin_markdown::{
    BlockEvent, BlockKind, MarkdownEditorSettings, MarkdownOpenOptions, MarkdownPluginFactory,
    MarkdownView, MarkdownViewMode, SharedMarkdownViewState, SharedRenderAssetManager,
    TableCellPosition, TableColumnAlignment, TableColumnLayout,
};
use gmark_ui::i18n::I18nManager;
use gmark_ui::theme::ThemeManager;
use gmark_ui::visual_preferences::VisualPreferencesManager;
use gmark_workbench::DocumentOpenRequest;
use gpui::{
    App, Context, Entity, IntoElement, Modifiers, MouseButton, ParentElement, Render, Styled,
    TestAppContext, VisualTestContext, Window, div, point, px,
};
use tempfile::TempDir;

struct MarkdownViewHost(Entity<MarkdownView>);

impl Render for MarkdownViewHost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.0.clone())
    }
}

/// 使用实际快捷键绑定，确保焦点控件与编辑器动作的分发顺序同真实应用一致。
fn init_markdown_globals(cx: &mut App) {
    gmark_ui::actions::install_keybindings(cx, &Default::default());
    cx.set_global(ThemeManager::default());
    cx.set_global(I18nManager::default());
    VisualPreferencesManager::init(cx, Default::default());
    cx.set_global(MarkdownEditorSettings::default());
    cx.set_global(SharedRenderAssetManager::default());
    if cx.try_global::<SharedMarkdownViewState>().is_none() {
        cx.set_global(SharedMarkdownViewState::default());
    }
}

fn open_markdown_path_in_window(
    path: PathBuf,
    mode: MarkdownViewMode,
    cx: &mut TestAppContext,
) -> (Entity<MarkdownView>, &mut VisualTestContext) {
    cx.update(init_markdown_globals);
    let factory = MarkdownPluginFactory::new(MarkdownOpenOptions::default());
    let handle = cx.update(|cx| {
        factory
            .create_markdown_handle(
                DocumentOpenRequest::for_path(
                    FormatId::MARKDOWN,
                    path,
                    OpenEntryPoint::WorkspaceTree,
                ),
                cx,
            )
            .expect("open markdown handle")
    });
    let view = handle.markdown_view().clone();
    cx.update(|cx| {
        view.update(cx, |v, cx| v.set_view_mode(mode, cx));
    });
    let view_for_window = view.clone();
    let (_, vcx) = cx.add_window_view(move |_window, _cx| MarkdownViewHost(view_for_window));
    (view, vcx)
}

fn open_markdown_view_in_window<'a>(
    source: &str,
    mode: MarkdownViewMode,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("table-regression.md");
    std::fs::write(&path, source).expect("write regression md");
    let (view, vcx) = open_markdown_path_in_window(path, mode, cx);
    (dir, view, vcx)
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

/// 真实 `00-rendering-showcase.md` 第 5 节 GFM 表格必须在 Live / Preview / Split 下均绑定完整
/// `TableRuntime`、对齐方式与行内格式，并通过真实 GPUI `window.draw` 产出合理高度与可见单元格。
#[gpui::test]
async fn showcase_gfm_table_renders_full_runtime_and_painted_bounds_across_views(
    cx: &mut TestAppContext,
) {
    let showcase_path = repo_root()
        .join("gmark-docs")
        .join("markdown")
        .join("00-rendering-showcase.md");

    for mode in [
        MarkdownViewMode::Live,
        MarkdownViewMode::Preview,
        MarkdownViewMode::Split,
    ] {
        let (view, vcx) = open_markdown_path_in_window(showcase_path.clone(), mode, cx);
        vcx.run_until_parked();
        vcx.refresh().expect("refresh window");

        // 视口虚拟化后，第 5 节表格默认在视口外；先按稳定块 UUID 滚入视口，
        // 再核验真实 GPUI 绘制边界，同时完整保留表格运行时与行内样式断言。
        let table_record_id = vcx.read(|cx| {
            view.read(cx)
                .tree()
                .visible_blocks()
                .iter()
                .find(|v| {
                    let b = v.entity.read(cx);
                    b.kind() == BlockKind::Table
                        && b.record.table.as_ref().is_some_and(|t| {
                            t.header.first().is_some_and(|c| c.visible_text() == "特性")
                        })
                })
                .expect("section 5 table block must exist")
                .entity
                .read(cx)
                .record
                .id
        });
        assert!(
            vcx.read(|cx| view.read(cx).scroll_to_rendered_root(table_record_id)),
            "section 5 table must be addressable in the virtual row plan in {mode:?}"
        );
        for _ in 0..3 {
            vcx.update(|_window, cx| view.update(cx, |_, cx| cx.notify()));
            vcx.refresh().expect("refresh window");
            vcx.run_until_parked();
        }

        // 触发真实绘制并检查表格语义结构、列宽对齐、行内样式与全部单元格实体。
        vcx.read(|cx| {
            let view_ref = view.read(cx);
            let table_block = view_ref
                .tree()
                .visible_blocks()
                .iter()
                .find(|v| {
                    let b = v.entity.read(cx);
                    b.kind() == BlockKind::Table
                        && b.record
                            .table
                            .as_ref()
                            .is_some_and(|t| t.header.first().is_some_and(|c| c.visible_text() == "特性"))
                })
                .expect("00-rendering-showcase.md section 5 table block must exist");

            let table_ref = table_block.entity.read(cx);
            let table_bounds = table_ref
                .last_bounds
                .expect("BlockKind::Table must record measured host bounds");
            assert!(
                table_bounds.size.width > px(300.0) && table_bounds.size.height >= px(200.0),
                "5-row section 5 GFM table must paint full width & height in {mode:?}, got {table_bounds:?}"
            );
            let runtime = table_ref
                .table_runtime
                .as_ref()
                .expect("BlockKind::Table must bind non-empty TableRuntime");
            assert_eq!(runtime.header.len(), 3, "section 5 table must have 3 header columns");
            assert_eq!(runtime.rows.len(), 4, "section 5 table must have 4 body rows");

            let expected_headers = ["特性", "示例", "适用场景"];
            let expected_alignments = [
                TableColumnAlignment::Left,
                TableColumnAlignment::Center,
                TableColumnAlignment::Right,
            ];
            let expect_read_only = mode.is_read_only_projection();

            for (col, cell) in runtime.header.iter().enumerate() {
                let cell_ref = cell.read(cx);
                assert!(cell_ref.is_table_cell());
                assert_eq!(
                    cell_ref.table_cell_position(),
                    Some(TableCellPosition { row: 0, column: col })
                );
                assert_eq!(cell_ref.table_cell_alignment(), Some(expected_alignments[col]));
                assert_eq!(cell_ref.display_text(), expected_headers[col]);
                assert_eq!(cell_ref.is_read_only(), expect_read_only);
                let bounds = cell_ref
                    .last_bounds
                    .expect("header cell must be painted by GPUI window.draw");
                assert!(
                    bounds.size.width > px(100.0) && bounds.size.height > px(16.0),
                    "header cell ({col}) bounds must not collapse in {mode:?}: {bounds:?}"
                );
            }

            // 核验数据行内容、对齐、粗体/行内代码/链接行内样式与真实绘制边界。
            let bold_cell = runtime.rows[0][1].read(cx);
            assert_eq!(bold_cell.display_text(), "粗体");
            assert!(
                bold_cell.inline_spans().iter().any(|s| s.style.bold),
                "bold cell must retain bold inline style"
            );

            let code_cell = runtime.rows[1][1].read(cx);
            assert_eq!(code_cell.display_text(), "cargo test");
            assert!(
                code_cell.inline_spans().iter().any(|s| s.style.code),
                "code cell must retain inline code style"
            );

            let link_cell = runtime.rows[2][1].read(cx);
            assert_eq!(link_cell.display_text(), "Gmark");
            assert!(
                link_cell
                    .inline_spans()
                    .iter()
                    .any(|s| s.link.as_ref().is_some_and(|l| l.open_target.contains("github.com/kongweiguang/gmark"))),
                "link cell must retain rendered link metadata"
            );

            for (row_idx, row) in runtime.rows.iter().enumerate() {
                assert_eq!(row.len(), 3);
                for (col, cell) in row.iter().enumerate() {
                    let cell_ref = cell.read(cx);
                    assert!(cell_ref.is_table_cell());
                    assert_eq!(
                        cell_ref.table_cell_position(),
                        Some(TableCellPosition {
                            row: row_idx + 1,
                            column: col,
                        })
                    );
                    assert_eq!(cell_ref.table_cell_alignment(), Some(expected_alignments[col]));
                    assert_eq!(cell_ref.is_read_only(), expect_read_only);
                    assert!(
                        !cell_ref.display_text().trim().is_empty(),
                        "body cell ({row_idx}, {col}) must have non-empty visible text"
                    );
                    let bounds = cell_ref
                        .last_bounds
                        .expect("body cell must be painted by GPUI window.draw");
                    assert!(
                        bounds.size.width > px(10.0) && bounds.size.height > px(10.0),
                        "body cell ({row_idx}, {col}) bounds must be non-empty in {mode:?}: {bounds:?}"
                    );
                }
            }
        });

        let surface_bounds = vcx
            .debug_bounds("table-surface")
            .expect("table-surface must render in GPUI window");
        let hscroll_bounds = vcx
            .debug_bounds("table-horizontal-scroll")
            .expect("table-horizontal-scroll must render in GPUI window");
        assert!(
            surface_bounds.size.width > px(120.0) && surface_bounds.size.height >= px(120.0),
            "GFM table surface must have reasonable rendered height in {mode:?}, got {surface_bounds:?}"
        );
        assert!(
            surface_bounds.size.width >= px(300.0)
                && f32::from(surface_bounds.size.width)
                    <= f32::from(hscroll_bounds.size.width) + 2.0,
            "normal GFM table surface width ({:?}) must stay readable and within host scroll width ({:?}) in {mode:?}",
            surface_bounds.size.width,
            hscroll_bounds.size.width
        );
    }
}

/// 核验表格单元格内脚注关联与回跳、单元格编辑同步回写、行列追加、模式切换只读传播、
/// Callout 内嵌表格及列宽在 `SharedMarkdownViewState` 中的跨视图持久化。
#[gpui::test]
async fn table_cells_support_footnotes_editing_append_callout_and_layout_persistence(
    cx: &mut TestAppContext,
) {
    let source = concat!(
        "| 特性 | 示例 | 说明 |\n",
        "| :--- | :---: | ---: |\n",
        "| 文本 | **粗体** | 说明内容[^t1] |\n",
        "| 代码 | `cargo test` | [Gmark](https://example.com) |\n\n",
        "> [!IMPORTANT]\n",
        "> | 嵌套列 | 值 |\n",
        "> | :--- | ---: |\n",
        "> | 公式 | $a^2 + b^2 = c^2$ |\n\n",
        "[^t1]: 表格单元格内的脚注定义。\n",
    );

    let (dir, view, vcx) = open_markdown_view_in_window(source, MarkdownViewMode::Live, cx);
    let file_path = dir.path().join("table-regression.md");
    vcx.run_until_parked();

    let (table_entity, cell_0_2, def_entity) = vcx.read(|cx| {
        let view_ref = view.read(cx);
        assert_eq!(
            view_ref.footnote_registry().ordinal("t1"),
            Some(1),
            "footnote inside table cell must register ordinal 1"
        );

        let tables: Vec<Entity<gmark_plugin_markdown::Block>> = view_ref
            .tree()
            .visible_blocks()
            .iter()
            .filter(|v| v.entity.read(cx).kind() == BlockKind::Table)
            .map(|v| v.entity.clone())
            .collect();
        assert_eq!(
            tables.len(),
            2,
            "both root table and Callout-nested table must exist"
        );
        for table in &tables {
            assert!(
                table.read(cx).table_runtime.is_some(),
                "every BlockKind::Table (including inside Callout) must have TableRuntime"
            );
        }

        let root_table = tables[0].clone();
        let runtime = root_table
            .read(cx)
            .table_runtime
            .clone()
            .expect("root table runtime");
        let cell = runtime.rows[0][2].clone();
        assert!(
            cell.read(cx).display_text().contains('\u{00B9}'),
            "footnote ref inside table cell must render superscript ¹: {}",
            cell.read(cx).display_text()
        );

        let def_block = view_ref
            .tree()
            .visible_blocks()
            .iter()
            .find(|v| v.entity.read(cx).kind() == BlockKind::FootnoteDefinition)
            .expect("footnote definition")
            .entity
            .clone();

        (root_table, cell, def_block)
    });

    // 1) 从脚注定义回跳必须能定位回表格单元格。
    def_entity.update(vcx, |_block, cx| {
        cx.emit(BlockEvent::RequestJumpToFootnoteBackref {
            id: "t1".to_owned(),
        });
    });
    vcx.run_until_parked();
    assert_eq!(
        vcx.read(|cx| view.read(cx).active_block_id()),
        Some(cell_0_2.entity_id()),
        "footnote backref must focus the referencing table cell"
    );

    // 2) 编辑表格单元格后，变更必须同步回 `table.record.table` 与 `SharedMarkdownDocument`。
    cell_0_2.update(vcx, |cell, cx| {
        let len = cell.display_text().len();
        cell.replace_text_in_visible_range(0..len, "已更新单元格", None, false, cx);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let doc_text = view.read(cx).document().text();
        assert!(
            doc_text.contains("已更新单元格"),
            "edited table cell must commit back to SharedMarkdownDocument, got:\n{doc_text}"
        );
    });

    // 3) 追加行与追加列事件必须更新 TableRuntime 并同步到共享文档。
    table_entity.update(vcx, |_block, cx| {
        cx.emit(BlockEvent::RequestAppendTableRow);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let runtime = table_entity
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime after append row");
        assert_eq!(runtime.rows.len(), 3, "append row must add one body row");
    });

    table_entity.update(vcx, |_block, cx| {
        cx.emit(BlockEvent::RequestAppendTableColumn);
    });
    vcx.run_until_parked();
    vcx.read(|cx| {
        let runtime = table_entity
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("table runtime after append column");
        assert_eq!(
            runtime.header.len(),
            4,
            "append column must add one header column"
        );
    });

    // 4) 切换 Live -> Preview -> Live 必须同步表格单元格的只读状态。
    view.update(vcx, |v, cx| v.set_view_mode(MarkdownViewMode::Preview, cx));
    vcx.run_until_parked();
    vcx.read(|cx| {
        let runtime = table_entity
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("runtime");
        assert!(runtime.header.iter().all(|c| c.read(cx).is_read_only()));
    });
    view.update(vcx, |v, cx| v.set_view_mode(MarkdownViewMode::Live, cx));
    vcx.run_until_parked();
    vcx.read(|cx| {
        let runtime = table_entity
            .read(cx)
            .table_runtime
            .as_ref()
            .expect("runtime");
        assert!(runtime.header.iter().all(|c| !c.read(cx).is_read_only()));
    });

    // 5) 列宽变更经 `SharedMarkdownViewState` 持久化，重开同一路径时自动恢复。
    let key = vcx.read(|cx| {
        table_entity
            .read(cx)
            .table_view_key
            .clone()
            .expect("table_view_key must be assigned")
            .to_string()
    });
    let expected_fractions = vec![0.5, 0.2, 0.2, 0.1];
    table_entity.update(vcx, |_block, cx| {
        cx.emit(BlockEvent::TableColumnLayoutChanged {
            key: key.clone(),
            fractions: expected_fractions.clone(),
        });
    });
    vcx.run_until_parked();

    // 落盘后再重新打开同一文件，核验 `SharedMarkdownViewState` 恢复列宽。
    let latest_doc = vcx.read(|cx| view.read(cx).document().text());
    std::fs::write(&file_path, latest_doc).expect("persist updated markdown");
    let (reopened_view, reopened_vcx) =
        open_markdown_path_in_window(file_path, MarkdownViewMode::Live, cx);
    reopened_vcx.run_until_parked();
    reopened_vcx.read(|cx| {
        let table = reopened_view
            .read(cx)
            .tree()
            .visible_blocks()
            .iter()
            .find(|v| v.entity.read(cx).kind() == BlockKind::Table)
            .expect("reopened table")
            .entity
            .clone();
        let restored = table
            .read(cx)
            .table_column_layout
            .as_ref()
            .expect("restored table_column_layout");
        assert_eq!(restored.fractions().len(), 4);
        assert!(
            (restored.fraction(0) - 0.5).abs() < 0.01,
            "restored first column fraction must match persisted layout, got {:?}",
            restored.fractions()
        );
    });
}

/// 最后一格的文本必须位于外框内侧，避免固定行宽挤出边框并裁掉焦点环。
#[gpui::test]
async fn last_table_cell_stays_inside_surface_border(cx: &mut TestAppContext) {
    for source in [
        "| 标题 |\n| --- |\n| 内容 |\n",
        "| 第一列 | 第二列 |\n| --- | --- |\n| a | b |\n",
    ] {
        let (_dir, view, vcx) = open_markdown_view_in_window(source, MarkdownViewMode::Live, cx);
        vcx.run_until_parked();
        let surface = vcx
            .debug_bounds("table-surface")
            .expect("table surface rendered");
        vcx.read(|cx| {
            let view_ref = view.read(cx);
            let visible = view_ref.tree().visible_blocks();
            let table = visible
                .iter()
                .find(|entry| entry.entity.read(cx).kind() == BlockKind::Table)
                .expect("table exists");
            let table = table.entity.read(cx);
            let runtime = table.table_runtime.as_ref().expect("table runtime exists");
            let cell = runtime
                .rows
                .last()
                .and_then(|row| row.last())
                .expect("last cell exists");
            let text = cell
                .read(cx)
                .last_bounds
                .expect("last cell text was painted");
            let style = &cx.global::<ThemeManager>().current().markdown_style.blocks;
            let expected_inset =
                style.table_cell_padding_x.max(12.0) + 2.0 * style.table_border_width;
            assert!(
                surface.right() - text.right() + px(0.5) >= px(expected_inset),
                "last cell must stay inside surface: surface={surface:?}, text={text:?}"
            );
        });
    }
}

#[path = "table_rendering_regressions/resize.rs"]
mod resize;
