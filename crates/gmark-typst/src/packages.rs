// @author kongweiguang

//! Typst 标准包目录解析与受限的官方包下载。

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
    is_reparse_point, is_safe_virtual_segments, read_bounded_regular_file,
    resolve_sandboxed_workspace_path_with_meta,
};

const MAX_ARCHIVE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
static DOWNLOAD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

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
        let _guard = DOWNLOAD_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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
    if !metadata.is_dir() || metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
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
        if !metadata.is_dir() || metadata.file_type().is_symlink() || is_reparse_point(&metadata) {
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
        if !meta.is_dir() || meta.file_type().is_symlink() || is_reparse_point(&meta) {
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
mod tests {
    use super::*;

    /// 清单入口应按 Typst 虚拟路径规范化，同时缺失入口时保留准确的缓存恢复提示。
    #[test]
    fn normalized_manifest_entry_is_validated_and_reported() {
        let temp = tempfile::tempdir().expect("temp");
        let cache = temp.path().join("cache");
        let package = cache.join("preview/example/1.0.0");
        fs::create_dir_all(&package).expect("package");
        let root = fs::canonicalize(&package).expect("canonical package");
        let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
        let packages = Packages {
            data: None,
            cache: Some(FsPackages::new(cache)),
            allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
        };
        let entry = typst::syntax::VirtualPath::new("lib.typ").expect("entry");
        for value in ["lib.typ", "./lib.typ", "/lib.typ", "folder/../lib.typ"] {
            fs::write(
                package.join("typst.toml"),
                format!(
                    "[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = \"{value}\"\n"
                ),
            )
            .expect("manifest");
            fs::write(package.join("lib.typ"), "source").expect("entry");
            assert!(validate_manifest(&package, &spec).is_ok(), "{value}");
            fs::remove_file(package.join("lib.typ")).expect("remove entry");
            assert!(
                packages
                    .missing_file_message(&spec, &root, &entry)
                    .contains("move the damaged version"),
                "{value}"
            );
        }
    }
    /// 路径规范化不能让包清单穿越根目录或将 Windows 宿主路径当成虚拟路径。
    #[test]
    fn manifest_entry_rejects_unsafe_paths() {
        let temp = tempfile::tempdir().expect("temp");
        let package = temp.path().join("package");
        fs::create_dir_all(&package).expect("package");
        fs::write(temp.path().join("outside.typ"), "outside").expect("outside");
        let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
        for value in [
            "../outside.typ",
            "/../../outside.typ",
            "C:/outside.typ",
            "..\\outside.typ",
            "",
        ] {
            fs::write(
                package.join("typst.toml"),
                format!(
                    "[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = {value:?}\n"
                ),
            )
            .expect("manifest");
            assert!(validate_manifest(&package, &spec).is_err(), "{value}");
        }
    }
    /// 验证关闭下载时仍能读取本机包，数据目录优先于缓存。
    #[test]
    fn local_packages_work_offline_and_data_has_priority() {
        let temp = tempfile::tempdir().expect("temp");
        let data = temp.path().join("data");
        let cache = temp.path().join("cache");
        let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
        for base in [&data, &cache] {
            fs::create_dir_all(base.join("preview/example/1.0.0")).expect("create");
        }
        let packages = Packages {
            data: Some(FsPackages::new(&data)),
            cache: Some(FsPackages::new(&cache)),
            allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
        };
        assert_eq!(
            packages.obtain(&spec).expect("local"),
            fs::canonicalize(data.join("preview/example/1.0.0")).expect("canonical")
        );
        let missing: PackageSpec = "@preview/missing:1.0.0".parse().expect("spec");
        assert!(
            packages
                .obtain(&missing)
                .expect_err("offline")
                .to_string()
                .contains("Settings > Typst")
        );
    }

    /// 导入链和资源由同一文件系统边界处理，修改包后同一会话应看到新源码。
    #[test]
    fn compiling_cached_package_and_nested_import_observes_changes() {
        use super::super::{GmarkTypstWorld, TypstWorldMode};
        use typst_layout::PagedDocument;
        let temp = tempfile::tempdir().expect("temp");
        let workspace = temp.path().join("workspace");
        let data = temp.path().join("data");
        let package = data.join("preview/example/1.0.0");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::create_dir_all(&package).expect("package");
        let main = workspace.join("main.typ");
        fs::write(&main, "").expect("main");
        fs::write(
            package.join("typst.toml"),
            "[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = \"lib.typ\"\n",
        )
        .expect("manifest");
        fs::write(
            package.join("lib.typ"),
            "#import \"nested.typ\": value\n#let result = value",
        )
        .expect("source");
        fs::write(package.join("nested.typ"), "#let value = 123").expect("nested");
        let mut world = GmarkTypstWorld::new(
            "#import \"@preview/example:1.0.0\": result\n#result",
            TypstWorldMode::WorkspaceFile {
                root_dir: Some(workspace),
                main_path: Some(main),
            },
        );
        world.packages = Some(Packages {
            data: Some(FsPackages::new(data)),
            cache: None,
            allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
        });
        assert!(typst::compile::<PagedDocument>(&world).output.is_ok());
        fs::write(package.join("nested.typ"), "#let value = 1 + false").expect("changed");
        assert!(typst::compile::<PagedDocument>(&world).output.is_err());
    }

    /// 不完整的下载不能进入共享缓存，修复后的再次安装仍可成功。
    #[test]
    fn incomplete_package_does_not_poison_cache() {
        let temp = tempfile::tempdir().expect("temp");
        let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
        let cache = FsPackages::new(temp.path());
        let result = cache.store(&spec, |directory| validate_manifest(directory, &spec));
        assert!(result.is_err());
        assert!(cache.obtain(&spec).is_none());
        cache.store(&spec, |directory| {
            fs::write(directory.join("typst.toml"), "[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = \"lib.typ\"\n").map_err(package_io)?;
            fs::write(directory.join("lib.typ"), "#let result = 42").map_err(package_io)?;
            validate_manifest(directory, &spec)
        }).expect("retry");
        assert!(cache.obtain(&spec).is_some());
    }
    /// tar 标头和扩展元数据也受限制，不能靠隐藏条目绕过总解压限额。
    #[test]
    fn decompression_limit_counts_tar_headers() {
        use std::io::Write;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&vec![0u8; 4096]).expect("gzip");
        let bytes = encoder.finish().expect("finish");
        let temp = tempfile::tempdir().expect("temp");
        assert!(unpack_with_limit(&bytes, temp.path(), 512).is_err());
    }

    /// 共享授权可在编译排队后撤销，并且不会影响现有本地包。
    #[test]
    fn revoked_permission_is_observed() {
        let allow = Arc::new(AtomicBool::new(true));
        let packages = Packages {
            data: None,
            cache: None,
            allow_download: PackagePermission::Allowed(allow.clone()),
        };
        assert!(packages.check_permission().is_ok());
        allow.store(false, Ordering::Release);
        assert!(packages.check_permission().is_err());
    }
    /// 同一个包 ID 切换包根目录时，缓存不能跨目录返回旧文件。
    #[test]
    fn disk_cache_tracks_the_resolved_root() {
        use super::super::{GmarkTypstWorld, TypstWorldMode};
        use typst::syntax::{RootedPath, VirtualPath, VirtualRoot};
        let temp = tempfile::tempdir().expect("temp");
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        for root in [&first, &second] {
            fs::create_dir(root).expect("directory");
        }
        fs::write(first.join("lib.typ"), "first").expect("first");
        fs::write(second.join("lib.typ"), "other").expect("second");
        let first = fs::canonicalize(first).expect("canonical");
        let second = fs::canonicalize(second).expect("canonical");
        let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
        let id = RootedPath::new(
            VirtualRoot::Package(spec),
            VirtualPath::new("lib.typ").expect("path"),
        )
        .intern();
        let world = GmarkTypstWorld::new("", TypstWorldMode::offline_empty());
        let (first_origin, first_bytes) = world.load_disk_file(id, &first).expect("first");
        let (second_origin, second_bytes) = world.load_disk_file(id, &second).expect("second");
        assert_ne!(first_origin, second_origin);
        assert_eq!(first_bytes.as_slice(), b"first");
        assert_eq!(second_bytes.as_slice(), b"other");
    }
    /// 缓存缺少源码时提供恢复路径，用户修复后同一会话可立即重试。
    #[test]
    fn missing_cache_entry_reports_recovery_and_retries() {
        use super::super::{GmarkTypstWorld, TypstWorldMode};
        use typst_layout::PagedDocument;
        let temp = tempfile::tempdir().expect("temp");
        let workspace = temp.path().join("workspace");
        let cache = temp.path().join("cache");
        let package = cache.join("preview/example/1.0.0");
        fs::create_dir_all(&workspace).expect("workspace");
        fs::create_dir_all(&package).expect("cache");
        let main = workspace.join("main.typ");
        fs::write(&main, "").expect("main");
        fs::write(
            package.join("typst.toml"),
            "[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = \"lib.typ\"\n",
        )
        .expect("manifest");
        let mut world = GmarkTypstWorld::new(
            "#import \"@preview/example:1.0.0\": value\n#value",
            TypstWorldMode::WorkspaceFile {
                root_dir: Some(workspace),
                main_path: Some(main),
            },
        );
        world.packages = Some(Packages {
            data: None,
            cache: Some(FsPackages::new(cache)),
            allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
        });
        let result = typst::compile::<PagedDocument>(&world);
        assert!(format!("{:?}", result.output.err()).contains("move the damaged version"));
        fs::write(package.join("lib.typ"), "#let value = 42").expect("repair");
        assert!(typst::compile::<PagedDocument>(&world).output.is_ok());
    }

    /// 解压包不得包含符号链接，避免安装包穿透临时目录。
    #[test]
    fn archive_symlinks_are_rejected() {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut builder = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_mode(0o777);
        header.set_size(0);
        header.set_link_name("outside").expect("link");
        header.set_cksum();
        builder
            .append_data(&mut header, "link", std::io::empty())
            .expect("archive");
        let bytes = builder.into_inner().expect("tar").finish().expect("gzip");
        let temp = tempfile::tempdir().expect("temp");
        assert!(unpack(&bytes, temp.path()).is_err());
    }

    /// 缓存目录的符号链接或联接不能被当作已安装包。
    #[test]
    fn linked_cache_root_is_rejected() {
        let temp = tempfile::tempdir().expect("temp");
        let target = temp.path().join("target");
        let link = temp.path().join("link");
        fs::create_dir(&target).expect("target");
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_dir(&target, &link).is_ok()
            || std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&target)
                .output()
                .is_ok_and(|output| output.status.success());
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(&target, &link).is_ok();
        if !created {
            return;
        }
        let spec: PackageSpec = "@preview/example:1.0.0".parse().expect("spec");
        assert!(checked_package_root(&link, &spec).is_err());
        assert!(prepare_cache_parent(&link, &spec).is_err());
    }

    /// 流处理中撤销授权立即停止接收，重新授权后可以重新读取。
    #[test]
    fn download_read_observes_revocation_and_retry() {
        struct RevokingReader(Arc<AtomicBool>);
        impl Read for RevokingReader {
            /// 模拟响应块到达时撤销授权，以覆盖下载中途的竞争窗口。
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                buffer[0] = 1;
                self.0.store(false, Ordering::Release);
                Ok(1)
            }
        }
        let allowed = Arc::new(AtomicBool::new(true));
        assert!(
            read_download(
                RevokingReader(allowed.clone()),
                &PackagePermission::Allowed(allowed.clone())
            )
            .is_err()
        );
        allowed.store(true, Ordering::Release);
        assert_eq!(
            read_download(
                Cursor::new(b"ok"),
                &PackagePermission::Allowed(allowed.clone())
            )
            .expect("retry"),
            b"ok"
        );
    }
    /// 导出使用反向取消标志，取消前可下载，取消后各检查点都拒绝联网。
    #[test]
    fn export_cancellation_blocks_and_interrupts_downloads() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let permission = PackagePermission::UntilCancelled(cancelled.clone());
        assert!(permission.check().is_ok());
        cancelled.store(true, Ordering::Release);
        assert!(
            permission
                .check()
                .expect_err("cancelled")
                .to_string()
                .contains("cancelled")
        );
        assert!(read_download(Cursor::new(b"data"), &permission).is_err());
        let temp = tempfile::tempdir().expect("temp");
        let main = temp.path().join("main.typ");
        fs::write(&main, "").expect("main");
        let mode = super::super::TypstWorldMode::WorkspaceFile {
            root_dir: Some(temp.path().to_owned()),
            main_path: Some(main),
        };
        let session = crate::TypstCompilerSession::new_with_package_cancellation(
            "#import \"@preview/gmark-cancellation-test-absent:0.0.0\": x",
            mode,
            cancelled,
        );
        let result = session.compile();
        assert!(result.document.is_none());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.message.contains("cancelled"))
        );
    }
    /// 本地包和缓存包的普通缺失资源应准确报告包名和路径，不能建议移走用户目录。
    #[test]
    fn missing_package_resources_do_not_imply_corrupt_cache() {
        use super::super::{GmarkTypstWorld, TypstWorldMode};
        use typst::World;
        use typst::syntax::{RootedPath, VirtualPath, VirtualRoot};
        for (namespace, is_cache) in [("local", false), ("preview", true)] {
            let temp = tempfile::tempdir().expect("temp");
            let base = temp.path().join("packages");
            let package = base.join(namespace).join("example/1.0.0");
            fs::create_dir_all(&package).expect("package");
            fs::write(
                package.join("typst.toml"),
                "[package]\nname = \"example\"\nversion = \"1.0.0\"\nentrypoint = \"lib.typ\"\n",
            )
            .expect("manifest");
            fs::write(package.join("lib.typ"), "#let example = 1").expect("entry");
            let mut world = GmarkTypstWorld::new("", TypstWorldMode::offline_empty());
            world.packages = Some(Packages {
                data: (!is_cache).then(|| FsPackages::new(&base)),
                cache: is_cache.then(|| FsPackages::new(&base)),
                allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
            });
            let spec: PackageSpec = format!("@{namespace}/example:1.0.0").parse().expect("spec");
            let id = RootedPath::new(
                VirtualRoot::Package(spec),
                VirtualPath::new("images/missing.svg").expect("path"),
            )
            .intern();
            let message = world.file(id).expect_err("missing").to_string();
            assert!(
                message.contains(&format!("@{namespace}/example:1.0.0")),
                "{message}"
            );
            assert!(message.contains("images/missing.svg"), "{message}");
            assert!(!message.contains("move"), "{message}");
            fs::remove_file(package.join("lib.typ")).expect("remove entry");
            let spec: PackageSpec = format!("@{namespace}/example:1.0.0").parse().expect("spec");
            let id = RootedPath::new(
                VirtualRoot::Package(spec),
                VirtualPath::new("lib.typ").expect("path"),
            )
            .intern();
            let message = world.file(id).expect_err("missing entry").to_string();
            assert_eq!(
                message.contains("move the damaged version"),
                is_cache,
                "{message}"
            );
            assert!(message.contains("lib.typ"), "{message}");
            fs::remove_file(package.join("typst.toml")).expect("remove manifest");
            let spec: PackageSpec = format!("@{namespace}/example:1.0.0").parse().expect("spec");
            let id = RootedPath::new(
                VirtualRoot::Package(spec),
                VirtualPath::new("typst.toml").expect("path"),
            )
            .intern();
            let message = world.file(id).expect_err("missing manifest").to_string();
            assert_eq!(
                message.contains("move the damaged version"),
                is_cache,
                "{message}"
            );
            assert!(message.contains("typst.toml"), "{message}");
        }
    }
    /// 真实网络验证隔离在临时缓存，且离线模式可以复用相同缓存。
    #[test]
    #[ignore = "requires network access to Typst Universe"]
    fn official_shadowed_download_and_offline_cache() {
        let temp = tempfile::tempdir().expect("temp");
        let spec: PackageSpec = "@preview/shadowed:0.4.0".parse().expect("spec");
        let cache = Some(FsPackages::new(temp.path()));
        let online = Packages {
            data: None,
            cache: cache.clone(),
            allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(true))),
        };
        let first = online.obtain(&spec).expect("download");
        assert!(first.join("typst.toml").is_file());
        let offline = Packages {
            data: None,
            cache,
            allow_download: PackagePermission::Allowed(Arc::new(AtomicBool::new(false))),
        };
        assert_eq!(offline.obtain(&spec).expect("offline"), first);
        let workspace = temp.path().join("workspace");
        fs::create_dir_all(&workspace).expect("workspace");
        let main = workspace.join("main.typ");
        fs::write(&main, "").expect("main");
        let source = "#import \"@preview/shadowed:0.4.0\": shadow\n#shadow(blur: 8pt)[Hello]";
        let mut world = super::super::GmarkTypstWorld::new(
            source,
            super::super::TypstWorldMode::WorkspaceFile {
                root_dir: Some(workspace),
                main_path: Some(main),
            },
        );
        world.packages = Some(offline);
        let result = typst::compile::<typst_layout::PagedDocument>(&world);
        assert!(result.output.is_ok(), "{:?}", result.output.err());
    }
}
