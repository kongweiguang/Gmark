// @author kongweiguang

use super::*;

impl DocumentDiffHost for RootDocumentDiffHost {
    /// 捕获当前共享文档与磁盘冲突版本；使用同一规范化路径与同一读取时刻身份。
    fn capture_external_conflict(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<DiffCapture, String> {
        let normalized = normalize_path(path)?;
        let placeholder = FileIdentity {
            canonical_path: normalized.clone(),
            len: 0,
            modified_nanos: None,
            platform_id: None,
        };
        let key = DocumentRegistryKey::for_file(&placeholder);
        self.capture_shared(
            DiffScenario::ExternalConflict,
            document_id,
            &normalized,
            key,
        )
    }

    /// 恢复内容与原文件对比：仅在恢复文档有效且原文件可读时生成捕获。
    fn capture_recovery_conflict(
        &self,
        document_id: DocumentId,
    ) -> Result<Option<DiffCapture>, String> {
        self.capture_recovery(document_id)
    }

    /// 读取两个普通文件并返回无共享目标绑定的对比捕获。
    fn capture_files(&self, left: &Path, right: &Path) -> Result<DiffCapture, String> {
        let left = Self::read_disk_for_diff(left)?;
        let right = Self::read_disk_for_diff(right)?;
        let oversize = if left.oversize.is_some() || right.oversize.is_some() {
            let old = left
                .oversize
                .clone()
                .unwrap_or_else(|| summary_from_text(left.snapshot.text.as_ref()));
            let new = right
                .oversize
                .clone()
                .unwrap_or_else(|| summary_from_text(right.snapshot.text.as_ref()));
            Some(OversizeSummary {
                old_bytes: old.bytes,
                new_bytes: new.bytes,
                old_lines: old.lines,
                new_lines: new.lines,
                old_excerpt: old.excerpt,
                new_excerpt: new.excerpt,
                old_truncated: old.truncated,
                new_truncated: new.truncated,
            })
        } else {
            None
        };
        let old_snapshot = if oversize.is_some() {
            DiffSnapshot::plain("").with_identity(left.identity)
        } else {
            left.snapshot
        };
        let new_snapshot = if oversize.is_some() {
            DiffSnapshot::plain("").with_identity(right.identity)
        } else {
            right.snapshot
        };
        Ok(DiffCapture {
            scenario: DiffScenario::FileComparison,
            document_id: None,
            target_path: None,
            old: old_snapshot,
            new: new_snapshot,
            target: None,
            oversize,
        })
    }

    /// 仅当宿主确实记录了恢复种子时才允许工作台启动恢复对比探测。
    fn has_recovery_seed(&self, document_id: DocumentId) -> bool {
        self.state.has_recovery_seed(document_id)
    }

    /// 清除已保存/丢弃/关闭文档的差异种子与路由，防止同一 `DocumentId` 重复恢复弹窗。
    fn forget_document(&self, document_id: DocumentId) {
        if let Err(error) = self.state.forget(document_id) {
            eprintln!("failed to clear diff recovery state: {error}");
        }
    }

    /// 重新观察共享文档修订、规范化路径与当前磁盘身份，供确认/落盘双检使用。
    fn observe_target(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<TargetObservation, String> {
        let route = self.route_for(document_id, path)?;
        let leased = self.lease_existing(route)?;
        let controller = leased.handle.lock().map_err(|error| error.to_string())?;
        if controller.document_id() != document_id {
            return Err("shared document identity changed".to_owned());
        }
        let revision = DocumentRevision(controller.session().revision());
        drop(controller);
        let target_path = normalize_path(path).unwrap_or_else(|_| path.to_path_buf());
        let disk_identity = gmark_paged_document::FileSource::open(&target_path)
            .ok()
            .and_then(|source| source.identity().ok())
            .map(|identity| FileIdentity::from(&identity));
        Ok(TargetObservation {
            document_id,
            target_path,
            local_revision: revision,
            disk_identity,
        })
    }

    /// 通过共享 Controller 的单事务命令应用合并，保留历史、事件与所有视图选区重映射。
    fn apply_merge_transaction(
        &self,
        document_id: DocumentId,
        transaction: &Transaction,
    ) -> Result<DocumentRevision, String> {
        if transaction.edits.is_empty() {
            return Err("empty merge transaction is not applicable".to_owned());
        }
        let route = self
            .state
            .route(document_id)
            .ok_or_else(|| "no captured route for document".to_owned())?;
        let leased = self.lease_existing(route)?;
        let mut controller = leased.handle.lock().map_err(|error| error.to_string())?;
        if controller.document_id() != document_id {
            return Err("shared document identity changed".to_owned());
        }
        let applied_transaction = {
            let session = controller.session();
            if session.store.kind() == DocumentBackendKind::Paged {
                if DocumentRevision(session.revision()) != transaction.base_revision {
                    return Err("merge transaction base revision is stale".to_owned());
                }
                let snapshot = session.snapshot();
                let len = snapshot.len();
                if len > MAX_DIFF_BYTES {
                    return Err("paged document exceeds diff input budget".to_owned());
                }
                let bytes = if len == 0 {
                    Vec::new()
                } else {
                    snapshot
                        .read_range(0..len)
                        .map_err(|error| error.to_string())?
                };
                let raw = String::from_utf8(bytes)
                    .map_err(|_| "paged document snapshot is not valid UTF-8".to_owned())?;
                let mapping = PagedRawSourceMap::new(&raw);
                mapping.map_transaction(transaction)?
            } else {
                transaction.clone()
            }
        };
        let view_id = DocumentViewInstanceId::new();
        let transaction_id = controller.next_transaction_id();
        let selection_before = SourceSelection::default();
        let selection_after = SourceSelection::default();
        controller
            .dispatch(RuntimeDocumentCommand::ApplyTransaction {
                view_id,
                transaction_id,
                transaction: applied_transaction,
                selection_before,
                selection_after,
            })
            .map_err(|error| error.to_string())?;
        let revision = DocumentRevision(controller.session().revision());
        controller.close_view(view_id);
        Ok(revision)
    }

    /// 原子覆盖写入：校验目标路径/修订/磁盘身份，并由快照保存在暂存与替换前双重绑定身份。
    fn write_bound_overwrite(
        &self,
        document_id: DocumentId,
        path: &Path,
        expected_revision: DocumentRevision,
        expected_disk_identity: &FileIdentity,
    ) -> Result<(), BoundWriteError> {
        let route = self.state.route(document_id).ok_or_else(|| {
            BoundWriteError::Rejected("no captured route for document".to_owned())
        })?;
        let leased = self
            .lease_existing(route)
            .map_err(BoundWriteError::Rejected)?;
        let normalized_target = normalize_path(path).map_err(BoundWriteError::Rejected)?;
        let expected_path = normalize_path(&expected_disk_identity.canonical_path)
            .map_err(BoundWriteError::Rejected)?;
        if normalized_target != expected_path {
            return Err(BoundWriteError::Rejected(
                "target path does not match bound disk identity".to_owned(),
            ));
        }
        {
            let controller = leased
                .handle
                .lock()
                .map_err(|error| BoundWriteError::Rejected(error.to_string()))?;
            if controller.document_id() != document_id {
                return Err(BoundWriteError::SourceChanged);
            }
            if DocumentRevision(controller.session().revision()) != expected_revision {
                return Err(BoundWriteError::SourceChanged);
            }
            let local_path = controller.session().file_identity.canonical_path.clone();
            if !local_path.as_os_str().is_empty() {
                let normalized_local =
                    normalize_path(&local_path).map_err(BoundWriteError::Rejected)?;
                if normalized_local != normalized_target {
                    return Err(BoundWriteError::SourceChanged);
                }
            }
        }
        let mut snapshot = leased
            .handle
            .request_save_snapshot()
            .map_err(|error| BoundWriteError::Rejected(error.to_string()))?
            .ok_or_else(|| {
                BoundWriteError::Rejected("a save operation is already in flight".to_owned())
            })?;
        if snapshot.revision != expected_revision {
            let _ = leased
                .handle
                .fail_save(snapshot.revision, SaveFailureCode::Conflict);
            return Err(BoundWriteError::SourceChanged);
        }
        // 将快照期望身份改为本次确认过的磁盘身份：保存入口在暂存前和原子替换前都会
        // 与当前磁盘身份比较，任何迟到改写都会返回 SourceChanged 而不是无条件覆盖。
        snapshot.identity = expected_disk_identity.clone();
        let cancellation = gmark_paged_document::SearchCancellation::default();
        match snapshot.save_atomic_cancellable(&normalized_target, &cancellation) {
            Ok(saved_identity) => {
                let _ = leased
                    .handle
                    .complete_save(snapshot.revision, saved_identity)
                    .map_err(|error| BoundWriteError::Rejected(error.to_string()))?;
                Ok(())
            }
            Err(gmark_paged_document::PagedDocumentError::SourceChanged) => {
                let _ = leased
                    .handle
                    .fail_save(snapshot.revision, SaveFailureCode::Conflict);
                Err(BoundWriteError::SourceChanged)
            }
            Err(error) => {
                let _ = leased
                    .handle
                    .fail_save(snapshot.revision, SaveFailureCode::Other);
                Err(BoundWriteError::Rejected(error.to_string()))
            }
        }
    }
}
