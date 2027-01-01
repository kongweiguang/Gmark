// @author kongweiguang

use super::*;

impl ConflictHost for RootConflictHost {
    /// Aliases use only memory bindings confirmed at open time; state reads never trigger disk probing.
    fn conflict_state(&self, document_id: DocumentId, path: &Path) -> Option<ConflictObservation> {
        if path.as_os_str().is_empty() {
            return None;
        }
        let resolved_path = self
            .service
            .resolve_open_path_alias(path, document_id)
            .unwrap_or_else(|| path.to_path_buf());
        let bound = self.lookup_handle_memory(document_id, &resolved_path)?;
        let controller = bound.handle.lock().ok()?;
        if controller.document_id() != document_id {
            return None;
        }
        let reason = controller.external_conflict_reason()?;
        let session = controller.session();
        let local_path = session.file_identity.canonical_path.clone();
        if local_path.as_os_str().is_empty() {
            return None;
        }
        let simplified = simplify_verbatim_path(local_path);
        if !lexical_paths_match(&simplified, &resolved_path) {
            return None;
        }
        let kind = if reason == ExternalConflictReason::DiskDeleted {
            ConflictKind::Deleted
        } else {
            ConflictKind::Modified
        };
        let disk_identity = if kind == ConflictKind::Deleted {
            None
        } else {
            self.binding_for(document_id).and_then(|binding| {
                // Rendering paths forbid canonicalize/disk IO; only lexical path and cached-identity reads are allowed.
                lexical_paths_match(&binding.path, &simplified).then_some(binding.identity)
            })
        };
        Some(ConflictObservation {
            kind,
            document_revision: DocumentRevision(session.revision()),
            path: simplified,
            disk_identity,
        })
    }

    /// Re-read the disk and compare with locally actually-saved bytes: missing counts as external deletion, truly identical bytes count as resolved, anything else returns the latest disk identity.
    fn observe(
        &self,
        document_id: DocumentId,
        path: &Path,
    ) -> Result<Option<ConflictObservation>, String> {
        if path.as_os_str().is_empty() {
            return Ok(None);
        }
        let normalized = normalize_operation_path(path)?;
        let bound = self.lease_for_path(document_id, &normalized)?;
        let snapshot = {
            let controller = bound.handle.lock().map_err(|error| error.to_string())?;
            if controller.document_id() != document_id {
                return Err("共享文档身份与冻结目标不一致".to_owned());
            }
            if controller.external_conflict_reason().is_none() {
                return Ok(None);
            }
            let session = controller.session();
            let local_path = session.file_identity.canonical_path.clone();
            if local_path.as_os_str().is_empty() || !lexical_paths_match(&local_path, &normalized) {
                return Err("共享文档路径与冻结目标不一致".to_owned());
            }
            (
                DocumentRevision(session.revision()),
                session.clone(),
                simplify_verbatim_path(local_path),
            )
        };
        let stored_path = snapshot.2;
        match inspect_disk(&normalized) {
            Err(DiskFailure::Missing) => {
                self.clear_binding(document_id);
                Ok(Some(ConflictObservation {
                    kind: ConflictKind::Deleted,
                    document_revision: snapshot.0,
                    path: stored_path,
                    disk_identity: None,
                }))
            }
            Err(DiskFailure::Unavailable(message)) => Err(format!("无法读取磁盘文件：{message}")),
            Err(DiskFailure::Changed(message)) => Err(message),
            Ok(disk) => {
                if !lexical_paths_match(&disk.identity.canonical_path, &stored_path) {
                    return Err("磁盘目标路径已解析到其他文件".to_owned());
                }
                if session_matches_disk_bytes(&snapshot.1, &disk) {
                    self.clear_binding(document_id);
                    return Ok(None);
                }
                let identity = enrich_disk_identity(&disk.identity, disk.raw_digest);
                self.store_binding(document_id, &stored_path, identity.clone());
                Ok(Some(ConflictObservation {
                    kind: ConflictKind::Modified,
                    document_revision: snapshot.0,
                    path: stored_path,
                    disk_identity: Some(identity),
                }))
            }
        }
    }

    /// Reuse the existing diff host to capture external conflicts; missing targets or read changes return errors directly.
    fn capture(&self, document_id: DocumentId, path: &Path) -> Result<DiffCapture, String> {
        self.capture_for_request(document_id, path)
    }

    /// Branch-B merge save entry: shares the single-confirmation write/convergence core and staleness classification with the C port.
    fn save_resolved(
        &self,
        expected: &ConflictExpected,
        local_identity: &FileIdentity,
        draft: &str,
    ) -> Result<DocumentRevision, ConflictWriteError> {
        self.save_resolved_expected(expected, local_identity, draft)
    }

    /// Reload the disk version and notify save completion; any frozen binding change is rejected before installation and leaves local edits untouched.
    fn reload_disk(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError> {
        self.reload_disk_inner(expected)
            .map_err(ConflictFailure::into_write_error)
    }

    /// Overwrite the modified disk or rebuild externally-deleted files per create_new semantics; success clears conflict/dirty and syncs views.
    fn overwrite(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError> {
        self.overwrite_inner(expected)
            .map_err(ConflictFailure::into_write_error)
    }

    /// Save-as current local content to a user-chosen target; does not change original document content, dirty, or conflict state.
    fn save_copy(
        &self,
        expected: &ConflictExpected,
        destination: &Path,
    ) -> Result<(), ConflictWriteError> {
        self.save_copy_inner(expected, destination)
            .map_err(ConflictFailure::into_write_error)
    }

    /// After closing a conflict tab or converging a save, clean up the recovery seed and diff route in the shared `DiffHostState`.
    fn forget_document(&self, document_id: DocumentId) {
        RootConflictHost::forget_document(self, document_id);
    }
}

/// Apply normalized edits to the simulated/real session; Paged is mapped back to raw line-ending/BOM byte coordinates, preserving untouched formatting.
pub(super) fn compute_resolved_edits(
    session: &DocumentSession,
    base_revision: DocumentRevision,
    resolved: &str,
) -> Result<Vec<SourceEdit>, ConflictFailure> {
    let snapshot = session.snapshot();
    let len = snapshot.len();
    if len > MAX_DIFF_BYTES {
        return Err(ConflictFailure::Failed(
            "文档超过冲突保存校验预算".to_owned(),
        ));
    }
    let bytes = if len == 0 {
        Vec::new()
    } else {
        snapshot
            .read_range(0..len)
            .map_err(|error| ConflictFailure::Failed(error.to_string()))?
    };
    let old_raw = String::from_utf8(bytes)
        .map_err(|_| ConflictFailure::Failed("文档快照不是有效 UTF-8".to_owned()))?;
    let old_normalized = normalize_external_text(&old_raw);
    if old_normalized == resolved {
        return Ok(Vec::new());
    }
    let normalized_edits = match diff_to_source_edits(&old_normalized, resolved) {
        Some(edits) if !edits.is_empty() => edits,
        _ => vec![SourceEdit::new(
            0..old_normalized.len() as u64,
            resolved.to_owned(),
        )],
    };
    let normalized_transaction = Transaction::new(base_revision, normalized_edits);
    match &session.store {
        DocumentStore::Resident(_) => Ok(normalized_transaction.edits),
        DocumentStore::Paged(_) => {
            let mapping = PagedRawSourceMap::new(&old_raw);
            let mapped = mapping
                .map_transaction(&normalized_transaction)
                .map_err(|error| {
                    ConflictFailure::Failed(format!("映射原始字节范围失败：{error}"))
                })?;
            Ok(mapped.edits)
        }
    }
}

/// Read the snapshot and return normalized LF text; used to verify convergence consistency between simulated and real controllers.
pub(super) fn read_snapshot_normalized(
    snapshot: &Arc<dyn DocumentSnapshot>,
) -> Result<String, String> {
    let len = snapshot.len();
    let bytes = if len == 0 {
        Vec::new()
    } else {
        snapshot
            .read_range(0..len)
            .map_err(|error| error.to_string())?
    };
    let text = String::from_utf8(bytes).map_err(|_| "文档快照不是有效 UTF-8".to_owned())?;
    Ok(normalize_external_text(&text))
}

/// Determine whether actual bytes produced by the local session with current encoding/source format exactly match the disk's raw bytes.
///
/// Comparing only normalized text is not enough: when BOM or per-line newlines are rewritten the normalized text is identical but actual disk content changed,
/// so the conflict must be kept rather than falsely judged as already consistent.
pub(super) fn session_matches_disk_bytes(session: &DocumentSession, disk: &DiskSnapshot) -> bool {
    if matches!(&session.store, DocumentStore::Resident(_)) {
        return match session.serialized_bytes() {
            Ok(bytes) => disk.raw_digest == gmark_paged_document::digest_bytes(&bytes),
            Err(_) => false,
        };
    }
    let (Some(decoded), Some(detected_encoding)) = (
        disk.decoded_text.as_deref(),
        disk.detected_encoding.as_ref(),
    ) else {
        return false;
    };
    if &session.profile.encoding != detected_encoding {
        return false;
    }
    match &session.store {
        DocumentStore::Resident(_) => false,
        DocumentStore::Paged(_) => {
            let snapshot = session.snapshot();
            let len = snapshot.len();
            if len > MAX_DIFF_BYTES {
                return false;
            }
            let bytes = match snapshot.read_range(0..len) {
                Ok(bytes) => bytes,
                Err(_) => return false,
            };
            let raw = match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(_) => return false,
            };
            let expected = match detected_encoding {
                TextEncoding::Utf8 { bom: true } => {
                    decoded.strip_prefix('\u{feff}').unwrap_or(decoded)
                }
                _ => decoded,
            };
            raw.as_str() == expected
        }
    }
}

/// Read the disk file identity and raw-byte digest, retaining decoded text/encoding for strict equality judgment.
pub(super) fn inspect_disk(path: &Path) -> Result<DiskSnapshot, DiskFailure> {
    match std::fs::metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(DiskFailure::Unavailable("目标不是普通文件".to_owned()));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(DiskFailure::Missing);
        }
        Err(error) => return Err(DiskFailure::Unavailable(error.to_string())),
    }
    let source = match FileSource::open(path) {
        Ok(source) => source,
        Err(PagedDocumentError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            return Err(DiskFailure::Missing);
        }
        Err(error) => return Err(DiskFailure::Unavailable(error.to_string())),
    };
    let before = source
        .identity()
        .map_err(|error| DiskFailure::Unavailable(error.to_string()))?;
    let identity = FileIdentity::from(&before);
    let len = before.len;
    if len > MAX_DIFF_BYTES {
        // Large files are also stream-hashed byte-wise; skipping the digest must not cause in-place rewrites under the same identity to escape detection.
        let mut hasher = Sha256::new();
        let mut offset = 0_u64;
        while offset < len {
            let end = offset.saturating_add(STREAM_DIGEST_CHUNK_BYTES).min(len);
            let chunk = source
                .read_range(offset, end)
                .map_err(|error| DiskFailure::Unavailable(error.to_string()))?;
            hasher.update(&chunk);
            offset = end;
        }
        let after = source
            .identity()
            .map_err(|error| DiskFailure::Unavailable(error.to_string()))?;
        if before != after {
            return Err(DiskFailure::Changed(
                "磁盘文件在读取期间发生变化".to_owned(),
            ));
        }
        let raw_digest: [u8; 32] = hasher.finalize().into();
        return Ok(DiskSnapshot {
            identity,
            decoded_text: None,
            detected_encoding: None,
            raw_digest,
        });
    }
    let bytes = if len == 0 {
        Vec::new()
    } else {
        source
            .read_range(0, len)
            .map_err(|error| DiskFailure::Unavailable(error.to_string()))?
    };
    let after = source
        .identity()
        .map_err(|error| DiskFailure::Unavailable(error.to_string()))?;
    if before != after {
        return Err(DiskFailure::Changed(
            "磁盘文件在读取期间发生变化".to_owned(),
        ));
    }
    let raw_digest = gmark_paged_document::digest_bytes(&bytes);
    let (decoded_text, detected_encoding) =
        decode_disk_bytes(&bytes).map_err(DiskFailure::Unavailable)?;
    Ok(DiskSnapshot {
        identity,
        decoded_text: Some(decoded_text),
        detected_encoding: Some(detected_encoding),
        raw_digest,
    })
}

/// Reuse the existing decoder to recognize UTF-8/UTF-16/legacy text while preserving the BOM/line-ending facts covered by the raw-byte digest.
pub(super) fn decode_disk_bytes(bytes: &[u8]) -> Result<(String, TextEncoding), String> {
    gmark_infrastructure::document_io::decode_markdown_bytes(bytes)
        .map(|opened| (opened.text, opened.text_encoding))
        .map_err(|error| error.to_string())
}

/// Encode the actual disk identity and raw-byte digest into a frozen identity; callers pass it back without modifying B/C request types.
pub(super) fn enrich_disk_identity(actual: &FileIdentity, digest: [u8; 32]) -> FileIdentity {
    let mut token = String::with_capacity(96);
    token.push_str(FROZEN_DIGEST_TAG);
    token.push('|');
    token.push_str(actual.platform_id.as_deref().unwrap_or(""));
    token.push('|');
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut token, "{byte:02x}");
    }
    FileIdentity {
        canonical_path: actual.canonical_path.clone(),
        len: actual.len,
        modified_nanos: actual.modified_nanos,
        platform_id: Some(Arc::<str>::from(token)),
    }
}

/// Decode the real platform identity and raw-byte digest from a frozen identity; missing labels or corrupted format are always ruled stale.
pub(super) fn decode_frozen_disk_identity(
    expected: &FileIdentity,
) -> Result<(FileIdentity, [u8; 32]), ConflictFailure> {
    let token = expected
        .platform_id
        .as_deref()
        .ok_or_else(|| ConflictFailure::Stale("旧绑定缺少内容摘要，需要重新比较".to_owned()))?;
    let prefix = format!("{FROZEN_DIGEST_TAG}|");
    let rest = token
        .strip_prefix(prefix.as_str())
        .ok_or_else(|| ConflictFailure::Stale("旧绑定缺少内容摘要，需要重新比较".to_owned()))?;
    let (actual_platform, hex) = rest
        .rsplit_once('|')
        .ok_or_else(|| ConflictFailure::Stale("冻结磁盘身份格式损坏".to_owned()))?;
    if hex.len() != 64 {
        return Err(ConflictFailure::Stale("冻结磁盘身份格式损坏".to_owned()));
    }
    let mut digest = [0_u8; 32];
    for (index, chunk) in hex.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        let high = (chunk[0] as char)
            .to_digit(16)
            .ok_or_else(|| ConflictFailure::Stale("冻结磁盘身份格式损坏".to_owned()))?;
        let low = (chunk[1] as char)
            .to_digit(16)
            .ok_or_else(|| ConflictFailure::Stale("冻结磁盘身份格式损坏".to_owned()))?;
        digest[index] = ((high << 4) | low) as u8;
    }
    let actual = FileIdentity {
        canonical_path: expected.canonical_path.clone(),
        len: expected.len,
        modified_nanos: expected.modified_nanos,
        platform_id: if actual_platform.is_empty() {
            None
        } else {
            Some(Arc::<str>::from(actual_platform))
        },
    };
    Ok((actual, digest))
}

/// Construct the disk session per probe results, reusing existing encoding preparation and paged/resident session construction rules.
pub(super) fn build_session_from_probe(
    path: &Path,
    probe: OpenProbe,
    original_format: DocumentFormat,
) -> Result<DocumentSession, String> {
    let source = FileSource::open(path).map_err(|error| error.to_string())?;
    let prepared =
        prepare_utf8_source(source, probe.encoding.clone()).map_err(|error| error.to_string())?;
    let source_identity = prepared
        .save_plan()
        .map(|plan| plan.original_identity().clone())
        .map_or_else(
            || {
                prepared
                    .source()
                    .identity()
                    .map_err(|error| error.to_string())
            },
            Ok,
        )?;
    if source_identity != probe.identity {
        return Err("磁盘文件在准备会话期间发生变化".to_owned());
    }
    let mut profile = probe.profile();
    profile.format = original_format;
    let mut policy = LoadingPolicy {
        max_resident_bytes: Some(probe.options.max_resident_bytes),
        force_safe_source: probe.force_safe_source,
    };
    if probe.strategy == OpenStrategy::Paged
        && OpenPolicyResolver.resolve(policy, &profile).backend == DocumentBackendKind::Resident
    {
        policy.force_safe_source = true;
    }
    let plan = OpenPolicyResolver.resolve(policy, &profile);
    let store = if probe.strategy == OpenStrategy::Paged {
        let index = LineIndex::build(prepared.source()).map_err(|error| error.to_string())?;
        let document =
            PagedDocument::from_prepared(prepared, index).map_err(|error| error.to_string())?;
        DocumentStore::Paged(Box::new(document))
    } else {
        let source = prepared.source();
        // `prepare_utf8_source` returns a zero-copy view of `slice_from(3)` for UTF-8 BOM files,
        // whose logical length is smaller than physical `metadata.len()`; reads must use `logical_len()`.
        let len = source.logical_len();
        let bytes = if len == 0 {
            Vec::new()
        } else {
            source
                .read_range(0, len)
                .map_err(|error| error.to_string())?
        };
        let text =
            String::from_utf8(bytes).map_err(|_| "准备的磁盘正文不是有效 UTF-8".to_owned())?;
        DocumentStore::Resident(Box::new(ResidentDocument::new(
            &text,
            probe.encoding.clone(),
            source_identity.clone(),
        )))
    };
    DocumentSession::new(profile, store, plan, FileIdentity::from(&source_identity))
        .map_err(|error| error.to_string())
}

/// When disk preparation fails, re-verify against frozen identity/digest: a changed target becomes Stale, otherwise it is retryable Failed.
pub(super) fn reload_prepare_failure(
    normalized_target: &Path,
    expected_disk_identity: &FileIdentity,
    message: String,
) -> ConflictFailure {
    match RootConflictHost::verify_disk_expected(normalized_target, expected_disk_identity) {
        Ok(_) => ConflictFailure::Failed(format!("准备磁盘版本失败：{message}")),
        Err(error) => error,
    }
}

/// Fully encode the immutable snapshot into a private staging directory inside the target directory, avoiding any preemption window of writing by visible path.
pub(super) fn stage_snapshot_for_create_new(
    snapshot: &DocumentSaveSnapshot,
    parent: &Path,
    cancellation: &SearchCancellation,
) -> Result<StagedCreateFile, ConflictFailure> {
    let stage_dir = tempfile::Builder::new()
        .prefix(".gmark-conflict-stage-")
        .tempdir_in(parent)
        .map_err(|error| ConflictFailure::Failed(format!("无法创建暂存目录：{error}")))?;
    let payload = stage_dir.path().join("payload");
    snapshot
        .save_as_atomic_cancellable(&payload, cancellation)
        .map_err(|error| ConflictFailure::Failed(format!("写入重建暂存文件失败：{error}")))?;
    let payload_identity = FileSource::open(&payload)
        .and_then(|source| source.identity())
        .map_err(|error| ConflictFailure::Failed(format!("读取暂存文件身份失败：{error}")))?;
    Ok(StagedCreateFile {
        _stage_dir: stage_dir,
        payload,
        payload_identity,
    })
}

/// Publish the complete staged file to the target: hard-link preferred; on fallback copy fully into a private temp file then commit with persist_noclobber.
pub(super) fn commit_staged_no_replace(
    staged: &StagedCreateFile,
    target: &Path,
) -> Result<CommittedCreate, CommitCreateNewError> {
    match std::fs::hard_link(&staged.payload, target) {
        Ok(()) => return Ok(CommittedCreate::HardLinked),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(CommitCreateNewError::Exists);
        }
        Err(_) => {}
    }
    let parent = target
        .parent()
        .filter(|candidate| !candidate.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut input = std::fs::File::open(&staged.payload)
        .map_err(|error| CommitCreateNewError::Failed(format!("打开暂存文件失败：{error}")))?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".gmark-conflict-commit-")
        .tempfile_in(parent)
        .map_err(|error| CommitCreateNewError::Failed(format!("创建提交暂存失败：{error}")))?;
    std::io::copy(&mut input, temporary.as_file_mut())
        .map_err(|error| CommitCreateNewError::Failed(format!("复制暂存内容失败：{error}")))?;
    temporary
        .as_file_mut()
        .flush()
        .map_err(|error| CommitCreateNewError::Failed(format!("刷新提交暂存失败：{error}")))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| CommitCreateNewError::Failed(format!("同步提交暂存失败：{error}")))?;
    match temporary.persist_noclobber(target) {
        Ok(file) => {
            drop(file);
            Ok(CommittedCreate::CopiedThroughTemp)
        }
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            drop(error);
            Err(CommitCreateNewError::Exists)
        }
        Err(error) => {
            let message = error.error.to_string();
            drop(error);
            Err(CommitCreateNewError::Failed(message))
        }
    }
}

/// Resolve the new identity from the committed staged file; when target re-reading fails, reuse the staged file's platform identity instead of misreporting commit failure.
pub(super) fn committed_create_identity(
    staged: &StagedCreateFile,
    target: &Path,
    _committed: CommittedCreate,
) -> (FileIdentity, gmark_paged_document::FileIdentity) {
    if let Ok(identity) = FileSource::open(target).and_then(|source| source.identity()) {
        return (FileIdentity::from(&identity), identity);
    }
    let mut identity = staged.payload_identity.clone();
    identity.path = target.to_path_buf();
    (FileIdentity::from(&identity), identity)
}

/// Background operations resolve the current path then re-verify document identity; re-pointed links cannot pass the original document binding validation.
pub(super) fn normalize_operation_path(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("文档路径为空".to_owned());
    }
    let resolved = std::fs::canonicalize(path).or_else(|_| {
        let parent = path
            .parent()
            .ok_or_else(|| std::io::Error::other("missing parent"))?;
        let name = path
            .file_name()
            .ok_or_else(|| std::io::Error::other("missing file name"))?;
        Ok::<_, std::io::Error>(std::fs::canonicalize(parent)?.join(name))
    });
    Ok(lexical_normalize_path(
        &resolved.unwrap_or_else(|_| path.to_path_buf()),
    ))
}

/// Pure in-memory path normalization: never touches disk, only absolutizes and verbatim-normalizes missing/unnormalized inputs.
pub(super) fn lexical_normalize_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    };
    simplify_verbatim_path(absolute)
}

/// Build the registry key placeholder identity from a normalized path; Windows case-folding is handled by `DocumentRegistryKey`.
pub(super) fn key_for_path(path: &Path) -> DocumentRegistryKey {
    let placeholder = FileIdentity {
        canonical_path: path.to_path_buf(),
        len: 0,
        modified_nanos: None,
        platform_id: None,
    };
    DocumentRegistryKey::for_file(&placeholder)
}

/// Pure in-memory path comparison: only lexical absolutizing/verbatim normalization and Windows case-folding, never touching the filesystem.
pub(super) fn lexical_paths_match(left: &Path, right: &Path) -> bool {
    let left = lexical_normalize_path(left);
    let right = lexical_normalize_path(right);
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}

/// Strip the `\?\` prefix of regular drives and UNC, keeping pure in-memory comparison consistent with existing path-identity semantics.
pub(super) fn simplify_verbatim_path(path: PathBuf) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let Some(raw) = path.to_str() else {
            return path;
        };
        let Some(stripped) = raw.strip_prefix(r"\\?\") else {
            return path;
        };
        if let Some(unc) = stripped.strip_prefix("UNC\\") {
            return PathBuf::from(format!(r"\\{unc}"));
        }
        let bytes = stripped.as_bytes();
        let is_drive_path = bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\';
        if !is_drive_path || stripped.len() >= 260 {
            return path;
        }
        PathBuf::from(stripped)
    }
    #[cfg(not(target_os = "windows"))]
    {
        path
    }
}
