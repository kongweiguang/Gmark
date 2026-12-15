// @author kongweiguang

use super::*;

/// 验证跨块选区末端右缘外右键不保留跨块选区，粘贴只按命中位置插入而不覆盖选区内容。
#[gpui::test]
fn right_click_just_outside_cross_selection_edge_inserts_instead_of_replacing(
    cx: &mut TestAppContext,
) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-cross-edge.md", "First\n\nSecond\n\nThird", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    let first_len = vcx.read(|cx| blocks[0].read(cx).selectable_clean_text().len());
    let second_len = vcx.read(|cx| blocks[1].read(cx).selectable_clean_text().len());
    let selection = CrossBlockSelection {
        anchor_block: blocks[0].entity_id(),
        anchor_offset: 0,
        head_block: blocks[1].entity_id(),
        head_offset: second_len,
    };
    vcx.update(|_window, cx| {
        view.update(cx, |view, cx| {
            view.set_cross_block_selection(Some(selection.clone()), cx);
        });
    });
    render_frames(vcx, &view, 2);
    assert!(first_len > 0 && second_len > 0);

    let hit = point_at_clean_offset_with_dx(&blocks[1], second_len, px(0.5), &view, vcx);
    right_click_at(vcx, &view, hit);
    assert_context_menu_open(vcx, &workbench, false);
    vcx.read(|cx| {
        assert!(view.read(cx).cross_block_selection().is_none());
        assert_eq!(
            blocks[1].read(cx).selection_clean_range(),
            second_len..second_len
        );
    });
    write_test_clipboard(vcx, "X");
    assert_eq!(
        dispatch_context_paste(vcx, &workbench),
        CommandDispatchResult::Handled
    );
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "First\n\nSecondX\n\nThird"
        );
    });
}

/// 验证模态弹窗取消后焦点回到实际聚焦块而非视图根，Ctrl+V 与输入仍作用于原块。
#[gpui::test]
fn modal_cancel_restores_focused_block_and_keyboard_paste(cx: &mut TestAppContext) {
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-modal-focus.md", "Alpha\n\nBravo", cx);
    render_frames(vcx, &view, 3);
    let blocks = visible_blocks(vcx, &view);
    focus_and_caret(vcx, &blocks[0], 2);
    render_frames(vcx, &view, 2);
    vcx.update(|window, cx| {
        assert!(blocks[0].read(cx).focus_handle.is_focused(window));
        workbench.update(cx, |wb, cx| {
            wb.open_modal(
                ModalDialogState::Info(InfoModal {
                    title: "Info".into(),
                    body: "modal body".into(),
                    warning: false,
                }),
                cx,
            );
        });
    });
    render_frames(vcx, &view, 2);
    vcx.update(|window, cx| {
        assert!(!blocks[0].read(cx).focus_handle.is_focused(window));
    });
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    render_frames(vcx, &view, 1);
    vcx.update(|window, cx| {
        assert!(
            blocks[0].read(cx).focus_handle.is_focused(window),
            "closing modal must restore focus to the focused block for keyboard input"
        );
    });
    write_test_clipboard(vcx, "X");
    vcx.simulate_keystrokes("ctrl-v");
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "AlXpha\n\nBravo"
        );
    });
}

/// 按正文目标段重新定位块实体，使三个入口和撤销后的再次粘贴都基于当前块树。
fn target_block(vcx: &mut VisualTestContext, view: &Entity<MarkdownView>) -> Entity<Block> {
    let blocks = visible_blocks(vcx, view);
    vcx.read(|cx| {
        blocks
            .into_iter()
            .find(|block| block.read(cx).selectable_clean_text() == "Target")
            .expect("Target paragraph")
    })
}

/// 统一三个入口的焦点与选区前提，按 clean 偏移换算投影选区并通知块事件。
fn select_clean_range(vcx: &mut VisualTestContext, block: &Entity<Block>, range: Range<usize>) {
    vcx.update(|window, cx| {
        block.update(cx, |blk, cx| {
            blk.focus_handle.focus(window, cx);
            blk.selected_range = blk.clean_to_current_range(range);
            blk.selection_reversed = false;
            cx.emit(BlockEvent::SelectionChanged);
        });
    });
}

/// 挂载真实自绘菜单栏并把 `shell:paste` 接到桌面组合根同款 `Paste` 动作派发，
/// 让菜单回归实际经过抢焦恢复、壳层指令和焦点块动作路由而非直接调用视图内部方法。
fn attach_shell_paste_menu(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
) -> Entity<MenuBarView> {
    vcx.update(|_window, cx| {
        let weak_wb = workbench.downgrade();
        let menu_bar = cx.new(|cx| {
            let mut bar = MenuBarView::new(weak_wb.clone(), cx);
            bar.set_on_shell_action(Arc::new(|action, window, cx| {
                if let ShellChromeAction::Custom(command) = action
                    && command.as_ref() == "shell:paste"
                {
                    window.dispatch_action(Box::new(Paste), cx);
                }
            }));
            bar
        });
        workbench.update(cx, |wb, cx| {
            wb.set_chrome_slot(
                Box::new(
                    StandardChromeSlot::for_workbench(weak_wb).with_menu_bar(menu_bar.clone()),
                ),
                cx,
            );
        });
        menu_bar
    })
}

/// 点击真实“编辑 > 粘贴”菜单项触发 `shell:paste`，保留自绘菜单的焦点保存/恢复流程。
fn activate_shell_paste_menu(vcx: &mut VisualTestContext, menu_bar: &Entity<MenuBarView>) {
    vcx.update(|window, cx| {
        menu_bar.update(cx, |bar, cx| {
            let menu_index = bar
                .menus()
                .iter()
                .position(|menu| menu.id.as_ref() == "menu.edit")
                .expect("edit menu");
            let item_index = bar
                .find_item_index(menu_index, "menu.edit.paste")
                .expect("paste menu item");
            bar.toggle_menu_with_focus(menu_index, window, cx);
            assert!(bar.activate_item(menu_index, item_index, window, cx));
        });
    });
    vcx.run_until_parked();
}

/// 通过工作台撤销命令执行一次撤销并绘制一帧，核对粘贴只生成一个不可拆分的撤销步骤。
fn undo_once(
    vcx: &mut VisualTestContext,
    workbench: &Entity<Workbench>,
    view: &Entity<MarkdownView>,
) {
    vcx.update(|window, cx| {
        workbench.update(cx, |wb, cx| {
            assert_eq!(
                wb.dispatch_document_command(DocumentCommand::Undo, window, cx),
                CommandDispatchResult::Handled,
                "one paste must be a single undo step"
            );
        });
    });
    render_frames(vcx, view, 1);
}

/// 同一窗口和 TestAppContext 剪贴板依次经真实 Ctrl+V、自绘 shell:paste 菜单与右键命中执行，
/// 断言三入口得到同一正文且每次只占一个撤销步骤，其它段落始终不变。
fn assert_three_smart_entry_paths(
    cx: &mut TestAppContext,
    file_name: &str,
    clipboard: &str,
    expected: &str,
) {
    let original = "Lead\n\nTarget\n\nEnd";
    let (_dir, workbench, view, vcx) = open_markdown_in_workbench(file_name, original, cx);
    let menu_bar = attach_shell_paste_menu(vcx, &workbench);
    render_frames(vcx, &view, 3);
    write_test_clipboard(vcx, clipboard);

    for path in ["keyboard", "shell-menu", "right-click"] {
        let block = target_block(vcx, &view);
        let len = vcx.read(|cx| block.read(cx).selectable_clean_text().len());
        assert_eq!(len, "Target".len());
        select_clean_range(vcx, &block, 0..len);
        render_frames(vcx, &view, 2);
        match path {
            "keyboard" => {
                vcx.simulate_keystrokes("ctrl-v");
                render_frames(vcx, &view, 1);
            }
            "shell-menu" => {
                activate_shell_paste_menu(vcx, &menu_bar);
                render_frames(vcx, &view, 1);
            }
            _ => {
                let hit = point_at_clean_offset(&block, len / 2, &view, vcx);
                right_click_at(vcx, &view, hit);
                assert_context_menu_open(vcx, &workbench, false);
                assert_eq!(
                    dispatch_context_paste(vcx, &workbench),
                    CommandDispatchResult::Handled
                );
                render_frames(vcx, &view, 1);
                dismiss_context_menu(vcx, &view);
            }
        }
        vcx.read(|cx| {
            assert_eq!(
                view.read(cx).markdown_source_snapshot(cx),
                expected,
                "entry path {path} must produce identical smart paste result"
            );
        });
        undo_once(vcx, &workbench, &view);
        vcx.read(|cx| {
            assert_eq!(
                view.read(cx).markdown_source_snapshot(cx),
                original,
                "entry path {path} must undo in one step and preserve other paragraphs"
            );
        });
    }
}

/// TSV 矩阵经键盘、shell:paste 菜单和右键三入口都必须生成同一原生表格，保留前后段落并单次撤销。
#[gpui::test]
fn smart_paste_tsv_matrix_matches_three_entries_and_single_undo(cx: &mut TestAppContext) {
    assert_three_smart_entry_paths(
        cx,
        "context-smart-tsv-paths.md",
        "Name\tAge\nAlice\t30\nBob\t41",
        "Lead\n\n| Name | Age |\n| --- | --- |\n| Alice | 30 |\n| Bob | 41 |\n\nEnd",
    );
}

/// URL 粘贴在选中文字上经三个真实入口都必须生成同一 Markdown 链接，保留其它段落并单次撤销。
#[gpui::test]
fn smart_paste_url_selection_matches_three_entries_and_single_undo(cx: &mut TestAppContext) {
    assert_three_smart_entry_paths(
        cx,
        "context-smart-url-paths.md",
        "https://example.com/docs",
        "Lead\n\n[Target](https://example.com/docs)\n\nEnd",
    );
}

/// 真实 Alt 组合快捷键必须绕过 TSV 与 URL 转换，按纯文本覆盖选区且每次仅占一次撤销。
#[gpui::test]
fn plain_text_shortcut_bypasses_tsv_and_url_with_single_undo(cx: &mut TestAppContext) {
    let original = "Lead\n\nTarget\n\nEnd";
    let (_dir, workbench, view, vcx) =
        open_markdown_in_workbench("context-plain-shortcut.md", original, cx);
    render_frames(vcx, &view, 3);
    let tsv = "Name\tAge\nAlice\t30\nBob\t41";
    write_test_clipboard(vcx, tsv);
    let block = target_block(vcx, &view);
    let len = vcx.read(|cx| block.read(cx).selectable_clean_text().len());
    select_clean_range(vcx, &block, 0..len);
    render_frames(vcx, &view, 2);
    vcx.simulate_keystrokes("ctrl-alt-shift-v");
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "Lead\n\nName\tAge\n\nAlice\t30\n\nBob\t41\n\nEnd",
            "explicit plain text must keep raw TSV rows and tabs without table conversion"
        );
    });
    undo_once(vcx, &workbench, &view);
    vcx.read(|cx| assert_eq!(view.read(cx).markdown_source_snapshot(cx), original));

    write_test_clipboard(vcx, "https://example.com/docs");
    let block = target_block(vcx, &view);
    select_clean_range(vcx, &block, 0..len);
    render_frames(vcx, &view, 2);
    vcx.simulate_keystrokes("ctrl-alt-shift-v");
    render_frames(vcx, &view, 1);
    vcx.read(|cx| {
        assert_eq!(
            view.read(cx).markdown_source_snapshot(cx),
            "Lead\n\nhttps://example.com/docs\n\nEnd",
            "explicit plain text must replace selected label with raw URL, not a Markdown link"
        );
    });
    undo_once(vcx, &workbench, &view);
    vcx.read(|cx| assert_eq!(view.read(cx).markdown_source_snapshot(cx), original));
}
