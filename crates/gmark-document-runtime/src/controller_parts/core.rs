// @author kongweiguang

//! Controller 的共享状态、保存队列和外部状态迁移。

use super::super::*;

impl SaveQueue {
    /// 将新的不可变快照放入唯一的串行保存通道，避免后台保存读取到后续 revision。
    fn request(&mut self, snapshot: DocumentSaveSnapshot) -> Option<DocumentSaveSnapshot> {
        match self.in_flight.as_ref() {
            Some(in_flight) if in_flight.revision == snapshot.revision => None,
            Some(_) => {
                self.pending = Some(snapshot);
                None
            }
            None => {
                self.in_flight = Some(snapshot.clone());
                Some(snapshot)
            }
        }
    }

    /// 只有当前在途快照完成后才提升 pending，保证错误的完成通知不会改变队列状态。
    fn complete(
        &mut self,
        revision: DocumentRevision,
    ) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        if self.in_flight.as_ref().map(|snapshot| snapshot.revision) != Some(revision) {
            return Err(ControllerError::UnexpectedSaveCompletion {
                expected: self.in_flight.as_ref().map(|snapshot| snapshot.revision),
                actual: revision,
            });
        }
        self.in_flight = None;
        let next = self
            .pending
            .take()
            .filter(|snapshot| snapshot.revision != revision);
        if let Some(next) = next.clone() {
            self.in_flight = Some(next);
        }
        Ok(next)
    }

    /// 失败只结束当前在途快照；pending 必须由调用方显式重试以避免隐式写盘。
    fn fail(&mut self, revision: DocumentRevision) -> Result<(), ControllerError> {
        if self.in_flight.as_ref().map(|snapshot| snapshot.revision) != Some(revision) {
            return Err(ControllerError::UnexpectedSaveCompletion {
                expected: self.in_flight.as_ref().map(|snapshot| snapshot.revision),
                actual: revision,
            });
        }
        self.in_flight = None;
        Ok(())
    }
}

impl DocumentController {
    /// 创建共享 Controller，并把所有跨视图状态初始化为同一正文基线。
    pub fn new(document_id: DocumentId, session: DocumentSession) -> Self {
        Self {
            document_id,
            session,
            save_queue: SaveQueue::default(),
            events: VecDeque::new(),
            event_sequence: 0,
            views: BTreeMap::new(),
            undo_transactions: VecDeque::new(),
            redo_transactions: Vec::new(),
            active_typing_group: None,
            next_transaction_id: 1,
            save_blocked_reason: None,
            external_conflict: None,
            external_merge_backup: None,
        }
    }

    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    pub fn session(&self) -> &DocumentSession {
        &self.session
    }

    pub fn session_mut(&mut self) -> &mut DocumentSession {
        &mut self.session
    }

    pub fn save_in_flight_revision(&self) -> Option<DocumentRevision> {
        self.save_queue
            .in_flight
            .as_ref()
            .map(|snapshot| snapshot.revision)
    }

    pub fn save_pending_revision(&self) -> Option<DocumentRevision> {
        self.save_queue
            .pending
            .as_ref()
            .map(|snapshot| snapshot.revision)
    }

    /// 返回共享文档当前未解外部冲突分类；供状态栏、保存门禁与后续 UI 接线使用。
    pub fn external_conflict_reason(&self) -> Option<ExternalConflictReason> {
        self.external_conflict
    }

    /// 取出最近一次自动合并前的本地快照；仅首个消费它的视图负责落盘恢复副本。
    pub fn take_external_merge_backup(&mut self) -> Option<DocumentSaveSnapshot> {
        self.external_merge_backup.take()
    }

    /// 捕获同一把 Controller 锁内的正文和保存元数据，使慢速 IO 不依赖可变会话。
    pub fn save_snapshot(&self) -> DocumentSaveSnapshot {
        self.session.save_snapshot()
    }

    /// 请求保存最新 revision，并在队列空闲时把快照交给调用方执行 IO。
    /// 门禁位于共享控制器而非单一视图，任何嵌入入口（Source/命令路由）都不能绕过。
    pub fn request_save_snapshot(
        &mut self,
    ) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        if let Some(reason) = self.save_blocked_reason.clone() {
            return Err(ControllerError::SaveBlocked(reason));
        }
        Ok(self.save_queue.request(self.session.save_snapshot()))
    }

    /// 登记或解除文档级待恢复输入保存门禁；由共享 Live 恢复注册表保持唯一真值。
    pub fn set_save_blocked_reason(&mut self, reason: Option<String>) {
        self.save_blocked_reason = reason;
    }

    #[must_use]
    pub fn save_blocked_reason(&self) -> Option<&str> {
        self.save_blocked_reason.as_deref()
    }

    /// 原位重绑 Resident 文档格式并结束当前输入组，确保切换前后的撤销步骤不会误合并且保留正文与保存基线。
    pub fn rebind_resident_format(
        &mut self,
        format_id: gmark_document_core::FormatId,
    ) -> Result<(), SessionEditError> {
        self.session.rebind_resident_format(format_id)?;
        self.break_typing_group();
        Ok(())
    }

    /// 提交保存结果并更新 dirty/identity 事件；返回已排队的下一份快照供调用方继续写入。
    pub fn complete_save(
        &mut self,
        revision: DocumentRevision,
        identity: FileIdentity,
    ) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        let snapshot = self
            .save_queue
            .in_flight
            .as_ref()
            .filter(|snapshot| snapshot.revision == revision)
            .cloned()
            .ok_or_else(|| ControllerError::UnexpectedSaveCompletion {
                expected: self.save_in_flight_revision(),
                actual: revision,
            })?;
        let before_identity = self.session.file_identity.clone();
        let before_dirty = self.session.dirty;
        let promoted = self.save_queue.complete(revision)?;
        self.external_conflict = None;
        self.session
            .mark_saved_snapshot(&snapshot, identity.clone());
        self.emit(DocumentEvent::Saved {
            sequence: 0,
            document_id: self.document_id,
            revision,
            dirty: self.session.dirty,
            identity: identity.clone(),
        });
        if before_identity != identity {
            self.emit(DocumentEvent::IdentityChanged {
                sequence: 0,
                document_id: self.document_id,
                revision: DocumentRevision(self.session.revision()),
                identity,
            });
        }
        if before_dirty != self.session.dirty {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision: DocumentRevision(self.session.revision()),
                dirty: self.session.dirty,
            });
        }
        Ok(promoted)
    }

    /// 结束失败保存并清除在途状态；错误码只由上层状态机消费，不伪造成功事件。
    pub fn fail_save(
        &mut self,
        revision: DocumentRevision,
        _code: SaveFailureCode,
    ) -> Result<Option<DocumentSaveSnapshot>, ControllerError> {
        self.save_queue.fail(revision)?;
        Ok(None)
    }

    /// 在锁内验证外部观察基线，防止无锁 IO 结果覆盖本地新编辑。
    pub fn validate_external_transition(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
    ) -> Result<(), ControllerError> {
        self.validate_external_reload_baseline(expected_revision, expected_identity)?;
        if self.session.dirty {
            self.emit_external_conflict(self.session.file_identity.clone());
            return Err(ControllerError::DocumentDirty);
        }
        Ok(())
    }

    /// 监听异步结果只校验版本与身份且不广播旧式模态事件；失配时由监听层重试或保守冲突。
    fn validate_watcher_baseline(
        &self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
    ) -> Result<(), ControllerError> {
        let actual_revision = DocumentRevision(self.session.revision());
        if actual_revision != expected_revision {
            return Err(ControllerError::ExternalRevisionMismatch {
                expected: expected_revision,
                actual: actual_revision,
            });
        }
        if self.session.file_identity != *expected_identity {
            return Err(ControllerError::ExternalIdentityMismatch {
                expected: expected_identity.clone(),
                actual: self.session.file_identity.clone(),
            });
        }
        Ok(())
    }

    /// 重载只绕过 dirty 检查；revision 与身份仍必须和 IO 前观察值一致。
    fn validate_external_reload_baseline(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
    ) -> Result<(), ControllerError> {
        if DocumentRevision(self.session.revision()) != expected_revision {
            self.emit_external_conflict(self.session.file_identity.clone());
            return Err(ControllerError::ExternalRevisionMismatch {
                expected: expected_revision,
                actual: DocumentRevision(self.session.revision()),
            });
        }
        if self.session.file_identity != *expected_identity {
            self.emit_external_conflict(self.session.file_identity.clone());
            return Err(ControllerError::ExternalIdentityMismatch {
                expected: expected_identity.clone(),
                actual: self.session.file_identity.clone(),
            });
        }
        Ok(())
    }

    /// 把已经由 watcher 准备好的 append 原子提交为一个新的干净 revision。
    pub fn accept_external_append(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        source: FileSource,
        index: LineIndex,
        identity: FileIdentity,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        self.validate_external_transition(expected_revision, &expected_identity)?;
        let before_identity = self.session.file_identity.clone();
        let before_dirty = self.session.dirty;
        self.session
            .accept_external_append(source, index)
            .map_err(|error| ControllerError::Mutation(error.to_string()))?;
        // Paged installation advances its backend generation while the resident
        // path starts from zero; use the validated baseline so both advance once.
        let revision = super::super::next_revision(expected_revision)?;
        self.session.set_revision(revision);
        self.session.file_identity = identity.clone();
        self.session.dirty = false;
        self.session.baseline_trusted = true;
        self.session.refresh_persisted_source_format();
        self.session.clear_baseline_digest();
        self.session.refresh_resident_source_state();
        self.emit_external_revision(revision);
        if before_identity != identity {
            self.emit(DocumentEvent::IdentityChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                identity,
            });
        }
        if before_dirty != self.session.dirty {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                dirty: self.session.dirty,
            });
        }
        Ok(())
    }

    /// 安装已解析的新会话并清理旧视图的 undo/redo 关系，避免跨正文恢复历史。
    pub fn reload_prepared_document(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        self.validate_external_transition(expected_revision, &expected_identity)?;
        self.install_prepared_document(prepared, None)
    }

    /// 监听层确认无本地修改后的静默刷新：校验版本/身份并保留选区映射与状态清理事件。
    pub fn install_external_reload(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        self.validate_watcher_baseline(expected_revision, &expected_identity)?;
        if self.session.dirty {
            return Err(ControllerError::DocumentDirty);
        }
        self.install_prepared_document(prepared, Some(ExternalSyncResolution::Reloaded))
    }

    /// 仅时间戳或等价内容变化：同步磁盘身份基线，不推进 revision，不清本地 dirty。
    pub fn adopt_external_baseline_identity(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
    ) -> Result<(), ControllerError> {
        self.adopt_external_baseline_identity_and_digest(
            expected_revision,
            expected_identity,
            backend_identity,
            None,
        )
    }

    /// 原子校验监听基线并同步磁盘身份与可选内容摘要，确保两者在同一锁临界区内提交。
    pub fn adopt_external_baseline_identity_and_digest(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
        digest: Option<gmark_paged_document::FileDigest>,
    ) -> Result<(), ControllerError> {
        self.validate_watcher_baseline(expected_revision, expected_identity)?;
        if let Some(digest) = digest {
            self.session.record_external_baseline_digest(digest);
        }
        self.session
            .adopt_external_baseline_identity(backend_identity);
        if self.external_conflict.take().is_some() {
            self.emit_external_resolved(ExternalSyncResolution::ContentUnchanged);
        }
        Ok(())
    }

    /// 本地与磁盘实际字节一致时去除 dirty 与冲突，正文不重写、既有撤销历史保持可用。
    /// Paged 不支持（避免用可变同源快照消冲突），元数据脏或摘要不一致也拒绝误清。
    pub fn resolve_external_identical_content(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
        disk_digest: gmark_paged_document::FileDigest,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        self.validate_watcher_baseline(expected_revision, expected_identity)?;
        if !matches!(self.session.store, DocumentStore::Resident(_)) {
            return Err(ControllerError::Mutation(
                "identical resolution requires resident snapshot".to_owned(),
            ));
        }
        if self.session.metadata_dirty() {
            return Err(ControllerError::Mutation(
                "local metadata changes must not be cleared by external content".to_owned(),
            ));
        }
        if self.session.serialized_content_digest() != Some(disk_digest) {
            return Err(ControllerError::Mutation(
                "local serialized bytes do not match disk digest".to_owned(),
            ));
        }
        let before_identity = self.session.file_identity.clone();
        let before_dirty = self.session.dirty;
        self.session
            .adopt_external_baseline_identity(backend_identity);
        self.session.mark_external_identical_clean(disk_digest);
        self.external_conflict = None;
        let revision = DocumentRevision(self.session.revision());
        let identity = self.session.file_identity.clone();
        if before_identity != identity {
            self.emit(DocumentEvent::IdentityChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                identity: identity.clone(),
            });
        }
        if before_dirty != self.session.dirty {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                dirty: self.session.dirty,
            });
        }
        self.emit(DocumentEvent::ExternalSyncResolved {
            sequence: 0,
            document_id: self.document_id,
            revision,
            dirty: self.session.dirty,
            identity,
            resolution: ExternalSyncResolution::IdenticalContent,
        });
        Ok(())
    }

    /// 安装安全三方合并结果：编辑永远按当前实际快照的规范 LF 坐标生成并校验，
    /// 正文变更作为单个可撤销事务，持久化基线改为磁盘文本与原始摘要，使本地保持 dirty
    /// 且撤销后仍以磁盘为基线而不会立即再次合并。
    pub fn apply_external_auto_merge(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
        backend_identity: gmark_paged_document::FileIdentity,
        disk_text: String,
        disk_digest: gmark_paged_document::FileDigest,
        merged_text: String,
    ) -> Result<(), ControllerError> {
        self.validate_watcher_baseline(expected_revision, expected_identity)?;
        if !matches!(self.session.store, DocumentStore::Resident(_)) {
            return Err(ControllerError::Mutation(
                "external auto merge requires resident baseline".to_owned(),
            ));
        }
        if !self.session.baseline_trusted() {
            return Err(ControllerError::Mutation(
                "external auto merge requires a trusted baseline".to_owned(),
            ));
        }
        if self.session.metadata_dirty() {
            return Err(ControllerError::Mutation(
                "external auto merge refuses unsaved metadata changes".to_owned(),
            ));
        }
        let before_identity = self.session.file_identity.clone();
        let before_dirty = self.session.dirty;
        let snapshot = self.session.snapshot();
        if snapshot.len() > MAX_AUTO_MERGE_BYTES as u64 {
            return Err(ControllerError::Mutation(
                "external auto merge snapshot exceeds budget".to_owned(),
            ));
        }
        let raw_snapshot = snapshot
            .read_range(0..snapshot.len())
            .map_err(|error| ControllerError::Mutation(error.to_string()))?;
        let raw_text = String::from_utf8(raw_snapshot).map_err(|_| {
            ControllerError::Mutation("document snapshot is not valid UTF-8".to_owned())
        })?;
        let normalized_snapshot = normalize_external_text(&raw_text);
        if normalized_snapshot != raw_text {
            // Resident 快照应为无 BOM 的规范 LF；若不成立则拒绝按归一坐标写入，
            // 避免把 CRLF/BOM 原始字节与归一偏移混用。
            return Err(ControllerError::Mutation(
                "resident snapshot coordinates are not canonical LF".to_owned(),
            ));
        }
        let merged_text = normalize_external_text(&merged_text);
        let edits = diff_to_source_edits(&normalized_snapshot, &merged_text)
            .filter(|edits| !edits.is_empty())
            .ok_or_else(|| {
                ControllerError::Mutation("external merge produced no edits".to_owned())
            })?;
        let transaction = Transaction::new(expected_revision, edits);
        let mutation = build_mutation_map(&transaction, snapshot.as_ref())?;
        let merge_backup = self.session.save_snapshot();
        // 先在克隆会话上完成全部可失败步骤，确保基线更新失败时不会污染 session、views 或撤销/事件状态。
        let mut next_session = self.session.clone();
        next_session.break_typing_group();
        let revision = next_session.apply_transaction(&transaction)?;
        if !next_session.mark_external_merge_baseline(Arc::<str>::from(disk_text), disk_digest) {
            return Err(ControllerError::Mutation(
                "external auto merge baseline update failed".to_owned(),
            ));
        }
        next_session.adopt_external_baseline_identity(backend_identity);
        self.active_typing_group = None;
        self.session = next_session;
        self.external_merge_backup = Some(merge_backup);
        for view in self.views.values_mut() {
            view.selection = mutation.map_selection(view.selection);
        }
        self.push_undo_transaction(TransactionRuntimeRecord {
            view_id: DocumentViewInstanceId::from_uuid(Uuid::nil()),
            mutation: mutation.clone(),
            selection_before: SourceSelection::default(),
            selection_after: SourceSelection::default(),
            typing_group: None,
        });
        self.redo_transactions.clear();
        self.external_conflict = None;
        let identity = self.session.file_identity.clone();
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id: DocumentViewInstanceId::from_uuid(Uuid::nil()),
            transaction_id: TransactionId(0),
            revision,
            dirty: self.session.dirty,
            mutation,
            selection: SourceSelection::default(),
        });
        if before_identity != identity {
            self.emit(DocumentEvent::IdentityChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                identity: identity.clone(),
            });
        }
        if before_dirty != self.session.dirty {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                dirty: self.session.dirty,
            });
        }
        self.emit(DocumentEvent::ExternalSyncResolved {
            sequence: 0,
            document_id: self.document_id,
            revision,
            dirty: self.session.dirty,
            identity,
            resolution: ExternalSyncResolution::AutoMerged,
        });
        Ok(())
    }

    /// 监听已证明新磁盘内容后更新基线原始摘要；不改变正文/revision/dirty。
    pub fn record_external_baseline_digest(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: &FileIdentity,
        digest: gmark_paged_document::FileDigest,
    ) -> Result<(), ControllerError> {
        self.validate_watcher_baseline(expected_revision, expected_identity)?;
        self.session.record_external_baseline_digest(digest);
        Ok(())
    }

    /// 广播监听冲突状态；同一分类重复上报只更新一次，避免监听抖动刷事件。
    pub fn report_external_conflict(&mut self, reason: ExternalConflictReason) -> bool {
        if self.external_conflict == Some(reason) {
            return false;
        }
        self.external_conflict = Some(reason);
        self.emit(DocumentEvent::ExternalSyncConflict {
            sequence: 0,
            document_id: self.document_id,
            revision: DocumentRevision(self.session.revision()),
            identity: self.session.file_identity.clone(),
            reason,
        });
        true
    }

    fn emit_external_resolved(&mut self, resolution: ExternalSyncResolution) {
        self.emit(DocumentEvent::ExternalSyncResolved {
            sequence: 0,
            document_id: self.document_id,
            revision: DocumentRevision(self.session.revision()),
            dirty: self.session.dirty,
            identity: self.session.file_identity.clone(),
            resolution,
        });
    }

    /// 仅供显式确认丢弃本地修改后的重载使用，并继续拒绝读取期间发生的并发变化。
    pub fn reload_prepared_document_after_confirmation(
        &mut self,
        expected_revision: DocumentRevision,
        expected_identity: FileIdentity,
        prepared: DocumentSession,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        self.validate_external_reload_baseline(expected_revision, &expected_identity)?;
        self.install_prepared_document(prepared, None)
    }

    /// 统一安装 prepared session，确保所有 view 的选择、历史和事件一起切换；
    /// 在预算内用行差异把旧选区映射到新正文，其余情况夹取到合法字符边界。
    fn install_prepared_document(
        &mut self,
        prepared: DocumentSession,
        resolution: Option<ExternalSyncResolution>,
    ) -> Result<(), ControllerError> {
        self.break_typing_group();
        let before_identity = self.session.file_identity.clone();
        let before_dirty = self.session.dirty;
        let old_revision = DocumentRevision(self.session.revision());
        let old_snapshot = self.session.snapshot();
        let new_snapshot = prepared.snapshot();
        let mutation = if matches!(self.session.store, DocumentStore::Resident(_))
            && matches!(prepared.store, DocumentStore::Resident(_))
            && old_snapshot.len() <= MAX_AUTO_MERGE_BYTES as u64
            && new_snapshot.len() <= MAX_AUTO_MERGE_BYTES as u64
        {
            let old_text = old_snapshot
                .read_range(0..old_snapshot.len())
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok());
            let new_text = new_snapshot
                .read_range(0..new_snapshot.len())
                .ok()
                .and_then(|bytes| String::from_utf8(bytes).ok());
            match (old_text, new_text) {
                (Some(old_text), Some(new_text)) => diff_to_source_edits(&old_text, &new_text)
                    .and_then(|edits| {
                        let transaction = Transaction::new(old_revision, edits);
                        build_mutation_map(&transaction, old_snapshot.as_ref()).ok()
                    }),
                _ => None,
            }
        } else {
            None
        };
        let revision = super::super::next_revision(old_revision)?;
        self.session.replace_prepared(prepared, revision);
        self.undo_transactions.clear();
        self.redo_transactions.clear();
        let new_len = self.session.len();
        for view in self.views.values_mut() {
            let mapped = mutation.as_ref().map_or(view.selection, |mutation| {
                mutation.map_selection(view.selection)
            });
            view.selection = clamp_selection_to_snapshot(mapped, &new_snapshot, new_len);
        }
        self.external_conflict = None;
        let identity = self.session.file_identity.clone();
        self.emit(DocumentEvent::RevisionChanged {
            sequence: 0,
            document_id: self.document_id,
            view_id: DocumentViewInstanceId::from_uuid(Uuid::nil()),
            transaction_id: TransactionId(0),
            revision,
            dirty: self.session.dirty,
            mutation: mutation.unwrap_or_else(DocumentMutationMap::empty),
            selection: SourceSelection::default(),
        });
        if before_identity != identity {
            self.emit(DocumentEvent::IdentityChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                identity: identity.clone(),
            });
        }
        if before_dirty != self.session.dirty {
            self.emit(DocumentEvent::DirtyChanged {
                sequence: 0,
                document_id: self.document_id,
                revision,
                dirty: self.session.dirty,
            });
        }
        if let Some(resolution) = resolution {
            self.emit(DocumentEvent::ExternalSyncResolved {
                sequence: 0,
                document_id: self.document_id,
                revision,
                dirty: self.session.dirty,
                identity,
                resolution,
            });
        }
        Ok(())
    }
}

mod session_actions;
use session_actions::*;
