// @author kongweiguang

//! Sandboxed `typst::World` implementation for offline export and workspace `.typ` files.

#[path = "packages.rs"]
mod packages;
pub(crate) use packages::PackagePermission;
#[path = "world_sandbox.rs"]
mod sandbox;
pub(crate) use sandbox::is_disallowed_reparse_point;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use typst::diag::{FileError, FileResult, eco_format};
use typst::foundations::{Bytes, Datetime, Duration};
use typst::syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot};
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;
use typst::{Library, LibraryExt, World};
use typst_ide::IdeWorld;

use self::sandbox::{
    build_mode_and_main_id, civil_from_unix_days, is_safe_virtual_segments, normalize_virtual_key,
    read_bounded_regular_file, resolve_sandboxed_workspace_path_with_meta,
};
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
    /// inside `root_dir`, rejecting `..` escapes and symlinks/reparse points. Saved documents can use packages.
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
    Offline { assets: HashMap<String, Bytes> },
    Workspace { canonical_root: Option<PathBuf> },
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
    Disk(DiskStamp, PathBuf),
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
    /// Cached sandbox-validated `raw_path -> Option<FileId>` mapping so repeated keystroke compiles
    /// skip `fs::canonicalize` and segment-by-segment symlink walks for known shadow paths.
    /// Cleared on [`GmarkTypstWorld::invalidate_auxiliary_caches`].
    resolved_paths: HashMap<PathBuf, Option<FileId>>,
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
    packages: Option<packages::Packages>,
}

impl GmarkTypstWorld {
    /// Retain the old caller's offline default values, to avoid implicit exposure of network access details.
    pub(crate) fn new(source_text: &str, mode: TypstWorldMode) -> Self {
        Self::new_with_package_downloads(source_text, mode, false)
    }

    /// Only the workspace that has been saved can access the standard package directory, to avoid expanding the permissions of isolated documents.
    pub(crate) fn new_with_package_downloads(
        source_text: &str,
        mode: TypstWorldMode,
        allow_package_downloads: bool,
    ) -> Self {
        Self::new_with_package_permission(
            source_text,
            mode,
            Arc::new(std::sync::atomic::AtomicBool::new(allow_package_downloads)),
        )
    }

    /// Shared authorization tokens are used to prohibit the async compilation of downloaded licenses that have been revoked.
    pub(crate) fn new_with_package_permission(
        source_text: &str,
        mode: TypstWorldMode,
        allow_package_downloads: Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self::new_with_package_policy(
            source_text,
            mode,
            PackagePermission::Allowed(allow_package_downloads),
        )
    }

    /// Send the cancel signal to the same download gate to prevent continuing to submit new packages after the export is canceled.
    pub(crate) fn new_with_package_cancellation(
        source_text: &str,
        mode: TypstWorldMode,
        cancelled: Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self::new_with_package_policy(
            source_text,
            mode,
            PackagePermission::UntilCancelled(cancelled),
        )
    }

    /// Only the saved documents within the workspace can have their standard package locations enabled. The authorization policy is independent of the file sandbox.
    fn new_with_package_policy(
        source_text: &str,
        mode: TypstWorldMode,
        allow_package_downloads: PackagePermission,
    ) -> Self {
        let packages_enabled = match &mode {
            TypstWorldMode::WorkspaceFile {
                root_dir: Some(root),
                main_path: Some(main),
            } => fs::canonicalize(root)
                .ok()
                .zip(fs::canonicalize(main).ok())
                .is_some_and(|(root, main)| {
                    root.is_dir() && main.is_file() && main.starts_with(root)
                }),
            _ => false,
        };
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
            packages: packages_enabled.then(|| packages::Packages::system(allow_package_downloads)),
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

    /// Explicitly clears cached auxiliary files, sources, and shadow path resolutions
    /// (used by manual Recompile). In-memory shadow buffers themselves remain intact.
    pub(crate) fn invalidate_auxiliary_caches(&self) {
        self.source_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.file_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
        self.shadows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .resolved_paths
            .clear();
    }

    /// Replaces the in-memory shadow overlay for unsaved sibling `.typ` files inside the active
    /// workspace sandbox. Files outside `canonical_root`, symlinks/reparse points, and the main
    /// file itself are ignored; strictly disabled for untitled / `CurrentFileOnly` / offline worlds.
    ///
    /// Uses cached path validation and in-place content comparison so unchanged shadow files
    /// incur zero `fs::canonicalize` calls, zero `String` clones, and zero revision bumps.
    pub(crate) fn set_shadow_files(&self, shadows: &HashMap<PathBuf, String>) {
        let ResolvedMode::Workspace {
            canonical_root: Some(root),
        } = &self.mode
        else {
            let mut guard = self
                .shadows
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.files.clear();
            guard.resolved_paths.clear();
            return;
        };

        // Fast path: nothing active and nothing supplied.
        if shadows.is_empty() {
            let mut guard = self
                .shadows
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.files.is_empty() {
                return;
            }
            let removed_ids: Vec<FileId> = guard.files.keys().copied().collect();
            guard.files.clear();
            drop(guard);
            let mut file_cache = self
                .file_cache
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for id in removed_ids {
                file_cache.remove(&id);
            }
            return;
        }

        // Resolve only paths not yet present in `resolved_paths` outside the mutex.
        let uncached_paths: Vec<PathBuf> = {
            let guard = self
                .shadows
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            shadows
                .keys()
                .filter(|path| !guard.resolved_paths.contains_key(*path))
                .cloned()
                .collect()
        };
        let newly_resolved: Vec<(PathBuf, Option<FileId>)> = uncached_paths
            .into_iter()
            .map(|path| {
                let id = self
                    .virtualize_sandboxed_shadow_path(root, &path)
                    .filter(|&id| id != self.main_id);
                (path, id)
            })
            .collect();

        let mut guard = self
            .shadows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (path, id) in newly_resolved {
            guard.resolved_paths.insert(path, id);
        }

        let mut seen_ids = HashSet::with_capacity(shadows.len());
        let mut changed_ids = Vec::new();
        for (path, text) in shadows {
            let Some(Some(id)) = guard.resolved_paths.get(path).copied() else {
                continue;
            };
            seen_ids.insert(id);
            let unchanged = guard
                .files
                .get(&id)
                .is_some_and(|(_, existing)| existing.as_str() == text.as_str());
            if !unchanged {
                guard.next_rev = guard.next_rev.wrapping_add(1);
                let rev = guard.next_rev;
                guard.files.insert(id, (rev, Arc::new(text.clone())));
                changed_ids.push(id);
            }
        }

        guard.files.retain(|id, _| {
            let keep = seen_ids.contains(id);
            if !keep {
                changed_ids.push(*id);
            }
            keep
        });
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

    fn virtualize_sandboxed_shadow_path(
        &self,
        canonical_root: &Path,
        path: &Path,
    ) -> Option<FileId> {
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
        if path.exists()
            && resolve_sandboxed_workspace_path_with_meta(canonical_root, &vpath).is_err()
        {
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

    /// The package and workspace files share bounded read and timestamp caches to avoid duplicate parsing and excessive permissions.
    fn load_file_with_origin(&self, id: FileId) -> FileResult<(CacheOrigin, Bytes)> {
        if id == self.main_id {
            let guard = self
                .main_source
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            return Ok((
                CacheOrigin::Offline,
                Bytes::from_string(guard.text().to_owned()),
            ));
        }

        if let VirtualRoot::Package(spec) = id.root() {
            let Some(packages) = &self.packages else {
                return Err(FileError::Package(typst::diag::PackageError::Other(Some(
                    eco_format!("Save the document and use Workspace sandbox to load {spec}"),
                ))));
            };
            let root = packages.obtain(spec).map_err(FileError::Package)?;
            return self.load_disk_file(id, &root).map_err(|error| match error {
                FileError::NotFound(_) => FileError::Other(Some(
                    packages
                        .missing_file_message(spec, &root, id.vpath())
                        .into(),
                )),
                other => other,
            });
        }

        if let Some((rev, text)) = self.lookup_shadow(id) {
            return Ok((
                CacheOrigin::Shadow(rev),
                Bytes::from_string((*text).clone()),
            ));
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
                self.load_disk_file(id, root)
            }
        }
    }

    /// Include the verified full path in the cache identity to prevent reusing content from other root directories when the package priority changes.
    fn load_disk_file(&self, id: FileId, root: &Path) -> FileResult<(CacheOrigin, Bytes)> {
        let (path, stamp) = resolve_sandboxed_workspace_path_with_meta(root, id.vpath())?;
        let origin = CacheOrigin::Disk(stamp, path.clone());
        if let Some(cached) = self
            .file_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&id)
            && cached.origin == origin
        {
            return Ok((origin, cached.bytes.clone()));
        }
        let bytes = read_bounded_regular_file(&path)?;
        self.auxiliary_disk_reads.fetch_add(1, Ordering::Relaxed);
        self.file_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                id,
                CachedFileEntry {
                    origin: origin.clone(),
                    bytes: bytes.clone(),
                },
            );
        Ok((origin, bytes))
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
        let now_secs = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        let offset_secs = offset
            .map(|duration| duration.seconds().round() as i64)
            .unwrap_or(0);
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

#[cfg(test)]
#[path = "../tests/unit/world_shadow_cache.rs"]
mod shadow_cache_tests;
