// @author kongweiguang

use super::*;

impl SharedMarkdownDocument {
    /// 提交一组基于旧快照/范围产生的 Live 编辑。
    ///
    /// 同修订时逐字节校验根块与编辑源码；修订已前进时必须取得连续 revision 的
    /// `DocumentMutationMap` 链，确认链上的每个编辑都不与受保护根块交叠后再映射范围，
    /// 并重新验证身份原文字节与行边界；缺链、交叠或验证失败一律拒绝写入。
    pub(in super::super) fn commit_live_edits(
        &self,
        base_revision: u64,
        edits: &[LiveEditPlan],
        coalesce_typing: bool,
    ) -> Result<Option<(DocumentRevision, SourceSelection)>, LiveCommitError> {
        if edits.is_empty() {
            return Ok(None);
        }
        let mut poll_attempts = 0usize;
        let mut polled = false;
        loop {
            if polled {
                let _ = self.live_mutations.poll_new_events();
            }
            let mut controller = self
                .handle
                .lock()
                .map_err(|error| LiveCommitError::Dispatch(error.to_string()))?;
            let snapshot = controller
                .session()
                .resident_snapshot()
                .ok_or(LiveCommitError::MissingResidentSnapshot)?;
            let actual_revision = snapshot.revision().get();
            if actual_revision < base_revision {
                return Err(LiveCommitError::StaleRevision {
                    expected: base_revision,
                    actual: actual_revision,
                });
            }
            if actual_revision != base_revision && !polled {
                drop(controller);
                polled = true;
                continue;
            }
            let chain = if actual_revision == base_revision {
                Vec::new()
            } else {
                match self
                    .live_mutations
                    .chain_from(base_revision, actual_revision)
                {
                    Ok(chain) => chain,
                    Err(LiveCommitError::MutationChainUnavailable { .. }) if poll_attempts < 2 => {
                        drop(controller);
                        poll_attempts += 1;
                        polled = true;
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            };
            let resolved =
                self.resolve_live_edits(&snapshot, &chain, base_revision, actual_revision, edits)?;
            if resolved.is_empty() {
                return Ok(None);
            }
            let (revision, selection) =
                self.dispatch_resolved_edits(&mut controller, &resolved, coalesce_typing)?;
            return Ok(Some((revision, selection)));
        }
    }

    /// 在已取得的不可变快照上校验并映射范围编辑，保证映射后的变更有序且无交叠。
    pub(super) fn resolve_live_edits(
        &self,
        snapshot: &ResidentDocumentSnapshot,
        chain: &[DocumentMutationMap],
        base_revision: u64,
        actual_revision: u64,
        edits: &[LiveEditPlan],
    ) -> Result<Vec<SourceEdit>, LiveCommitError> {
        let mut resolved = Vec::with_capacity(edits.len());
        for plan in edits {
            let mapped_root = if chain.is_empty() {
                let root_text = read_snapshot_text(snapshot, &plan.root_range).ok_or(
                    LiveCommitError::UnverifiableRange {
                        start: plan.root_range.start,
                        end: plan.root_range.end,
                    },
                )?;
                if root_text != plan.root_expected_source {
                    return Err(LiveCommitError::UnverifiableRange {
                        start: plan.root_range.start,
                        end: plan.root_range.end,
                    });
                }
                plan.root_range.clone()
            } else {
                let mapped = map_range_through_chain(
                    &plan.root_range,
                    chain,
                    base_revision,
                    actual_revision,
                )?;
                let root_text = read_snapshot_text(snapshot, &mapped).ok_or(
                    LiveCommitError::UnverifiableRange {
                        start: mapped.start,
                        end: mapped.end,
                    },
                )?;
                if root_text != plan.root_expected_source
                    || !root_has_line_boundaries(snapshot, &mapped)
                {
                    return Err(LiveCommitError::UnverifiableRange {
                        start: mapped.start,
                        end: mapped.end,
                    });
                }
                mapped
            };
            let rel_start = plan
                .edit_range
                .start
                .checked_sub(plan.root_range.start)
                .ok_or(LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                })?;
            let rel_end = plan
                .edit_range
                .end
                .checked_sub(plan.root_range.start)
                .ok_or(LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                })?;
            if rel_start > rel_end
                || usize::try_from(rel_end)
                    .map(|rel_end| rel_end > plan.root_expected_source.len())
                    .unwrap_or(true)
            {
                return Err(LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                });
            }
            let mapped_start = mapped_root.start.checked_add(rel_start).ok_or(
                LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                },
            )?;
            let mapped_end = mapped_root.start.checked_add(rel_end).ok_or(
                LiveCommitError::UnverifiableRange {
                    start: plan.edit_range.start,
                    end: plan.edit_range.end,
                },
            )?;
            let mapped_range = mapped_start..mapped_end;
            let expected = read_snapshot_text(snapshot, &mapped_range).ok_or(
                LiveCommitError::UnverifiableRange {
                    start: mapped_range.start,
                    end: mapped_range.end,
                },
            )?;
            if expected != plan.expected_source {
                return Err(LiveCommitError::UnverifiableRange {
                    start: mapped_range.start,
                    end: mapped_range.end,
                });
            }
            resolved.push(SourceEdit::new(mapped_range, plan.replacement.clone()));
        }
        for window in resolved.windows(2) {
            if window[1].range.start < window[0].range.end {
                return Err(LiveCommitError::Dispatch(
                    "relocated edits overlap or are out of order".to_owned(),
                ));
            }
        }
        Ok(resolved)
    }

    /// 在同一把控制器锁内读取权威快照并提交整树最小差分，避免旧文本覆盖并发编辑。
    pub(in super::super) fn commit_minimal_text_change_internal(
        &self,
        expected_revision: Option<u64>,
        updated: &str,
    ) -> AnyResult<Option<(DocumentRevision, SourceSelection)>> {
        self.ensure_no_pending_live_recovery()?;
        let mut controller = self
            .handle
            .lock()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        let snapshot = controller.session().resident_snapshot().ok_or_else(|| {
            anyhow::anyhow!("markdown whole-document commit requires a resident document")
        })?;
        let actual_revision = snapshot.revision().get();
        if let Some(expected) = expected_revision
            && expected != actual_revision
        {
            bail!(
                "stale document revision for whole-tree commit: expected {expected}, got {actual_revision}"
            );
        }
        let current = snapshot.text();
        let Some(edit) = crate::source_mapping::minimal_projection_edit(&current, updated) else {
            return Ok(None);
        };
        let range = (edit.range().start as u64)..(edit.range().end as u64);
        let source_edit = SourceEdit::new(range, edit.replacement().to_owned());
        let (revision, selection) = self
            .dispatch_resolved_edits(&mut controller, &[source_edit], true)
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        Ok(Some((revision, selection)))
    }

    /// 统一派发已经过校验的源码编辑，保留连续单字符输入的撤销合并与方向选区语义。
    pub(super) fn dispatch_resolved_edits(
        &self,
        controller: &mut DocumentController,
        resolved: &[SourceEdit],
        coalesce_typing: bool,
    ) -> Result<(DocumentRevision, SourceSelection), LiveCommitError> {
        let transaction_id = controller.next_transaction_id();
        let base_revision = DocumentRevision(controller.session().revision());
        let pending_kind = self
            .typing_state
            .lock()
            .ok()
            .and_then(|mut state| state.pending_capture_kind.take());
        let allow_by_kind = !matches!(
            pending_kind,
            Some(
                crate::blocks::UndoCaptureKind::NonCoalescible
                    | crate::blocks::UndoCaptureKind::ImeCompositionCommit
            )
        );
        let first = resolved.first().ok_or_else(|| {
            LiveCommitError::Dispatch("live transaction contains no edits".to_owned())
        })?;
        let single_char_insert = coalesce_typing
            && allow_by_kind
            && resolved.len() == 1
            && is_single_char_typing_insertion(&first.range, first.replacement.as_ref());
        let expected_before = if resolved.len() == 1 {
            if first.range.is_empty() {
                SourceSelection::collapsed(first.range.start, SourceAffinity::After)
            } else {
                SourceSelection::from_range(first.range.clone(), false)
            }
        } else {
            SourceSelection::collapsed(first.range.start, SourceAffinity::Before)
        };
        let current_selection = controller.view_selection(self.view_id).unwrap_or_default();
        let selection_after = selection_after_for_edits(resolved)?;

        if single_char_insert {
            let edit = first;
            let now = Instant::now();
            let (group_id, reusing_group) = self
                .typing_state
                .lock()
                .ok()
                .and_then(|state| {
                    state.active.and_then(|active| {
                        (active.last_caret == edit.range.start
                            && now.saturating_duration_since(active.last_edit_at)
                                <= TYPING_COALESCE_WINDOW
                            && current_selection == expected_before)
                            .then_some((active.group_id, true))
                    })
                })
                .unwrap_or_else(|| (TypingGroupId::new(), false));
            let before = if reusing_group {
                current_selection
            } else {
                expected_before
            };
            let transaction = Transaction::new(base_revision, resolved.to_vec());
            let mutation = DocumentMutationMap::from_transaction(&transaction);
            controller
                .dispatch(RuntimeCommand::ApplyTypingTransaction {
                    view_id: self.view_id,
                    transaction_id,
                    transaction,
                    selection_before: before,
                    selection_after,
                    group_id,
                })
                .map_err(|error| LiveCommitError::Dispatch(error.to_string()))?;
            let revision = DocumentRevision(controller.session().revision());
            self.live_mutations
                .record_local_mutation(revision.0, mutation);
            let caret = edit
                .range
                .start
                .checked_add(edit.replacement.len() as u64)
                .ok_or_else(|| LiveCommitError::Dispatch("caret offset overflow".to_owned()))?;
            if let Ok(mut state) = self.typing_state.lock() {
                state.active = Some(TypingGroupState {
                    group_id,
                    last_edit_at: now,
                    last_caret: caret,
                });
            }
            return Ok((revision, selection_after));
        }

        self.clear_typing_group();
        let before = if resolved.len() == 1 && current_selection.range() == first.range {
            current_selection
        } else {
            expected_before
        };
        let transaction = Transaction::new(base_revision, resolved.to_vec());
        let mutation = DocumentMutationMap::from_transaction(&transaction);
        controller
            .dispatch(RuntimeCommand::ApplyTransaction {
                view_id: self.view_id,
                transaction_id,
                transaction,
                selection_before: before,
                selection_after,
            })
            .map_err(|error| LiveCommitError::Dispatch(error.to_string()))?;
        let revision = DocumentRevision(controller.session().revision());
        self.live_mutations
            .record_local_mutation(revision.0, mutation);
        Ok((revision, selection_after))
    }
}

pub(super) fn selection_after_for_edits(
    resolved: &[SourceEdit],
) -> Result<SourceSelection, LiveCommitError> {
    let mut delta = 0_i128;
    let mut caret = 0u64;
    for edit in resolved {
        let shifted = i128::from(edit.range.start) + delta;
        let start = u64::try_from(shifted)
            .map_err(|_| LiveCommitError::Dispatch("selection offset overflow".to_owned()))?;
        caret = start
            .checked_add(edit.replacement.len() as u64)
            .ok_or_else(|| LiveCommitError::Dispatch("selection offset overflow".to_owned()))?;
        delta += edit.replacement.len() as i128 - (edit.range.end - edit.range.start) as i128;
    }
    Ok(SourceSelection::collapsed(caret, SourceAffinity::After))
}

/// 沿连续 mutation 链映射受保护根块范围；链内编辑若交叠根块内容或边界即拒绝。
pub(super) fn map_range_through_chain(
    range: &Range<u64>,
    chain: &[DocumentMutationMap],
    base_revision: u64,
    actual_revision: u64,
) -> Result<Range<u64>, LiveCommitError> {
    let mut mapped = range.clone();
    if mapped.start > mapped.end {
        return Err(LiveCommitError::UnverifiableRange {
            start: mapped.start,
            end: mapped.end,
        });
    }
    for mutation in chain {
        let edits = mutation.edits();
        for window in edits.windows(2) {
            if window[1].range.start < window[0].range.end {
                return Err(LiveCommitError::MutationChainUnavailable {
                    base: base_revision,
                    actual: actual_revision,
                });
            }
        }
        for edit in edits {
            if edit.range.start == edit.range.end {
                if edit.range.start >= mapped.start && edit.range.start <= mapped.end {
                    return Err(LiveCommitError::MutationOverlap {
                        base: base_revision,
                        actual: actual_revision,
                    });
                }
            } else if edit.range.start < mapped.end && edit.range.end > mapped.start {
                return Err(LiveCommitError::MutationOverlap {
                    base: base_revision,
                    actual: actual_revision,
                });
            }
        }
        let start = mutation
            .map_anchor(SourceAnchor::new(mapped.start, SourceAffinity::After))
            .byte_offset;
        let end = mutation
            .map_anchor(SourceAnchor::new(mapped.end, SourceAffinity::Before))
            .byte_offset;
        if start > end {
            return Err(LiveCommitError::MutationChainUnavailable {
                base: base_revision,
                actual: actual_revision,
            });
        }
        mapped = start..end;
    }
    Ok(mapped)
}

/// 重定位后要求根块仍落在行边界上，避免删除/插入后把范围贴到相邻根块行内。
pub(super) fn root_has_line_boundaries(
    snapshot: &ResidentDocumentSnapshot,
    range: &Range<u64>,
) -> bool {
    let len = snapshot.len() as u64;
    if range.start > range.end || range.end > len {
        return false;
    }
    let start_ok = if range.start == 0 {
        true
    } else {
        snapshot
            .text_for_range((range.start - 1) as usize..range.start as usize)
            .ok()
            == Some("\n".to_owned())
    };
    if !start_ok {
        return false;
    }
    if range.end == len {
        return true;
    }
    snapshot
        .text_for_range(range.end as usize..(range.end + 1) as usize)
        .ok()
        == Some("\n".to_owned())
}

pub(super) fn read_snapshot_text(
    snapshot: &ResidentDocumentSnapshot,
    range: &Range<u64>,
) -> Option<String> {
    let start = usize::try_from(range.start).ok()?;
    let end = usize::try_from(range.end).ok()?;
    if start > end || end > snapshot.len() {
        return None;
    }
    snapshot.text_for_range(start..end).ok()
}
