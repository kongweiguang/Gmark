// @author kongweiguang

//! Typst 标准包目录解析与受限的官方包下载。

use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use flate2::read::GzDecoder;
use typst::diag::{PackageError, PackageResult, eco_format};
use typst::syntax::package::{PackageManifest, PackageSpec};
use typst_kit::packages::FsPackages;

use super::sandbox::{
    is_disallowed_reparse_point, is_safe_virtual_segments, read_bounded_regular_file,
    resolve_sandboxed_workspace_path_with_meta,
};

const MAX_ARCHIVE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;

type PackageKey = (String, String, String);

struct PackageLockEntry {
    lock: Arc<Mutex<()>>,
    waiters: usize,
}

/// Self-pruning per-package singleflight lock table so concurrent downloads of distinct
/// `@preview` packages never block one another, while duplicate requests for the same
/// package serialize cleanly and leave zero idle entries in memory.
#[derive(Default)]
struct PackageLockTable {
    entries: Mutex<HashMap<PackageKey, PackageLockEntry>>,
}

impl PackageLockTable {
    fn acquire(&self, key: PackageKey) -> Arc<Mutex<()>> {
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let entry = map.entry(key).or_insert_with(|| PackageLockEntry {
            lock: Arc::new(Mutex::new(())),
            waiters: 0,
        });
        entry.waiters = entry.waiters.saturating_add(1);
        Arc::clone(&entry.lock)
    }

    fn release(&self, key: &PackageKey) {
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(entry) = map.get_mut(key) {
            entry.waiters = entry.waiters.saturating_sub(1);
            if entry.waiters == 0 {
                map.remove(key);
            }
        }
    }

    fn with_lock<T>(&self, spec: &PackageSpec, f: impl FnOnce() -> T) -> T {
        let key = (
            spec.namespace.to_string(),
            spec.name.to_string(),
            spec.version.to_string(),
        );
        let lock = self.acquire(key.clone());
        let _cleanup = PackageLockCleanup { table: self, key };
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        f()
    }

    #[cfg(test)]
    fn active_entry_count(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

/// Decrements the waiter count and removes idle entries on normal return or panic unwind
/// (declared before `_guard` so the mutex unlocks first).
struct PackageLockCleanup<'a> {
    table: &'a PackageLockTable,
    key: PackageKey,
}

impl Drop for PackageLockCleanup<'_> {
    fn drop(&mut self) {
        self.table.release(&self.key);
    }
}

fn with_package_lock<T>(spec: &PackageSpec, f: impl FnOnce() -> T) -> T {
    static PACKAGE_LOCKS: OnceLock<PackageLockTable> = OnceLock::new();
    PACKAGE_LOCKS
        .get_or_init(PackageLockTable::default)
        .with_lock(spec, f)
}

/// 预览使用允许标志，导出使用取消标志；两者共享相同下载检查路径。
pub(crate) enum PackagePermission {
    Allowed(Arc<AtomicBool>),
    UntilCancelled(Arc<AtomicBool>),
}

impl PackagePermission {
    /// 在每个下载阶段读取当前状态，使取消和授权撤回都及时生效。
    fn check(&self) -> PackageResult<()> {
        match self {
            Self::Allowed(value) if !value.load(Ordering::Acquire) => {
                Err(PackageError::Other(Some(eco_format!(
                    "Package downloads disabled in Settings > Typst"
                ))))
            }
            Self::UntilCancelled(value) if value.load(Ordering::Acquire) => Err(
                PackageError::Other(Some(eco_format!("Package download cancelled"))),
            ),
            _ => Ok(()),
        }
    }
}
pub(super) struct Packages {
    data: Option<FsPackages>,
    cache: Option<FsPackages>,
    allow_download: PackagePermission,
}

impl Packages {
    /// 使用与 Typst CLI 一致的目录，以便复用已有包和缓存。
    pub(super) fn system(allow_download: PackagePermission) -> Self {
        Self {
            data: FsPackages::system_data(),
            cache: FsPackages::system_cache(),
            allow_download,
        }
    }

    /// 本地包优先；仅显式授权时下载官方 preview 包，失败不写入最终目录。
    pub(super) fn obtain(&self, spec: &PackageSpec) -> PackageResult<PathBuf> {
        if let Some(path) = self.find_local(spec)? {
            return Ok(path);
        }
        if spec.namespace != "preview" {
            return Err(PackageError::NotFound(spec.clone()));
        }
        if let Err(error) = self.allow_download.check() {
            return match &self.allow_download {
                PackagePermission::Allowed(_) => Err(PackageError::Other(Some(eco_format!(
                    "Enable Settings > Typst > Download missing packages (offline: {spec})"
                )))),
                PackagePermission::UntilCancelled(_) => Err(error),
            };
        }
        let cache = self.cache.as_ref().ok_or_else(|| {
            PackageError::Other(Some(eco_format!(
                "Typst package cache directory is unavailable"
            )))
        })?;
        with_package_lock(spec, || {
            if let Some(path) = self.find_local(spec)? {
                return Ok(path);
            }
            self.check_permission()?;
            prepare_cache_parent(cache.path(), spec)?;
            let bytes = download(spec, &self.allow_download)?;
            cache.store(spec, |directory| {
                unpack(&bytes, directory)?;
                validate_manifest(directory, spec)?;
                self.check_permission()
            })?;
            self.find_local(spec)?.ok_or_else(|| {
                PackageError::Other(Some(eco_format!(
                    "downloaded package {spec} is unavailable in the cache"
                )))
            })
        })
    }

    /// 仅在缓存清单或声明的入口缺失时给出移走缓存的恢复建议，普通资源和手工包只报告实际缺失。
    pub(super) fn missing_file_message(
        &self,
        spec: &PackageSpec,
        root: &Path,
        path: &typst::syntax::VirtualPath,
    ) -> String {
        let relative = path.get_without_slash();
        let is_data = self
            .data
            .as_ref()
            .and_then(|base| checked_package_root(base.path(), spec).ok().flatten())
            .is_some_and(|candidate| candidate == root);
        let is_cache = !is_data
            && self
                .cache
                .as_ref()
                .and_then(|base| checked_package_root(base.path(), spec).ok().flatten())
                .is_some_and(|candidate| candidate == root);
        let is_manifest = relative == "typst.toml";
        let is_entry = is_cache
            && !is_manifest
            && manifest_entry(root, spec).is_ok_and(|entry| entry.get_without_slash() == relative);
        if is_cache && (is_manifest || is_entry) {
            format!(
                "Package {spec} missing {relative}; move the damaged version at {} and recompile",
                root.display()
            )
        } else {
            format!("Package {spec} file not found: {relative}")
        }
    }
    /// 排队、下载与发布之间再次检查，撤销设置后不提交新的下载结果。
    fn check_permission(&self) -> PackageResult<()> {
        self.allow_download.check()
    }
    /// 相同名称优先使用手工安装包，缓存不会覆盖用户维护的数据目录。
    fn find_local(&self, spec: &PackageSpec) -> PackageResult<Option<PathBuf>> {
        for packages in [&self.data, &self.cache].into_iter().flatten() {
            if let Some(root) = checked_package_root(packages.path(), spec)? {
                return Ok(Some(root));
            }
        }
        Ok(None)
    }
}

/// 所有路径都由经过校验的单段组件组成，防止手工构造的包名穿越目录。
fn package_parent(base: &Path, spec: &PackageSpec) -> PackageResult<PathBuf> {
    for value in [spec.namespace.as_str(), spec.name.as_str()] {
        let mut components = Path::new(value).components();
        if value.is_empty()
            || value.contains(['/', '\\', ':'])
            || !matches!(
                (components.next(), components.next()),
                (Some(Component::Normal(_)), None)
            )
        {
            return Err(PackageError::Other(Some(eco_format!(
                "invalid package path"
            ))));
        }
    }
    Ok(base.join(spec.namespace.as_str()).join(spec.name.as_str()))
}

/// 逐层确认目录后再创建子目录，避免跟随已存在的链接写入缓存边界以外。
fn prepare_cache_parent(base: &Path, spec: &PackageSpec) -> PackageResult<()> {
    package_parent(base, spec)?;
    fs::create_dir_all(base).map_err(package_io)?;
    let metadata = fs::symlink_metadata(base).map_err(package_io)?;
    if !metadata.is_dir() || is_disallowed_reparse_point(base, &metadata) {
        return Err(PackageError::Other(Some(eco_format!(
            "unsafe package cache directory"
        ))));
    }
    let mut path = base.to_owned();
    for component in [spec.namespace.as_str(), spec.name.as_str()] {
        path.push(component);
        match fs::create_dir(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(package_io(error)),
        }
        let metadata = fs::symlink_metadata(&path).map_err(package_io)?;
        if !metadata.is_dir() || is_disallowed_reparse_point(&path, &metadata) {
            return Err(PackageError::Other(Some(eco_format!(
                "unsafe package directory: {}",
                path.display()
            ))));
        }
    }
    Ok(())
}
/// 不跟随重解析点检查每级目录，避免 exists 在校验前越过包边界。
fn checked_package_root(base: &Path, spec: &PackageSpec) -> PackageResult<Option<PathBuf>> {
    let parent = package_parent(base, spec)?;
    let paths = [
        base.to_owned(),
        base.join(spec.namespace.as_str()),
        parent.clone(),
        parent.join(spec.version.to_string()),
    ];
    for path in &paths {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(package_io(error)),
        };
        if !meta.is_dir() || is_disallowed_reparse_point(path, &meta) {
            return Err(PackageError::Other(Some(eco_format!(
                "unsafe package directory: {}",
                path.display()
            ))));
        }
    }
    fs::canonicalize(&paths[3]).map(Some).map_err(package_io)
}
/// 统一按 Typst 虚拟路径解析入口，避免安装校验和缓存恢复提示产生分歧。
fn manifest_entry(root: &Path, spec: &PackageSpec) -> PackageResult<typst::syntax::VirtualPath> {
    let path = typst::syntax::VirtualPath::new("typst.toml").map_err(archive_error)?;
    let (path, _) =
        resolve_sandboxed_workspace_path_with_meta(root, &path).map_err(archive_error)?;
    let content = read_bounded_regular_file(&path).map_err(archive_error)?;
    let content = std::str::from_utf8(content.as_slice()).map_err(archive_error)?;
    let manifest: PackageManifest = toml::from_str(content).map_err(archive_error)?;
    if manifest.package.name != spec.name || manifest.package.version != spec.version {
        return Err(PackageError::MalformedArchive(Some(eco_format!(
            "package manifest does not match {spec}"
        ))));
    }
    let raw = manifest.package.entrypoint.as_str();
    if raw.contains(['\\', ':']) {
        return Err(archive_error("invalid package entrypoint"));
    }
    let entry = typst::syntax::VirtualPath::new(raw).map_err(archive_error)?;
    if !is_safe_virtual_segments(entry.get_without_slash()) {
        return Err(archive_error("invalid package entrypoint"));
    }
    entry.realize(root).map_err(archive_error)?;
    Ok(entry)
}
/// 安装前验证清单及入口，拒绝残缺包进入永久缓存。
fn validate_manifest(directory: &Path, spec: &PackageSpec) -> PackageResult<()> {
    let canonical_directory = fs::canonicalize(directory).map_err(archive_error)?;
    let directory = canonical_directory.as_path();
    let entry = manifest_entry(directory, spec)?;
    resolve_sandboxed_workspace_path_with_meta(directory, &entry).map_err(archive_error)?;
    Ok(())
}
/// 控制连接、总耗时与传输大小，避免坏网络长时间占用预览工作线程。
fn download(spec: &PackageSpec, allowed: &PackagePermission) -> PackageResult<Vec<u8>> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(network_error)?;
    let url = format!(
        "https://packages.typst.org/preview/{}-{}.tar.gz",
        spec.name, spec.version
    );
    allowed.check()?;
    let response = client.get(url).send().map_err(network_error)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(PackageError::NotFound(spec.clone()));
    }
    if !response.status().is_success() {
        return Err(PackageError::NetworkFailed(Some(eco_format!(
            "server returned {}",
            response.status()
        ))));
    }
    if response
        .content_length()
        .is_some_and(|size| size > MAX_ARCHIVE_BYTES)
    {
        return Err(PackageError::NetworkFailed(Some(eco_format!(
            "package archive exceeds size limit"
        ))));
    }
    read_download(response, allowed)
}

/// 读取数据时观察撤销令牌，避免继续接收不再允许的下载。
fn read_download(mut response: impl Read, allowed: &PackagePermission) -> PackageResult<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 16384];
    loop {
        allowed.check()?;
        let count = response.read(&mut buffer).map_err(network_error)?;
        allowed.check()?;
        if count == 0 {
            return Ok(bytes);
        }
        if bytes.len().saturating_add(count) as u64 > MAX_ARCHIVE_BYTES {
            return Err(PackageError::NetworkFailed(Some(eco_format!(
                "package archive exceeds size limit"
            ))));
        }
        bytes.extend_from_slice(&buffer[..count]);
    }
}

/// 限制解压总量和条目数，并拒绝链接及异常路径后才发布临时包目录。
fn unpack(bytes: &[u8], directory: &Path) -> PackageResult<()> {
    unpack_with_limit(bytes, directory, MAX_UNPACKED_BYTES)
}

/// 包含 tar 扩展头在内的全部解压数据共享总限额。
fn unpack_with_limit(bytes: &[u8], directory: &Path, limit: u64) -> PackageResult<()> {
    let decoder = GzDecoder::new(Cursor::new(bytes)).take(limit.saturating_add(1));
    let mut archive = tar::Archive::new(decoder);
    let entries = archive.entries().map_err(archive_error)?;
    for (index, entry) in entries.enumerate() {
        if index >= MAX_ENTRIES {
            return Err(PackageError::MalformedArchive(Some(eco_format!(
                "too many archive entries"
            ))));
        }
        let mut entry = entry.map_err(archive_error)?;
        let kind = entry.header().entry_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err(PackageError::MalformedArchive(Some(eco_format!(
                "archive links and special files are not allowed"
            ))));
        }
        if entry.size() > super::MAX_WORKSPACE_FILE_BYTES {
            return Err(PackageError::MalformedArchive(Some(eco_format!(
                "package file exceeds size limit"
            ))));
        }
        let path = entry.path().map_err(archive_error)?;
        if path == Path::new(".") && kind.is_dir() {
            continue;
        }
        if path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
            || path.to_string_lossy().contains(['\\', ':'])
        {
            return Err(PackageError::MalformedArchive(Some(eco_format!(
                "unsafe archive path"
            ))));
        }
        if !entry.unpack_in(directory).map_err(archive_error)? {
            return Err(PackageError::MalformedArchive(Some(eco_format!(
                "unsafe archive path"
            ))));
        }
    }
    let mut decoder = archive.into_inner();
    std::io::copy(&mut decoder, &mut std::io::sink()).map_err(archive_error)?;
    if decoder.limit() == 0 {
        return Err(PackageError::MalformedArchive(Some(eco_format!(
            "package exceeds extraction size limit"
        ))));
    }
    Ok(())
}

/// 保留底层原因，方便用户修正磁盘或缓存权限。
fn package_io(error: impl std::fmt::Display) -> PackageError {
    PackageError::Other(Some(eco_format!("package cache: {error}")))
}
/// 网络错误与离线设置区分，便于用户恢复后重新编译。
fn network_error(error: impl std::fmt::Display) -> PackageError {
    PackageError::NetworkFailed(Some(eco_format!("{error}")))
}
/// 归档错误不暴露为成功缓存，重试时可以重新获取。
fn archive_error(error: impl std::fmt::Display) -> PackageError {
    PackageError::MalformedArchive(Some(eco_format!("{error}")))
}

#[cfg(test)]
#[path = "../tests/unit/packages.rs"]
mod tests;
