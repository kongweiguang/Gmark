// @author kongweiguang

use super::*;

impl ConflictHost for RootConflictHost {
    /// 别名只使用打开时确认的内存绑定，状态读取不触发磁盘探测。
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
                // 渲染路径禁止 canonicalize/磁盘 IO；仅做词法路径与缓存身份读取。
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

    /// 重新读取磁盘并与本地实际保存字节比较：缺失判外删、真实字节一致判解除，其余返回最新磁盘身份。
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

    /// 复用既有差异宿主捕获外部冲突；目标缺失或读取变化直接返回错误。
    fn capture(&self, document_id: DocumentId, path: &Path) -> Result<DiffCapture, String> {
        self.capture_for_request(document_id, path)
    }

    /// B 合并保存入口：与 C 端口共享单次确认写盘/收敛核心与过期分类。
    fn save_resolved(
        &self,
        expected: &ConflictExpected,
        local_identity: &FileIdentity,
        draft: &str,
    ) -> Result<DocumentRevision, ConflictWriteError> {
        self.save_resolved_expected(expected, local_identity, draft)
    }

    /// 重载磁盘版本并通知保存完成；任何冻结绑定变化在安装前拒绝且不改本地编辑。
    fn reload_disk(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError> {
        self.reload_disk_inner(expected)
            .map_err(ConflictFailure::into_write_error)
    }

    /// 覆写修改磁盘或按 create_new 语义重建外删文件；成功清冲突/dirty 并同步视图。
    fn overwrite(&self, expected: &ConflictExpected) -> Result<(), ConflictWriteError> {
        self.overwrite_inner(expected)
            .map_err(ConflictFailure::into_write_error)
    }

    /// 另存当前本地内容到用户选定目标；不改变原稿内容、dirty 或冲突状态。
    fn save_copy(
        &self,
        expected: &ConflictExpected,
        destination: &Path,
    ) -> Result<(), ConflictWriteError> {
        self.save_copy_inner(expected, destination)
            .map_err(ConflictFailure::into_write_error)
    }

    /// 关闭冲突标签或保存收敛后清理共享 `DiffHostState` 中的恢复种子与差异路由。
    fn forget_document(&self, document_id: DocumentId) {
        RootConflictHost::forget_document(self, document_id);
    }
}

/// 将规范化编辑应用到模拟/真实会话；Paged 映射回原始行尾/BOM 字节坐标，保留未触及格式。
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

/// 读取快照并返回规范化 LF 文本；用于校验模拟/真实控制器收敛内容一致。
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

/// 判断本地会话按当前编码/源格式产出的实际字节是否与磁盘原始字节完全一致。
///
/// 不能只比较归一文本：BOM 或逐行换行被改写时归一文本相同，但磁盘实际内容已变，
/// 此时应继续保留冲突而不是误判为“已一致”。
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

/// 读取磁盘文件身份与原始字节摘要，并保留解码文本/编码供严格等值判断。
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
        // 大文件也流式哈希原始字节，不能因跳过摘要而使同身份原地改写漏检。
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

/// 复用既有解码器识别 UTF-8/UTF-16/legacy 文本，同时保留原始字节摘要所覆盖的 BOM/行尾事实。
pub(super) fn decode_disk_bytes(bytes: &[u8]) -> Result<(String, TextEncoding), String> {
    gmark_infrastructure::document_io::decode_markdown_bytes(bytes)
        .map(|opened| (opened.text, opened.text_encoding))
        .map_err(|error| error.to_string())
}

/// 将实际磁盘身份与原始字节摘要编码为冻结身份；调用方回传后无需修改 B/C 请求类型。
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

/// 解码冻结身份中的真实平台身份与原始字节摘要；缺失标签或格式损坏一律判过期。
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

/// 按探测结果构造磁盘会话，复用既有编码准备与分页/常驻会话构造规则。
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
        // `prepare_utf8_source` 对 UTF-8 BOM 文件返回 `slice_from(3)` 的零拷贝视图，
        // 逻辑长度小于物理 `metadata.len()`，必须按 `logical_len()` 读取。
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

/// 磁盘准备失败时再按冻结身份/摘要复核：目标已变归为 Stale，否则才是可重试 Failed。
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

/// 把不可变快照完整编码到目标目录内的私有阶段目录，避免任何按可见路径写入的抢占窗口。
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

/// 发布完整阶段文件到目标：硬链接优先；回退时完整复制到私有临时文件后 persist_noclobber 提交。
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

/// 按已提交阶段文件解析新身份；目标回读失败时沿用阶段文件平台身份而不是误报提交失败。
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

/// 后台操作解析当前路径再校验文档身份；链接改指时无法通过原文档绑定校验。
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

/// 纯内存路径规范化：不访问磁盘，仅在缺失/未规范化输入上做绝对化与 verbatim 归一。
pub(super) fn lexical_normalize_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    };
    simplify_verbatim_path(absolute)
}

/// 由规范化路径构造注册表键占位身份；Windows 大小写折叠由 `DocumentRegistryKey` 负责。
pub(super) fn key_for_path(path: &Path) -> DocumentRegistryKey {
    let placeholder = FileIdentity {
        canonical_path: path.to_path_buf(),
        len: 0,
        modified_nanos: None,
        platform_id: None,
    };
    DocumentRegistryKey::for_file(&placeholder)
}

/// 纯内存路径比较：只做词法绝对化/verbatim 与 Windows 大小写折叠，不读文件系统。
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

/// 剥离常规驱动器与 UNC 的 `\\?\` 前缀，保持纯内存比较与现有路径身份语义一致。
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
