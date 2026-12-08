// @author kongweiguang

//! Sandboxed `typst::World` implementation for offline export and workspace `.typ` files.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read as _;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use typst::diag::{FileError, FileResult, PackageError, eco_format};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};
use typst_ide::IdeWorld;

use crate::fonts::{LayeredFonts, shared_fonts};

/// Maximum size (64 MiB) allowed when loading a workspace file into Typst.
const MAX_WORKSPACE_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Access policy for [`GmarkTypstWorld`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypstWorldMode {
    /// Offline export mode: reads ONLY the main virtual source and `virtual_assets`.
    /// Performs zero filesystem reads and never accesses the network.
    OfflineExport {
        /// Virtual path -> raw bytes (e.g. `"assets/math_0.svg"` -> SVG bytes).
        virtual_assets: HashMap<String, Vec<u8>>,
    },
    /// Workspace document mode: allows relative `#include` / `#import` / images strictly
    /// inside `root_dir`, rejecting `..` escapes, symlinks/reparse points, and network packages.
    /// When `root_dir` is `None` (untitled document), all disk reads are forbidden.
    WorkspaceFile {
        /// Canonical project root boundary. `None` disables all filesystem reads.
        root_dir: Option<PathBuf>,
        /// Optional path of the active `.typ` file inside `root_dir`.
        main_path: Option<PathBuf>,
    },
}

impl TypstWorldMode {
    /// Constructs an empty [`Self::OfflineExport`] mode with no virtual assets.
    #[must_use]
    pub fn offline_empty() -> Self {
        Self::OfflineExport {
            virtual_assets: HashMap::new(),
        }
    }

    /// Constructs an untitled [`Self::WorkspaceFile`] mode where all disk reads are forbidden.
    #[must_use]
    pub fn untitled_workspace() -> Self {
        Self::WorkspaceFile {
            root_dir: None,
            main_path: None,
        }
    }
}

enum ResolvedMode {
    Offline {
        assets: HashMap<String, Bytes>,
    },
    Workspace {
        canonical_root: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DiskStamp {
    len: u64,
    modified: Option<SystemTime>,
}

impl DiskStamp {
    fn from_metadata(meta: &fs::Metadata) -> Self {
        Self {
            len: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum CacheOrigin {
    Disk(DiskStamp),
    Shadow(u64),
    Offline,
}

#[derive(Clone)]
struct CachedSourceEntry {
    origin: CacheOrigin,
    source: Source,
}

#[derive(Clone)]
struct CachedFileEntry {
    origin: CacheOrigin,
    bytes: Bytes,
}

#[derive(Default)]
struct ShadowState {
    files: HashMap<FileId, (u64, Arc<String>)>,
    next_rev: u64,
}

/// Sandboxed Typst `World` backed by layered fonts, in-memory shadow overlays,
/// and fine-grained disk-stamp caching.
pub(crate) struct GmarkTypstWorld {
    library: LazyHash<Library>,
    fonts: LayeredFonts,
    mode: ResolvedMode,
    main_id: FileId,
    main_display_path: String,
    main_source: Mutex<Source>,
    shadows: Mutex<ShadowState>,
    source_cache: Mutex<HashMap<FileId, CachedSourceEntry>>,
    file_cache: Mutex<HashMap<FileId, CachedFileEntry>>,
    auxiliary_disk_reads: AtomicU64,
}

impl GmarkTypstWorld {
    pub(crate) fn new(source_text: &str, mode: TypstWorldMode) -> Self {
        let shared = shared_fonts();
        let (resolved_mode, main_id, main_display_path) = build_mode_and_main_id(mode);
        let fonts = match &resolved_mode {
            ResolvedMode::Workspace {
                canonical_root: Some(root),
            } => LayeredFonts::with_workspace_fonts(shared, root),
            _ => LayeredFonts::global_only(shared),
        };
        let main_source = Source::new(main_id, source_text.to_owned());

        Self {
            library: LazyHash::new(Library::default()),
            fonts,
            mode: resolved_mode,
            main_id,
            main_display_path,
            main_source: Mutex::new(main_source),
            shadows: Mutex::new(ShadowState::default()),
            source_cache: Mutex::new(HashMap::new()),
            file_cache: Mutex::new(HashMap::new()),
            auxiliary_disk_reads: AtomicU64::new(0),
        }
    }

    /// Captures an immutable snapshot of the active main source and all loaded included sources.
    pub(crate) fn snapshot(self: &Arc<Self>) -> CompiledWorldSnapshot {
        let main_source = self
            .main_source
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let sources = self
            .source_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .map(|(&id, entry)| (id, entry.source.clone()))
            .collect::<HashMap<_, _>>();
        CompiledWorldSnapshot {
            world: Arc::clone(self),
            main_id: self.main_id,
            main_vpath: self.main_id.vpath().clone(),
            main_display_path: self.main_display_path.clone(),
            main_source,
            sources,
        }
    }

    pub(crate) fn is_main_file(&self, id: FileId) -> bool {
        id == self.main_id
    }

    pub(crate) fn local_font_count(&self) -> usize {
        self.fonts.local_font_count()
    }

    pub(crate) fn auxiliary_disk_reads(&self) -> u64 {
        self.auxiliary_disk_reads.load(Ordering::Relaxed)
    }

    /// Incrementally updates the main source text while preserving auxiliary disk/shadow
    /// caches so unchanged `#include`d files and images are not needlessly re-read.
    pub(crate) fn update_main_source(&self, new_source: &str) {
        let mut guard = self
            .main_source
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.replace(new_source);
    }

    /// Explicitly clears cached auxiliary files and sources (used by manual Recompile).
    pub(crate) fn invalidate_auxiliary_caches(&self) {
        self.source_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.file_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    /// Replaces the in-memory shadow overlay for unsaved sibling `.typ` files inside the active
    /// workspace sandbox. Files outside `canonical_root`, symlinks/reparse points, and the main
    /// file itself are ignored; strictly disabled for untitled / `CurrentFileOnly` / offline worlds.
    pub(crate) fn set_shadow_files(&self, shadows: &HashMap<PathBuf, String>) {
        let ResolvedMode::Workspace {
            canonical_root: Some(root),
        } = &self.mode
        else {
            self.shadows
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .files
                .clear();
            return;
        };

        let mut next_map: HashMap<FileId, String> = HashMap::new();
        for (path, text) in shadows {
            if let Some(id) = self.virtualize_sandboxed_shadow_path(root, path)
                && id != self.main_id
            {
                next_map.insert(id, text.clone());
            }
        }

        let mut guard = self
            .shadows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut changed_ids = Vec::new();

        // Detect removed shadows.
        guard.files.retain(|id, _| {
            let keep = next_map.contains_key(id);
            if !keep {
                changed_ids.push(*id);
            }
            keep
        });

        // Detect added or modified shadows.
        for (id, new_text) in next_map {
            let unchanged = guard
                .files
                .get(&id)
                .is_some_and(|(_, existing)| existing.as_str() == new_text.as_str());
            if !unchanged {
                guard.next_rev = guard.next_rev.wrapping_add(1);
                let rev = guard.next_rev;
                guard.files.insert(id, (rev, Arc::new(new_text)));
                changed_ids.push(id);
            }
        }
        drop(guard);

        if !changed_ids.is_empty() {
            let mut file_cache = self
                .file_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for id in &changed_ids {
                file_cache.remove(id);
            }
        }
    }

    fn virtualize_sandboxed_shadow_path(&self, canonical_root: &Path, path: &Path) -> Option<FileId> {
        let vpath = if let Ok(vpath) = VirtualPath::virtualize(canonical_root, path) {
            vpath
        } else {
            let canon = fs::canonicalize(path).ok()?;
            VirtualPath::virtualize(canonical_root, &canon).ok()?
        };
        // Enforce identical segment/symlink/reparse sandbox checks for shadow paths.
        if !is_safe_virtual_segments(vpath.get_without_slash()) {
            return None;
        }
        // If the target already exists on disk, ensure no component is a symlink/reparse point.
        if path.exists() && resolve_sandboxed_workspace_path_with_meta(canonical_root, &vpath).is_err() {
            return None;
        }
        Some(RootedPath::new(VirtualRoot::Project, vpath).intern())
    }

    fn lookup_shadow(&self, id: FileId) -> Option<(u64, Arc<String>)> {
        self.shadows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .files
            .get(&id)
            .map(|(rev, text)| (*rev, Arc::clone(text)))
    }

    pub(crate) fn display_path(&self, id: FileId) -> Option<String> {
        format_relative_display_path(id, self.main_id, &self.main_display_path)
    }

    fn load_file_with_origin(&self, id: FileId) -> FileResult<(CacheOrigin, Bytes)> {
        if id == self.main_id {
            let guard = self
                .main_source
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            return Ok((CacheOrigin::Offline, Bytes::from_string(guard.text().to_owned())));
        }

        if let VirtualRoot::Package(spec) = id.root() {
            return Err(FileError::Package(PackageError::Other(Some(eco_format!(
                "external Typst package {spec} is unavailable in offline mode; network downloads are disabled"
            )))));
        }

        if let Some((rev, text)) = self.lookup_shadow(id) {
            return Ok((CacheOrigin::Shadow(rev), Bytes::from_string((*text).clone())));
        }

        match &self.mode {
            ResolvedMode::Offline { assets } => {
                let normalized = normalize_virtual_key(id.vpath().get_without_slash());
                if let Some(bytes) = assets.get(&normalized) {
                    return Ok((CacheOrigin::Offline, bytes.clone()));
                }
                Err(FileError::NotFound(PathBuf::from(
                    id.vpath().get_without_slash(),
                )))
            }
            ResolvedMode::Workspace { canonical_root } => {
                let Some(root) = canonical_root.as_deref() else {
                    return Err(FileError::Other(Some(eco_format!(
                        "filesystem reads are disabled for unsaved Typst documents"
                    ))));
                };
                let (resolved, stamp) =
                    resolve_sandboxed_workspace_path_with_meta(root, id.vpath())?;
                if let Some(cached) = self
                    .file_cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .get(&id)
                    && cached.origin == CacheOrigin::Disk(stamp)
                {
                    return Ok((CacheOrigin::Disk(stamp), cached.bytes.clone()));
                }
                let bytes = read_bounded_regular_file(&resolved)?;
                self.auxiliary_disk_reads.fetch_add(1, Ordering::Relaxed);
                self.file_cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .insert(
                        id,
                        CachedFileEntry {
                            origin: CacheOrigin::Disk(stamp),
                            bytes: bytes.clone(),
                        },
                    );
                Ok((CacheOrigin::Disk(stamp), bytes))
            }
        }
    }
}

/// Immutable per-compile world snapshot retained inside `CompiledTypstDoc`.
///
/// Guarantees that click-to-source resolution on a retained last-good document ALWAYS resolves
/// Revision N spans against Revision N's immutable `main_source` (and included sources), never
/// against Revision N+1's mutated source inside `TypstCompilerSession`.
pub(crate) struct CompiledWorldSnapshot {
    world: Arc<GmarkTypstWorld>,
    main_id: FileId,
    main_vpath: VirtualPath,
    main_display_path: String,
    main_source: Source,
    sources: HashMap<FileId, Source>,
}

impl CompiledWorldSnapshot {
    pub(crate) fn is_main_file(&self, id: FileId) -> bool {
        id == self.main_id
    }

    pub(crate) fn display_path(&self, id: FileId) -> Option<String> {
        format_relative_display_path(id, self.main_id, &self.main_display_path)
    }

    pub(crate) fn main_vpath(&self) -> &VirtualPath {
        &self.main_vpath
    }

    pub(crate) fn main_source(&self) -> &Source {
        &self.main_source
    }
}

impl World for CompiledWorldSnapshot {
    fn library(&self) -> &LazyHash<Library> {
        self.world.library()
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.world.book()
    }

    fn main(&self) -> FileId {
        self.main_id
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main_id {
            return Ok(self.main_source.clone());
        }
        self.sources
            .get(&id)
            .cloned()
            .ok_or_else(|| FileError::NotFound(PathBuf::from(id.vpath().get_without_slash())))
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        if id == self.main_id {
            return Ok(Bytes::from_string(self.main_source.text().to_owned()));
        }
        if let Some(src) = self.sources.get(&id) {
            return Ok(Bytes::from_string(src.text().to_owned()));
        }
        Err(FileError::NotFound(PathBuf::from(
            id.vpath().get_without_slash(),
        )))
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.world.font(index)
    }

    fn today(&self, offset: Option<Duration>) -> Option<Datetime> {
        self.world.today(offset)
    }
}

impl IdeWorld for CompiledWorldSnapshot {
    fn upcast(&self) -> &dyn World {
        self
    }

    fn files(&self) -> Vec<FileId> {
        let mut files = Vec::with_capacity(self.sources.len() + 1);
        files.push(self.main_id);
        for &id in self.sources.keys() {
            if id != self.main_id {
                files.push(id);
            }
        }
        files
    }
}

fn format_relative_display_path(
    id: FileId,
    main_id: FileId,
    main_display_path: &str,
) -> Option<String> {
    if id == main_id {
        return Some(main_display_path.to_owned());
    }
    match id.root() {
        VirtualRoot::Project => Some(id.vpath().get_without_slash().to_owned()),
        VirtualRoot::Package(spec) => Some(format!("{spec}{}", id.vpath().get_with_slash())),
    }
}

impl World for GmarkTypstWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.fonts.book()
    }

    fn main(&self) -> FileId {
        self.main_id
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        if id == self.main_id {
            return Ok(self
                .main_source
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone());
        }

        if let Some((rev, text)) = self.lookup_shadow(id) {
            let mut cache = self
                .source_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let target_origin = CacheOrigin::Shadow(rev);
            if let Some(entry) = cache.get_mut(&id) {
                if entry.origin == target_origin {
                    return Ok(entry.source.clone());
                }
                entry.source.replace(text.as_str());
                entry.origin = target_origin;
                return Ok(entry.source.clone());
            }
            let src = Source::new(id, (*text).clone());
            cache.insert(
                id,
                CachedSourceEntry {
                    origin: target_origin,
                    source: src.clone(),
                },
            );
            return Ok(src);
        }

        let (origin, bytes) = match self.load_file_with_origin(id) {
            Ok(pair) => pair,
            Err(err) => {
                self.source_cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&id);
                return Err(err);
            }
        };

        let mut cache = self
            .source_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = cache.get_mut(&id) {
            if entry.origin == origin {
                return Ok(entry.source.clone());
            }
            let text = std::str::from_utf8(bytes.as_slice()).map_err(|_| FileError::InvalidUtf8)?;
            entry.source.replace(text);
            entry.origin = origin;
            return Ok(entry.source.clone());
        }

        let text = std::str::from_utf8(bytes.as_slice()).map_err(|_| FileError::InvalidUtf8)?;
        let src = Source::new(id, text.to_owned());
        cache.insert(
            id,
            CachedSourceEntry {
                origin,
                source: src.clone(),
            },
        );
        Ok(src)
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        match self.load_file_with_origin(id) {
            Ok((_, bytes)) => Ok(bytes),
            Err(err) => {
                self.file_cache
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&id);
                Err(err)
            }
        }
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.font(index)
    }

    fn today(&self, offset: Option<Duration>) -> Option<Datetime> {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs() as i64;
        let offset_secs = offset.map(|duration| duration.seconds().round() as i64).unwrap_or(0);
        let adjusted = now_secs.saturating_add(offset_secs);
        let days = adjusted.div_euclid(86_400);
        let (year, month, day) = civil_from_unix_days(days);
        Datetime::from_ymd(year, month, day)
    }
}

impl IdeWorld for GmarkTypstWorld {
    fn upcast(&self) -> &dyn World {
        self
    }

    fn files(&self) -> Vec<FileId> {
        let mut files = vec![self.main_id];
        let cached = self
            .source_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for &id in cached.keys() {
            if id != self.main_id {
                files.push(id);
            }
        }
        files
    }
}

fn build_mode_and_main_id(mode: TypstWorldMode) -> (ResolvedMode, FileId, String) {
    match mode {
        TypstWorldMode::OfflineExport { virtual_assets } => {
            let assets = virtual_assets
                .into_iter()
                .map(|(key, value)| (normalize_virtual_key(&key), Bytes::new(value)))
                .collect::<HashMap<_, _>>();
            let main_id = default_main_file_id();
            (ResolvedMode::Offline { assets }, main_id, "main.typ".to_owned())
        }
        TypstWorldMode::WorkspaceFile {
            root_dir,
            main_path,
        } => {
            let canonical_root = root_dir.as_deref().and_then(canonicalize_existing_dir);
            let (main_id, display) = match (canonical_root.as_deref(), main_path.as_deref()) {
                (Some(root), Some(path)) => {
                    let vpath = virtualize_main_path(root, path);
                    let display = vpath.get_without_slash().to_owned();
                    let id = RootedPath::new(VirtualRoot::Project, vpath).intern();
                    (id, display)
                }
                (_, Some(path)) => {
                    let display = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("main.typ")
                        .to_owned();
                    (default_main_file_id(), display)
                }
                _ => (default_main_file_id(), "untitled.typ".to_owned()),
            };
            (ResolvedMode::Workspace { canonical_root }, main_id, display)
        }
    }
}

fn default_main_file_id() -> FileId {
    match VirtualPath::new("main.typ") {
        Ok(vpath) => RootedPath::new(VirtualRoot::Project, vpath).intern(),
        Err(_) => Source::detached("").id(),
    }
}

fn canonicalize_existing_dir(path: &Path) -> Option<PathBuf> {
    let canonical = fs::canonicalize(path).ok()?;
    canonical.is_dir().then_some(canonical)
}

fn virtualize_main_path(canonical_root: &Path, main_path: &Path) -> VirtualPath {
    if let Ok(vpath) = VirtualPath::virtualize(canonical_root, main_path) {
        return vpath;
    }
    if let Ok(canonical_main) = fs::canonicalize(main_path)
        && let Ok(vpath) = VirtualPath::virtualize(canonical_root, &canonical_main)
    {
        return vpath;
    }
    main_path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| VirtualPath::new(name).ok())
        .unwrap_or_else(|| {
            VirtualPath::new("main.typ").unwrap_or_else(|_| Source::detached("").id().vpath().clone())
        })
}

fn normalize_virtual_key(raw: &str) -> String {
    raw.replace('\\', "/")
        .trim_start_matches('/')
        .to_owned()
}

fn is_safe_virtual_segments(relative: &str) -> bool {
    if relative.is_empty() {
        return false;
    }
    let mut has_segment = false;
    for raw_segment in relative.split('/') {
        if raw_segment.is_empty()
            || raw_segment == "."
            || raw_segment == ".."
            || raw_segment.contains('\\')
            || raw_segment.contains('\0')
            || raw_segment.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            return false;
        }
        let mut components = Path::new(raw_segment).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(_)), None) => has_segment = true,
            _ => return false,
        }
    }
    has_segment
}

fn resolve_sandboxed_workspace_path_with_meta(
    canonical_root: &Path,
    vpath: &VirtualPath,
) -> FileResult<(PathBuf, DiskStamp)> {
    let relative = vpath.get_without_slash();
    if relative.is_empty() {
        return Err(FileError::IsDirectory);
    }

    let mut segments = Vec::new();
    for raw_segment in relative.split('/') {
        if raw_segment.is_empty()
            || raw_segment == "."
            || raw_segment == ".."
            || raw_segment.contains('\\')
            || raw_segment.contains('\0')
            || raw_segment.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            return Err(FileError::AccessDenied);
        }
        let mut components = Path::new(raw_segment).components();
        match (components.next(), components.next()) {
            (Some(Component::Normal(part)), None) => segments.push(part),
            _ => return Err(FileError::AccessDenied),
        }
    }

    if segments.is_empty() {
        return Err(FileError::IsDirectory);
    }

    // Verify realized path via Typst's own path sanitizer as an additional layer.
    let _ = vpath.realize(canonical_root)?;

    let mut current = canonical_root.to_path_buf();
    let mut final_stamp = None;
    for (index, segment) in segments.iter().enumerate() {
        current.push(segment);
        let metadata =
            fs::symlink_metadata(&current).map_err(|err| FileError::from_io(err, &current))?;
        if metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
            return Err(FileError::AccessDenied);
        }
        let is_last = index + 1 == segments.len();
        if is_last {
            if metadata.file_type().is_dir() {
                return Err(FileError::IsDirectory);
            }
            if !metadata.file_type().is_file() {
                return Err(FileError::AccessDenied);
            }
            final_stamp = Some(DiskStamp::from_metadata(&metadata));
        } else if !metadata.file_type().is_dir() {
            return Err(FileError::AccessDenied);
        }
    }

    let canonical_target =
        fs::canonicalize(&current).map_err(|err| FileError::from_io(err, &current))?;
    if !canonical_target.starts_with(canonical_root) {
        return Err(FileError::AccessDenied);
    }
    let stamp = match final_stamp {
        Some(stamp) => stamp,
        None => return Err(FileError::AccessDenied),
    };
    Ok((canonical_target, stamp))
}

fn read_bounded_regular_file(path: &Path) -> FileResult<Bytes> {
    let metadata = fs::symlink_metadata(path).map_err(|err| FileError::from_io(err, path))?;
    if metadata.file_type().is_symlink()
        || is_reparse_point(&metadata)
        || !metadata.file_type().is_file()
    {
        return Err(FileError::AccessDenied);
    }
    if metadata.len() > MAX_WORKSPACE_FILE_BYTES {
        return Err(FileError::Other(Some(eco_format!(
            "file exceeds maximum allowed size ({MAX_WORKSPACE_FILE_BYTES} bytes)"
        ))));
    }
    let file = File::open(path).map_err(|err| FileError::from_io(err, path))?;
    let mut bytes = Vec::new();
    let limit = MAX_WORKSPACE_FILE_BYTES.saturating_add(1);
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|err| FileError::from_io(err, path))?;
    if bytes.len() as u64 > MAX_WORKSPACE_FILE_BYTES {
        return Err(FileError::Other(Some(eco_format!(
            "file exceeds maximum allowed size ({MAX_WORKSPACE_FILE_BYTES} bytes)"
        ))));
    }
    Ok(Bytes::new(bytes))
}

fn is_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

/// Converts days since 1970-01-01 to Gregorian `(year, month, day)` using Howard Hinnant's algorithm.
fn civil_from_unix_days(days_since_epoch: i64) -> (i32, u8, u8) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    (year as i32, month as u8, day as u8)
}
