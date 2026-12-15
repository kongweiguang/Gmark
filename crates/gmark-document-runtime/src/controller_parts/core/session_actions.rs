// @author kongweiguang

use super::*;

impl DocumentController {
    /// 修改共享编码元数据但不制造正文 undo 项，保持保存 revision 与事件可追踪。
    pub fn set_encoding(
        &mut self,
        view_id: DocumentViewInstanceId,
        transaction_id: TransactionId,
        encoding: TextEncoding,
    ) -> Result<DocumentRevision, ControllerError> {
        self.break_typing_group();
        self.register_view(view_id);
        let before_dirty = self.session.dirty;
        if self.session.set_encoding(encoding)? {
            let revision = DocumentRevision(self.session.revision());
            self.emit(DocumentEvent::RevisionChanged {
                sequence: 0,
                document_id: self.document_id,
                view_id,
                transaction_id,
                revision,
                dirty: self.session.dirty,
                mutation: DocumentMutationMap::empty(),
                selection: self.view_selection(view_id).unwrap_or_default(),
            });
            if before_dirty != self.session.dirty {
                self.emit(DocumentEvent::DirtyChanged {
                    sequence: 0,
                    document_id: self.document_id,
                    revision,
                    dirty: self.session.dirty,
                });
            }
        }
        Ok(DocumentRevision(self.session.revision()))
    }

    /// 仅在 revision 仍是调用方观察值时确认 discard，避免清掉另一视图刚产生的编辑。
    pub fn discard_changes(
        &mut self,
        expected_revision: DocumentRevision,
    ) -> Result<bool, ControllerError> {
        self.break_typing_group();
        let current = DocumentRevision(self.session.revision());
        if current != expected_revision {
            return Err(ControllerError::ExternalRevisionMismatch {
                expected: expected_revision,
                actual: current,
            });
        }
        let changed = self.session.discard_changes();
        if self.external_conflict.is_some() {
            // 用户在磁盘已变时丢弃本地修改，本地内容不再可信地代表磁盘基线；
            // 后续新编辑遇到再次外变时保守进入冲突而不是自动合并。
            self.session.mark_baseline_untrusted();
        }
        if changed {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision: current,
                dirty: false,
            });
        }
        Ok(changed)
    }

    pub fn resident_snapshot(&self) -> Option<gmark_document::DocumentSnapshot> {
        self.session.resident_snapshot()
    }

    pub fn source_format_snapshot(&self) -> Option<SourceFormatSnapshot> {
        self.session.source_format_snapshot()
    }

    pub fn view_selection(&self, view_id: DocumentViewInstanceId) -> Option<SourceSelection> {
        self.views.get(&view_id).map(|view| view.selection)
    }

    /// 注册视图状态，使 selection 与共享正文生命周期解耦。
    pub fn register_view(&mut self, view_id: DocumentViewInstanceId) {
        self.views.entry(view_id).or_insert(ViewRuntimeState {
            selection: SourceSelection::default(),
        });
    }

    /// 关闭输入组所属 view 时清除合并资格，再释放该视图状态。
    pub fn close_view(&mut self, view_id: DocumentViewInstanceId) {
        if self
            .active_typing_group
            .as_ref()
            .is_some_and(|group| group.view_id == view_id)
        {
            self.break_typing_group();
        }
        self.views.remove(&view_id);
    }

    /// 只有真实 selection 变化才断开输入组，避免无效同步信号切碎撤销历史。
    pub fn set_view_selection(
        &mut self,
        view_id: DocumentViewInstanceId,
        selection: SourceSelection,
    ) {
        self.register_view(view_id);
        if self
            .views
            .get(&view_id)
            .is_some_and(|view| view.selection != selection)
        {
            self.break_typing_group();
        }
        if let Some(view) = self.views.get_mut(&view_id) {
            view.selection = selection;
        }
    }

    pub fn next_transaction_id(&mut self) -> TransactionId {
        let id = TransactionId(self.next_transaction_id);
        self.next_transaction_id = self.next_transaction_id.saturating_add(1);
        id
    }

    /// 从有限事件日志中取出事件；订阅者使用 sequence 游标而不是 drain 读取。
    pub fn drain_events(&mut self) -> impl Iterator<Item = DocumentEvent> + '_ {
        self.events.drain(..)
    }

    /// 为新事件分配唯一序号并限制日志长度，防止长期订阅者拖垮共享文档。
    pub(in super::super) fn emit(&mut self, event: DocumentEvent) {
        self.event_sequence = self.event_sequence.saturating_add(1);
        self.events.push_back(super::super::super::with_sequence(
            event,
            self.event_sequence,
        ));
        while self.events.len() > MAX_EVENT_LOG {
            self.events.pop_front();
        }
    }

    /// 统一构造外部变更事件，避免外部 watcher 伪造某个 view 的事务身份。
    pub(super) fn emit_external_revision(&mut self, revision: DocumentRevision) {
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id: DocumentViewInstanceId::from_uuid(Uuid::nil()),
            transaction_id: TransactionId(0),
            revision,
            dirty: self.session.dirty,
            mutation: DocumentMutationMap::empty(),
            selection: SourceSelection::default(),
        });
    }

    /// 外部基线失配也进入事件日志，让 UI 和恢复层能统一显示冲突。
    pub(in super::super) fn emit_external_conflict(&mut self, identity: FileIdentity) {
        self.emit(DocumentEvent::ExternalConflict {
            sequence: 0,
            document_id: self.document_id,
            revision: DocumentRevision(self.session.revision()),
            identity,
        });
    }
}

/// 将映射或夹取后的 byte offset 对齐到新快照的 UTF-8 字符边界，避免旧坐标落点
/// 恰好处于新文本多字节字符内部时导致后续读取/事务拒绝。
pub(super) fn clamp_selection_to_snapshot(
    selection: SourceSelection,
    snapshot: &Arc<dyn gmark_document_core::DocumentSnapshot>,
    len: u64,
) -> SourceSelection {
    let clamp_anchor = |anchor: gmark_document_core::SourceAnchor| {
        let mut offset = anchor.byte_offset.min(len);
        if offset > 0 && offset < len {
            let window_start = offset.saturating_sub(4);
            if let Ok(bytes) = snapshot.read_range(window_start..offset)
                && let Some(lead_index) = bytes
                    .iter()
                    .rposition(|byte| byte & 0b1100_0000 != 0b1000_0000)
            {
                let lead = bytes[lead_index];
                let width = if lead < 0x80 {
                    1
                } else if lead >> 5 == 0b0000_0110 {
                    2
                } else if lead >> 4 == 0b0000_1110 {
                    3
                } else if lead >> 3 == 0b0001_1110 {
                    4
                } else {
                    1
                };
                let char_start = window_start + lead_index as u64;
                if offset < char_start.saturating_add(width as u64) {
                    offset = char_start;
                }
            }
        }
        gmark_document_core::SourceAnchor::new(offset, anchor.affinity)
    };
    SourceSelection {
        anchor: clamp_anchor(selection.anchor),
        head: clamp_anchor(selection.head),
    }
}
