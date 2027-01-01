// @author kongweiguang

use super::*;

impl RootConflictHost {
    /// Single-confirmation save core: short-lock validate and occupy placeholder -> out-of-lock prepare/atomic disk write -> re-validate then short-lock converge and confirm save.
    pub(super) fn save_resolved_inner(
        &self,
        expected: &ConflictExpected,
        expected_local_identity: Option<&FileIdentity>,
        draft: &str,
    ) -> Result<DocumentRevision, ConflictFailure> {
        let normalized_target =
            normalize_operation_path(&expected.path).map_err(ConflictFailure::Failed)?;
        if expected.kind != ConflictKind::Modified {
            return Err(ConflictFailure::Stale(
                "磁盘文件已删除，无法保存合并结果".to_owned(),
            ));
        }
        let bound = self
            .lease_for_path(expected.document_id, &normalized_target)
            .map_err(ConflictFailure::Stale)?;
        let expected_disk_identity = expected
            .disk_identity
            .clone()
            .ok_or_else(|| ConflictFailure::Stale("缺少磁盘快照绑定".to_owned()))?;
        let resolved = normalize_external_text(draft);
        let base_revision = expected.document_revision;
        let (current_local_identity, backend_kind, mut simulated) = {
            let controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let current_local =
                Self::verify_local_expected(&controller, expected, &normalized_target)?;
            if let Some(expected_local) = expected_local_identity
                && expected_local != &current_local
            {
                return Err(ConflictFailure::Stale(
                    "本地快照身份已变化，需要重新比较".to_owned(),
                ));
            }
            (
                current_local,
                controller.session().store.kind(),
                controller.session().clone(),
            )
        };
        self.validate_disk_expected(expected, &normalized_target)?;

        let edits = compute_resolved_edits(&simulated, base_revision, &resolved)?;
        if !edits.is_empty() {
            let transaction = Transaction::new(base_revision, edits.clone());
            simulated
                .apply_transaction(&transaction)
                .map_err(|error| ConflictFailure::Failed(format!("准备保存内容失败：{error}")))?;
        }
        let simulated_snapshot = simulated.snapshot();
        let simulated_text = read_snapshot_normalized(&simulated_snapshot)
            .map_err(|error| ConflictFailure::Failed(format!("校验待保存内容失败：{error}")))?;
        if simulated_text != resolved {
            return Err(ConflictFailure::Failed(
                "合并内容未通过格式与行尾校验".to_owned(),
            ));
        }
        let (frozen_disk_actual, frozen_digest) =
            decode_frozen_disk_identity(&expected_disk_identity)?;
        let mut write_snapshot = simulated.save_snapshot();
        write_snapshot.identity = frozen_disk_actual.clone();
        // Reuse the save snapshot's baseline identity/digest fields so the atomic writer re-validates the frozen digest both before staging and before replacement.
        write_snapshot.baseline_identity = frozen_disk_actual;
        write_snapshot.baseline_digest = Some(frozen_digest);

        // Before atomic writing, re-verify draft revision/identity and the frozen disk digest within a short lock, occupying the save queue so the watcher defers its own writes.
        {
            let mut controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let local_now = Self::verify_local_expected(&controller, expected, &normalized_target)?;
            if local_now != current_local_identity {
                return Err(ConflictFailure::Stale(
                    "本地快照身份已变化，需要重新比较".to_owned(),
                ));
            }
            let reservation = controller
                .request_save_snapshot()
                .map_err(|error| ConflictFailure::Failed(format!("无法占位保存：{error}")))?
                .ok_or_else(|| ConflictFailure::Failed("保存队列正忙，请稍后重试".to_owned()))?;
            if reservation.revision != base_revision {
                let _ = controller.fail_save(reservation.revision, SaveFailureCode::Conflict);
                return Err(ConflictFailure::Stale(
                    "文档修订已变化，需要重新比较".to_owned(),
                ));
            }
        }
        // After placeholder and before writing to disk, re-read the disk outside the lock to confirm original identity and content digest still match; the writer also double-checks identity before staging/replacement.
        if let Err(error) = self.validate_disk_expected(expected, &normalized_target) {
            let _ = bound
                .handle
                .fail_save(base_revision, SaveFailureCode::Conflict);
            return Err(error);
        }

        let cancellation = SearchCancellation::default();
        let new_identity =
            match write_snapshot.save_atomic_cancellable(&normalized_target, &cancellation) {
                Ok(identity) => identity,
                Err(PagedDocumentError::SourceChanged) => {
                    let _ = bound
                        .handle
                        .fail_save(base_revision, SaveFailureCode::Conflict);
                    return Err(ConflictFailure::Stale(
                        "磁盘文件已变化，需要重新比较".to_owned(),
                    ));
                }
                Err(PagedDocumentError::Cancelled) => {
                    let _ = bound
                        .handle
                        .fail_save(base_revision, SaveFailureCode::Other);
                    return Err(ConflictFailure::Failed("保存已取消".to_owned()));
                }
                Err(error) => {
                    let _ = bound
                        .handle
                        .fail_save(base_revision, SaveFailureCode::Other);
                    return Err(ConflictFailure::Failed(format!("写入磁盘失败：{error}")));
                }
            };
        let paged_identity = if backend_kind == DocumentBackendKind::Paged {
            FileSource::open(&normalized_target)
                .and_then(|source| source.identity())
                .ok()
                .filter(|identity| FileIdentity::from(identity) == new_identity)
        } else {
            None
        };

        // Disk write committed: finish draft convergence/queue finalization within the same short lock, avoiding half-converged states after disk changes.
        let saved_revision = {
            let mut controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            let local_now =
                match Self::verify_local_expected(&controller, expected, &normalized_target) {
                    Ok(identity) => identity,
                    Err(error) => {
                        drop(controller);
                        let _ = bound
                            .handle
                            .fail_save(base_revision, SaveFailureCode::Conflict);
                        return Err(error);
                    }
                };
            if local_now != current_local_identity {
                drop(controller);
                let _ = bound
                    .handle
                    .fail_save(base_revision, SaveFailureCode::Conflict);
                return Err(ConflictFailure::Stale(
                    "文档在保存期间发生变化，请重新比较".to_owned(),
                ));
            }
            if edits.is_empty() {
                match controller.complete_save(base_revision, new_identity) {
                    Ok(Some(promoted)) => {
                        let _ = controller.fail_save(promoted.revision, SaveFailureCode::Other);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let _ = controller.fail_save(base_revision, SaveFailureCode::Other);
                        return Err(ConflictFailure::Failed(format!("确认保存失败：{error}")));
                    }
                }
                base_revision
            } else {
                controller
                    .fail_save(base_revision, SaveFailureCode::Other)
                    .map_err(|error| {
                        ConflictFailure::Failed(format!("释放保存占位失败：{error}"))
                    })?;
                let view_id = DocumentViewInstanceId::new();
                let transaction_id = controller.next_transaction_id();
                controller
                    .dispatch(DocumentCommand::ApplyTransaction {
                        view_id,
                        transaction_id,
                        transaction: Transaction::new(base_revision, edits),
                        selection_before: SourceSelection::default(),
                        selection_after: SourceSelection::default(),
                    })
                    .map_err(|error| ConflictFailure::Failed(format!("同步原稿失败：{error}")))?;
                controller.close_view(view_id);
                let actual = DocumentRevision(controller.session().revision());
                if actual.0 != base_revision.0.saturating_add(1) {
                    return Err(ConflictFailure::Failed(
                        "同步原稿后的修订与预期不一致".to_owned(),
                    ));
                }
                let converged_snapshot = controller.session().snapshot();
                let converged = read_snapshot_normalized(&converged_snapshot).map_err(|error| {
                    ConflictFailure::Failed(format!("校验原稿收敛失败：{error}"))
                })?;
                if converged != resolved {
                    return Err(ConflictFailure::Failed(
                        "原稿收敛内容与草稿不一致".to_owned(),
                    ));
                }
                let save_snapshot = controller
                    .request_save_snapshot()
                    .map_err(|error| ConflictFailure::Failed(format!("无法确认保存：{error}")))?
                    .ok_or_else(|| {
                        ConflictFailure::Failed("保存队列正忙，请稍后重试".to_owned())
                    })?;
                if save_snapshot.revision != actual {
                    let _ = controller.fail_save(save_snapshot.revision, SaveFailureCode::Other);
                    return Err(ConflictFailure::Failed(
                        "确认保存的修订与收敛结果不一致".to_owned(),
                    ));
                }
                if let Some(identity) = paged_identity {
                    save_snapshot.record_written_paged_identity(identity);
                }
                match controller.complete_save(actual, new_identity) {
                    Ok(Some(promoted)) => {
                        let _ = controller.fail_save(promoted.revision, SaveFailureCode::Other);
                    }
                    Ok(None) => {}
                    Err(error) => {
                        let _ = controller.fail_save(actual, SaveFailureCode::Other);
                        return Err(ConflictFailure::Failed(format!("确认保存失败：{error}")));
                    }
                }
                actual
            }
        };
        self.clear_binding(expected.document_id);
        self.forget_document(expected.document_id);
        self.clear_recovery_after_commit(&bound.handle, &normalized_target, saved_revision);
        Ok(saved_revision)
    }

    /// Overwrite the modified disk or rebuild externally-deleted files per create_new; disk writes execute outside the short lock and save is confirmed only on success.
    pub(super) fn overwrite_inner(
        &self,
        expected: &ConflictExpected,
    ) -> Result<(), ConflictFailure> {
        let normalized_target =
            normalize_operation_path(&expected.path).map_err(ConflictFailure::Failed)?;
        let bound = self
            .lease_for_path(expected.document_id, &normalized_target)
            .map_err(ConflictFailure::Stale)?;
        match expected.kind {
            ConflictKind::Modified => {
                let expected_disk_identity = expected
                    .disk_identity
                    .clone()
                    .ok_or_else(|| ConflictFailure::Stale("缺少磁盘快照绑定".to_owned()))?;
                let (frozen_disk_actual, frozen_digest) =
                    decode_frozen_disk_identity(&expected_disk_identity)?;
                let snapshot = {
                    let mut controller = bound
                        .handle
                        .lock()
                        .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
                    Self::ensure_save_ready(&controller)?;
                    Self::verify_local_expected(&controller, expected, &normalized_target)?;
                    let mut snapshot = controller
                        .request_save_snapshot()
                        .map_err(|error| ConflictFailure::Failed(error.to_string()))?
                        .ok_or_else(|| {
                            ConflictFailure::Failed("保存队列正忙，请稍后重试".to_owned())
                        })?;
                    if snapshot.revision != expected.document_revision {
                        let _ = controller.fail_save(snapshot.revision, SaveFailureCode::Conflict);
                        return Err(ConflictFailure::Stale(
                            "文档修订已变化，需要重新比较".to_owned(),
                        ));
                    }
                    snapshot.identity = frozen_disk_actual.clone();
                    snapshot.baseline_identity = frozen_disk_actual;
                    snapshot.baseline_digest = Some(frozen_digest);
                    snapshot
                };
                // Re-verify disk identity and frozen raw digest outside the lock; the writer still double-checks identity and digest before staging/replacement.
                if let Err(error) = self.validate_disk_expected(expected, &normalized_target) {
                    let _ = bound
                        .handle
                        .fail_save(snapshot.revision, SaveFailureCode::Conflict);
                    return Err(error);
                }
                let cancellation = SearchCancellation::default();
                let revision = snapshot.revision;
                let clean =
                    match snapshot.save_atomic_cancellable(&normalized_target, &cancellation) {
                        Ok(new_identity) => {
                            let mut controller = bound
                                .handle
                                .lock()
                                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
                            match controller.complete_save(revision, new_identity) {
                                Ok(Some(promoted)) => {
                                    let _ = controller
                                        .fail_save(promoted.revision, SaveFailureCode::Other);
                                }
                                Ok(None) => {}
                                Err(error) => {
                                    let _ = controller.fail_save(revision, SaveFailureCode::Other);
                                    return Err(ConflictFailure::Failed(format!(
                                        "确认覆盖结果失败：{error}"
                                    )));
                                }
                            }
                            !controller.session().dirty
                        }
                        Err(PagedDocumentError::SourceChanged) => {
                            let _ = bound.handle.fail_save(revision, SaveFailureCode::Conflict);
                            return Err(ConflictFailure::Stale(
                                "磁盘文件已变化，需要重新比较".to_owned(),
                            ));
                        }
                        Err(error) => {
                            let _ = bound.handle.fail_save(revision, SaveFailureCode::Other);
                            return Err(ConflictFailure::Failed(format!("覆盖磁盘失败：{error}")));
                        }
                    };
                self.clear_binding(expected.document_id);
                self.forget_document(expected.document_id);
                if clean {
                    self.clear_recovery_after_commit(&bound.handle, &normalized_target, revision);
                }
                Ok(())
            }
            ConflictKind::Deleted => {
                self.recreate_deleted_inner(expected, &normalized_target, &bound)
            }
        }
    }

    /// External-deletion rebuild: after the private staged file is fully written, publish the target only through atomic no-clobber commit and converge per committed identity.
    pub(super) fn recreate_deleted_inner(
        &self,
        expected: &ConflictExpected,
        normalized_target: &Path,
        bound: &BoundDocument,
    ) -> Result<(), ConflictFailure> {
        let (local_identity, backend_kind, staged_snapshot) = {
            let controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let local_identity =
                Self::verify_local_expected(&controller, expected, normalized_target)?;
            (
                local_identity,
                controller.session().store.kind(),
                controller.session().save_snapshot(),
            )
        };
        self.validate_disk_expected(expected, normalized_target)?;
        let parent = normalized_target
            .parent()
            .filter(|candidate| !candidate.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)
            .map_err(|error| ConflictFailure::Failed(format!("无法创建目标目录：{error}")))?;
        let cancellation = SearchCancellation::default();
        let staged = stage_snapshot_for_create_new(&staged_snapshot, parent, &cancellation)?;
        let reservation = {
            let mut controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let local_now = Self::verify_local_expected(&controller, expected, normalized_target)?;
            if local_now != local_identity {
                return Err(ConflictFailure::Stale(
                    "本地快照身份已变化，需要重新比较".to_owned(),
                ));
            }
            let snapshot = controller
                .request_save_snapshot()
                .map_err(|error| ConflictFailure::Failed(format!("无法占位重建保存：{error}")))?
                .ok_or_else(|| ConflictFailure::Failed("保存队列正忙，请稍后重试".to_owned()))?;
            if snapshot.revision != expected.document_revision {
                let _ = controller.fail_save(snapshot.revision, SaveFailureCode::Conflict);
                return Err(ConflictFailure::Stale(
                    "文档修订已变化，需要重新比较".to_owned(),
                ));
            }
            snapshot
        };
        let reservation_revision = reservation.revision;
        if let Err(error) = self.validate_disk_expected(expected, normalized_target) {
            let _ = bound
                .handle
                .fail_save(reservation_revision, SaveFailureCode::Conflict);
            return Err(error);
        }
        let committed = match commit_staged_no_replace(&staged, normalized_target) {
            Ok(committed) => committed,
            Err(CommitCreateNewError::Exists) => {
                let _ = bound
                    .handle
                    .fail_save(reservation_revision, SaveFailureCode::Conflict);
                return Err(ConflictFailure::Stale(
                    "同名文件已重新出现，需要重新比较".to_owned(),
                ));
            }
            Err(CommitCreateNewError::Failed(message)) => {
                let _ = bound
                    .handle
                    .fail_save(reservation_revision, SaveFailureCode::Other);
                return Err(ConflictFailure::Failed(message));
            }
        };
        // When identity re-reading after commit fails, reuse the committed staged file's platform identity instead of misreporting a successful commit (target already existing) as failure.
        let (new_identity, committed_paged) =
            committed_create_identity(&staged, normalized_target, committed);
        if backend_kind == DocumentBackendKind::Paged {
            reservation.record_written_paged_identity(committed_paged);
        }
        let clean = {
            let mut controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            let still_current = controller.document_id() == expected.document_id
                && DocumentRevision(controller.session().revision()) == expected.document_revision
                && controller.session().file_identity == local_identity
                && controller.external_conflict_reason().is_some();
            if !still_current {
                drop(controller);
                let _ = bound
                    .handle
                    .fail_save(reservation_revision, SaveFailureCode::Conflict);
                return Err(ConflictFailure::Stale(
                    "文档在重建期间发生变化，请重新比较".to_owned(),
                ));
            }
            match controller.complete_save(reservation_revision, new_identity) {
                Ok(Some(promoted)) => {
                    let _ = controller.fail_save(promoted.revision, SaveFailureCode::Other);
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = controller.fail_save(reservation_revision, SaveFailureCode::Other);
                    return Err(ConflictFailure::Failed(format!(
                        "确认重建结果失败：{error}"
                    )));
                }
            }
            !controller.session().dirty
        };
        self.clear_binding(expected.document_id);
        self.forget_document(expected.document_id);
        if clean {
            self.clear_recovery_after_commit(
                &bound.handle,
                normalized_target,
                reservation_revision,
            );
        }
        Ok(())
    }

    /// Abandon local edits and install the current disk version; preserves disk encoding/BOM/line endings and sends a Saved notification after success to tell views to clean up.
    pub(super) fn reload_disk_inner(
        &self,
        expected: &ConflictExpected,
    ) -> Result<(), ConflictFailure> {
        let normalized_target =
            normalize_operation_path(&expected.path).map_err(ConflictFailure::Failed)?;
        if expected.kind != ConflictKind::Modified {
            return Err(ConflictFailure::Stale(
                "磁盘文件已删除，无法重载".to_owned(),
            ));
        }
        let expected_disk_identity = expected
            .disk_identity
            .clone()
            .ok_or_else(|| ConflictFailure::Stale("缺少磁盘快照绑定".to_owned()))?;
        let (frozen_disk_actual, _) = decode_frozen_disk_identity(&expected_disk_identity)?;
        let bound = self
            .lease_for_path(expected.document_id, &normalized_target)
            .map_err(ConflictFailure::Stale)?;
        let (base_revision, local_identity, local_format, limits, force_paged) = {
            let controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let local_identity =
                Self::verify_local_expected(&controller, expected, &normalized_target)?;
            let session = controller.session();
            (
                expected.document_revision,
                local_identity,
                session.profile.format.clone(),
                session.loading_limits,
                session.store.kind() == DocumentBackendKind::Paged,
            )
        };
        self.validate_disk_expected(expected, &normalized_target)?;

        let policy = LoadingPolicy {
            max_resident_bytes: Some(limits.max_resident_bytes),
            force_safe_source: force_paged,
        };
        let probe = gmark_application::DocumentProbePort::probe_with_policy(
            self.service.prober().as_ref(),
            &normalized_target,
            policy,
        )
        .map_err(|error| ConflictFailure::Failed(format!("无法探测磁盘文件：{error}")))?;
        if FileIdentity::from(&probe.identity) != frozen_disk_actual {
            return Err(ConflictFailure::Stale(
                "磁盘文件已变化，需要重新比较".to_owned(),
            ));
        }
        let prepared = match build_session_from_probe(&normalized_target, probe, local_format) {
            Ok(session) => session,
            Err(message) => {
                return Err(reload_prepare_failure(
                    &normalized_target,
                    &expected_disk_identity,
                    message,
                ));
            }
        };
        if prepared.file_identity != frozen_disk_actual {
            return Err(ConflictFailure::Stale(
                "磁盘文件在读取期间发生变化".to_owned(),
            ));
        }
        self.validate_disk_expected(expected, &normalized_target)?;
        let paged_identity = if prepared.store.kind() == DocumentBackendKind::Paged {
            let identity = FileSource::open(&normalized_target)
                .and_then(|source| source.identity())
                .map_err(|error| ConflictFailure::Failed(format!("回读磁盘身份失败：{error}")))?;
            if FileIdentity::from(&identity) != frozen_disk_actual {
                return Err(ConflictFailure::Stale(
                    "磁盘文件在重载期间发生变化".to_owned(),
                ));
            }
            Some(identity)
        } else {
            None
        };

        let new_revision = {
            let mut controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            let current_local =
                Self::verify_local_expected(&controller, expected, &normalized_target)?;
            if current_local != local_identity {
                return Err(ConflictFailure::Stale(
                    "文档身份已变化，需要重新比较".to_owned(),
                ));
            }
            controller
                .reload_prepared_document_after_confirmation(
                    base_revision,
                    local_identity,
                    prepared,
                )
                .map_err(|error| match error {
                    ControllerError::ExternalRevisionMismatch { .. }
                    | ControllerError::ExternalIdentityMismatch { .. } => {
                        ConflictFailure::Stale("文档在重载期间发生变化".to_owned())
                    }
                    error => ConflictFailure::Failed(format!("安装磁盘版本失败：{error}")),
                })?;
            let new_revision = DocumentRevision(controller.session().revision());
            let save_snapshot = controller
                .request_save_snapshot()
                .map_err(|error| ConflictFailure::Failed(format!("无法确认重载结果：{error}")))?
                .ok_or_else(|| ConflictFailure::Failed("保存队列正忙，请稍后重试".to_owned()))?;
            if save_snapshot.revision != new_revision {
                let _ = controller.fail_save(save_snapshot.revision, SaveFailureCode::Other);
                return Err(ConflictFailure::Failed(
                    "确认重载的修订与安装结果不一致".to_owned(),
                ));
            }
            if let Some(identity) = paged_identity {
                save_snapshot.record_written_paged_identity(identity);
            }
            match controller.complete_save(new_revision, frozen_disk_actual) {
                Ok(Some(promoted)) => {
                    let _ = controller.fail_save(promoted.revision, SaveFailureCode::Other);
                }
                Ok(None) => {}
                Err(error) => {
                    let _ = controller.fail_save(new_revision, SaveFailureCode::Other);
                    return Err(ConflictFailure::Failed(format!(
                        "确认重载结果失败：{error}"
                    )));
                }
            }
            new_revision
        };
        self.clear_binding(expected.document_id);
        self.forget_document(expected.document_id);
        self.clear_recovery_after_commit(&bound.handle, &normalized_target, new_revision);
        Ok(())
    }

    /// Save-as the frozen original document's current immutable snapshot as a new copy; writing back to the original or overwriting any existing target is refused.
    pub(super) fn save_copy_inner(
        &self,
        expected: &ConflictExpected,
        destination: &Path,
    ) -> Result<(), ConflictFailure> {
        if destination.as_os_str().is_empty() {
            return Err(ConflictFailure::Failed("副本目标路径为空".to_owned()));
        }
        let normalized_target =
            normalize_operation_path(&expected.path).map_err(ConflictFailure::Failed)?;
        let normalized_destination = normalize_operation_path(destination)
            .map_err(|error| ConflictFailure::Failed(format!("无法规范化副本目标：{error}")))?;
        if lexical_paths_match(&normalized_target, &normalized_destination) {
            return Err(ConflictFailure::Failed(
                "副本目标不能与原文档路径相同".to_owned(),
            ));
        }
        let bound = self
            .lease_for_path(expected.document_id, &normalized_target)
            .map_err(ConflictFailure::Stale)?;
        {
            let controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            Self::verify_local_expected(&controller, expected, &normalized_target)?;
        }
        self.validate_disk_expected(expected, &normalized_target)?;
        match std::fs::symlink_metadata(&normalized_destination) {
            Ok(_) => {
                return Err(ConflictFailure::Failed(
                    "副本目标已存在，请选择其他路径".to_owned(),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(ConflictFailure::Failed(format!(
                    "无法检查副本目标：{error}"
                )));
            }
        }
        // Occupy the target registry key without waiting, both avoiding the UI thread waiting on a slot being opened and blocking new opens of the target while writing the copy.
        let _destination_reservation = match self
            .service
            .registry_arc()
            .reserve_save_as_outcome(&bound.handle, key_for_path(&normalized_destination))
        {
            Ok(SaveAsReserveOutcome::Reserved(reservation)) => reservation,
            Ok(SaveAsReserveOutcome::Occupied { .. }) => {
                return Err(ConflictFailure::Failed(
                    "副本目标正被其他文档打开".to_owned(),
                ));
            }
            Err(_) => {
                return Err(ConflictFailure::Failed(
                    "副本目标正被其他文档占用".to_owned(),
                ));
            }
        };
        self.validate_disk_expected(expected, &normalized_target)?;
        let snapshot = {
            let controller = bound
                .handle
                .lock()
                .map_err(|error| ConflictFailure::Failed(error.to_string()))?;
            Self::ensure_save_ready(&controller)?;
            Self::verify_local_expected(&controller, expected, &normalized_target)?;
            controller.session().save_snapshot()
        };
        let parent = normalized_destination
            .parent()
            .filter(|candidate| !candidate.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        std::fs::create_dir_all(parent)
            .map_err(|error| ConflictFailure::Failed(format!("无法创建副本目录：{error}")))?;
        let cancellation = SearchCancellation::default();
        let staged = stage_snapshot_for_create_new(&snapshot, parent, &cancellation)?;
        match commit_staged_no_replace(&staged, &normalized_destination) {
            Ok(_) => Ok(()),
            Err(CommitCreateNewError::Exists) => Err(ConflictFailure::Failed(
                "副本目标已存在，请选择其他路径".to_owned(),
            )),
            Err(CommitCreateNewError::Failed(message)) => Err(ConflictFailure::Failed(message)),
        }
    }
}
