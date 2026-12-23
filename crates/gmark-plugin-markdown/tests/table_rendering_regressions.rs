// @author kongweiguang

//! Markdown GFM 表格完整运行时装配、真实 GPUI 渲染、行内格式/对齐/脚注/编辑与列宽持久化回归测试。

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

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
    App, Context, Entity, InteractiveElement, IntoElement, Modifiers, MouseButton, ParentElement,
    PlatformInput, Render, ScrollDelta, ScrollEvent, Styled, TestAppContext, TouchPhase,
    VisualTestContext, Window, div, point, px,
};
use tempfile::TempDir;

type OuterEvents = Rc<Cell<usize>>;
type ScrollPoint = gpui::Point<gpui::Pixels>;
type Opened<'a> = (Entity<MarkdownView>, OuterEvents, &'a mut VisualTestContext);

struct MarkdownViewHost(Entity<MarkdownView>, OuterEvents);

impl Render for MarkdownViewHost {
    /// 在 MarkdownView 外层累计越过视图子树的滚轮事件，验证事件确实停在表格边界。
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let outer = self.1.clone();
        div()
            .size_full()
            .on_scroll(move |_, _, _| outer.set(outer.get() + 1))
            .child(self.0.clone())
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

/// 统一 Markdown 打开与宿主构造；外层宿主只累计越过视图的滚轮事件次数，不重复产品轴判定。
fn open_markdown_path_with_probe<'a>(
    path: PathBuf,
    mode: MarkdownViewMode,
    cx: &'a mut TestAppContext,
) -> Opened<'a> {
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
    let outer = Rc::new(Cell::new(0));
    let view_for_window = view.clone();
    let outer_for_window = outer.clone();
    let (_, vcx) =
        cx.add_window_view(move |_window, _cx| MarkdownViewHost(view_for_window, outer_for_window));
    (view, outer, vcx)
}

/// 用临时 Markdown 文档复用统一打开路径与宿主，供既有表格渲染与编辑回归使用。
fn open_markdown_view_in_window<'a>(
    source: &str,
    mode: MarkdownViewMode,
    cx: &'a mut TestAppContext,
) -> (TempDir, Entity<MarkdownView>, &'a mut VisualTestContext) {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("table-regression.md");
    std::fs::write(&path, source).expect("write regression md");
    let (view, _, vcx) = open_markdown_path_with_probe(path, mode, cx);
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
        let (view, _, vcx) = open_markdown_path_with_probe(showcase_path.clone(), mode, cx);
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
    let (reopened_view, _, reopened_vcx) =
        open_markdown_path_with_probe(file_path, MarkdownViewMode::Live, cx);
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

/// 刷新真实帧，让 GPUI 完成滚动钳制并更新绘制边界。
fn draw_scroll_frames(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>, frames: usize) {
    for _ in 0..frames {
        vcx.update(|window, cx| {
            view.update(cx, |_, cx| cx.notify());
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
    }
}

/// 短前缀让表格初始可见，后置正文保证表格内普通纵滚与连续事件仍可观察。
fn table_fixture(table: &str) -> String {
    let tail: String = (0..30)
        .map(|i| format!("后置段落 {i} 保持正文可纵向滚动。\n\n"))
        .collect();
    format!("前置段落 A。\n\n前置段落 B。\n\n{table}\n\n{tail}")
}

/// GFM Live/Preview 与 HTML 表格共用滚动矩阵，保留真实轴位移、外层计数与完整输入覆盖。
fn run_table_scroll_matrix(
    cx: &mut TestAppContext,
    source: &str,
    mode: MarkdownViewMode,
    selectors: (&'static str, &'static str),
) {
    let (scroll_sel, content_sel) = selectors;
    let _dir = TempDir::new().expect("tempdir");
    let path = _dir.path().join("table-scroll.md");
    std::fs::write(&path, source).expect("write md");
    let (view, outer, vcx) = open_markdown_path_with_probe(path, mode, cx);
    draw_scroll_frames(vcx, &view, 3);
    // 读取正文纵向偏移与表格相对横向容器的真实绘制位置，避免依赖内部滚动句柄。
    let snap = |vcx: &mut VisualTestContext| -> (f32, f32, f32) {
        let y = vcx.read(|cx| view.read(cx).rendered_scroll_offset_y());
        let scroll = vcx.debug_bounds(scroll_sel).expect("scroll");
        let content = vcx.debug_bounds(content_sel).expect("content");
        (
            y,
            f32::from(content.left() - scroll.left()),
            f32::from(content.top()),
        )
    };
    // 复用平台滚轮事件形状（Lines/Pixels 与修饰键），走真实 GPUI 分发路径。
    let ev = |at: ScrollPoint, delta: ScrollDelta, m: Modifiers| ScrollEvent {
        position: at,
        delta,
        modifiers: m,
        ..Default::default()
    };
    let scroll = vcx.debug_bounds(scroll_sel).expect("scroll");
    let content = vcx.debug_bounds(content_sel).expect("content");
    assert!(
        content.size.width > scroll.size.width + px(100.0),
        "overflow"
    );
    let (y0, rel0, top0) = snap(vcx);
    let max_y = vcx.read(|cx| view.read(cx).rendered_max_scroll_offset_y());
    assert!(max_y > 200.0, "not scrollable");
    // 计算表格当前可见中心，保证正文滚动或横向滚动后事件仍命中表格。
    let hover_point = |vcx: &mut VisualTestContext| -> ScrollPoint {
        let scroll = vcx.debug_bounds(scroll_sel).expect("scroll");
        let content = vcx.debug_bounds(content_sel).expect("content");
        let (l, r) = (
            scroll.left().max(content.left()),
            scroll.right().min(content.right()),
        );
        let (t, b) = (
            scroll.top().max(content.top()),
            scroll.bottom().min(content.bottom()),
        );
        assert!(r > l + px(2.0) && b > t + px(2.0), "no hit");
        point((l + r) / 2.0, (t + b) / 2.0)
    };
    // 发送单个真实事件并刷新帧，等待 GPUI 钳制滚动偏移后返回快照。
    let send_event = |vcx: &mut VisualTestContext, event: ScrollEvent| -> (f32, f32, f32) {
        vcx.simulate_event(event);
        draw_scroll_frames(vcx, &view, 2);
        snap(vcx)
    };
    // 发送单次或同帧连续的 Lines 事件，覆盖快速连续滚轮在下一帧前的合并路径。
    let lines = |vcx: &mut VisualTestContext,
                 at: ScrollPoint,
                 dx: f32,
                 dy: f32,
                 m: Modifiers,
                 n: usize|
     -> (f32, f32, f32) {
        if n == 1 {
            return send_event(vcx, ev(at, ScrollDelta::Lines(point(dx, dy)), m));
        }
        vcx.update(|window, cx| {
            for _ in 0..n {
                let event = ev(at, ScrollDelta::Lines(point(dx, dy)), m);
                window.dispatch_event(PlatformInput::Scroll(event), cx);
            }
        });
        vcx.run_until_parked();
        draw_scroll_frames(vcx, &view, 2);
        snap(vcx)
    };
    let mut hover = hover_point(vcx);
    vcx.simulate_mouse_move(hover, None, Modifiers::shift());
    let outer0 = outer.get();
    // 横向步骤统一断言正文不动且外层未收到事件，并返回快照供轴位移断言复用。
    let check_h = |vcx: &mut VisualTestContext,
                   step: &str,
                   dx: f32,
                   m: Modifiers,
                   n: usize|
     -> (f32, f32, f32) {
        let s = lines(vcx, hover, dx, 0.0, m, n);
        assert_eq!(s.0.round(), y0.round(), "{step}: body y moved");
        assert_eq!(s.2.round(), top0.round(), "{step}: body top moved");
        assert_eq!(outer.get(), outer0, "{step}: leaked scroll");
        s
    };

    let s1 = check_h(vcx, "Shift+wheel", -3.0, Modifiers::shift(), 1);
    assert!(s1.1 < rel0 - 1.0, "Shift+wheel must move x");
    let s2 = check_h(vcx, "continuous", -3.0, Modifiers::shift(), 4);
    assert!(s2.1 < s1.1 - 1.0, "continuous input must move x");
    for (step, dx, left) in [("right edge", -20.0, false), ("left edge", 20.0, true)] {
        let edge = check_h(vcx, step, dx, Modifiers::shift(), 80);
        if left {
            assert!(edge.1.abs() < 1.0, "{step} left clamp");
        } else {
            let content = vcx.debug_bounds(content_sel).expect("content");
            let scroll = vcx.debug_bounds(scroll_sel).expect("scroll");
            assert!(
                content.right() <= scroll.right() + px(2.0),
                "{step} right clamp"
            );
        }
        let again = check_h(vcx, step, dx / 2.0, Modifiers::shift(), 1);
        assert!((again.1 - edge.1).abs() < 0.5, "{step} repeat clamp");
    }
    let native = check_h(vcx, "native", -3.0, Modifiers::none(), 1);
    assert!(native.1 < -1.0, "native horizontal wheel must move x");
    let track_x = send_event(
        vcx,
        ev(
            hover,
            ScrollDelta::Pixels(point(px(-24.0), px(0.0))),
            Modifiers::none(),
        ),
    );
    assert!(
        ((track_x.1 - native.1) + 24.0).abs() < 0.75
            && (track_x.0 - y0).abs() < 0.05
            && (track_x.2 - top0).abs() < 0.05
            && outer.get() == outer0,
        "horizontal trackpad must move x only and stay owned"
    );

    let mut prev = track_x;
    for (step, delta) in [
        ("vertical wheel", ScrollDelta::Lines(point(0.0, -3.0))),
        (
            "vertical trackpad",
            ScrollDelta::Pixels(point(px(0.0), px(-36.0))),
        ),
    ] {
        hover = hover_point(vcx);
        vcx.simulate_mouse_move(hover, None, Modifiers::none());
        let outer_before = outer.get();
        let s = send_event(vcx, ev(hover, delta, Modifiers::none()));
        assert!(
            outer.get() > outer_before
                && s.0 < prev.0 - 10.0
                && s.2 < prev.2 - 10.0
                && (s.1 - prev.1).abs() < 0.5,
            "{step} body/bubble"
        );
        prev = s;
    }
    hover = hover_point(vcx);
    vcx.simulate_mouse_move(hover, None, Modifiers::none());
    let outer_dual = outer.get();
    let mut dual = ev(
        hover,
        ScrollDelta::Pixels(point(px(-36.0), px(-24.0))),
        Modifiers::none(),
    );
    dual.touch_phase = TouchPhase::Started;
    let s = send_event(vcx, dual);
    assert!(
        ((s.1 - prev.1) + 36.0).abs() < 0.75
            && (s.0 - prev.0 + 24.0).abs() < 1.5
            && s.2 < prev.2 - 10.0
            && outer.get() > outer_dual,
        "dual-axis split/bubble"
    );
}

/// GFM 表格在 Live/Preview 两种真实渲染路径上的滚动归属与轴位移回归。
#[gpui::test]
async fn table_shift_wheel_scrolls_horizontally_without_axis_bleed(cx: &mut TestAppContext) {
    // 使用真实多列表格触发横向溢出（单列长词现在自动折行贴合视口）。
    const COLS: usize = 24;
    let header: String = (0..COLS).map(|c| format!(" 列{c} |")).collect();
    let sep: String = (0..COLS).map(|_| " --- |").collect();
    let row: String = (0..COLS).map(|c| format!(" 值{c} |")).collect();
    let source = table_fixture(&format!("|{header}\n|{sep}\n|{row}"));
    let selectors = ("table-horizontal-scroll", "table-surface");
    for mode in [MarkdownViewMode::Live, MarkdownViewMode::Preview] {
        run_table_scroll_matrix(cx, &source, mode, selectors);
    }
}

/// 内嵌 HTML 表格复用同一滚动边界归属，覆盖 Shift 横移、两端继续滚与普通纵滚。
#[gpui::test]
async fn html_table_shift_wheel_stops_at_table_scroll_boundary(cx: &mut TestAppContext) {
    let head: String = (0..16).map(|c| format!("<th>列 {c}</th>")).collect();
    let tail: String = (1..16).map(|c| format!("<td>值 {c}</td>")).collect();
    let html = format!(
        "<table>\n<tr>{head}</tr>\n<tr><td>{}</td>{tail}</tr>\n</table>",
        "html_wide_table_token".repeat(100)
    );
    let source = table_fixture(&html);
    let selectors = ("html-table-scroll", "html-table-content");
    run_table_scroll_matrix(cx, &source, MarkdownViewMode::Live, selectors);
}

#[path = "table_rendering_regressions/resize.rs"]
mod resize;
