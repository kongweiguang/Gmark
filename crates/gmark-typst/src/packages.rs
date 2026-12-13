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
    is_reparse_point, read_bounded_regular_file, resolve_sandboxed_workspace_path_with_meta,
};

const MAX_ARCHIVE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_UNPACKED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 4096;
static DOWNLOAD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

pub(super) struct Packages {
    data: Option<FsPackages>,
    cache: Option<FsPackages>,
    allow_download: Arc<AtomicBool>,
}

impl Packages {
    /// 使用与 Typst CLI 一致的目录，以便复用已有包和缓存。
    pub(super) fn system(allow_download: Arc<AtomicBool>) -> Self {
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
        if !self.allow_download.load(Ordering::Acquire) {
            return Err(PackageError::Other(Some(eco_format!(
                "Enable Settings > Typst > Download missing packages (offline: {spec})"
            ))));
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
        let bytes = download(spec)?;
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

    /// 排队、下载与发布之间再次检查，撤销设置后不提交新的下载结果。
    fn check_permission(&self) -> PackageResult<()> {
        if self.allow_download.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(PackageError::Other(Some(eco_format!(
                "Package downloads disabled in Settings > Typst"
            ))))
        }
    }
    /// 相同名称优先使用手工安装包，缓存不会覆盖用户维护的数据目录。
    fn find_local(&self, spec: &PackageSpec) -> PackageResult<Option<PathBuf>> {
        for (packages, is_cache) in [(&self.data, false), (&self.cache, true)] {
            let Some(packages) = packages else {
                continue;
            };
            let Some(root) = checked_package_root(packages.path(), spec)? else {
                continue;
            };
            if is_cache && let Err(error) = validate_manifest(&root, spec) {
                return Err(PackageError::Other(Some(eco_format!(
                    "Invalid cache at {}; move this version directory and recompile: {error}",
                    root.display()
                ))));
            }
            return Ok(Some(root));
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
/// 安装前验证清单及入口，拒绝残缺包进入永久缓存。
fn validate_manifest(directory: &Path, spec: &PackageSpec) -> PackageResult<()> {
    let canonical_directory = fs::canonicalize(directory).map_err(archive_error)?;
    let directory = canonical_directory.as_path();
    let manifest_path = typst::syntax::VirtualPath::new("typst.toml").map_err(archive_error)?;
    let (manifest_path, _) = resolve_sandboxed_workspace_path_with_meta(directory, &manifest_path)
        .map_err(archive_error)?;
    let content = read_bounded_regular_file(&manifest_path).map_err(archive_error)?;
    let content = std::str::from_utf8(content.as_slice()).map_err(archive_error)?;
    let manifest: PackageManifest = toml::from_str(content).map_err(archive_error)?;
    if manifest.package.name != spec.name || manifest.package.version != spec.version {
        return Err(PackageError::MalformedArchive(Some(eco_format!(
            "package manifest does not match {spec}"
        ))));
    }
    let entry = Path::new(manifest.package.entrypoint.as_str());
    if entry
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
        || entry.to_string_lossy().contains(['\\', ':'])
    {
        return Err(PackageError::MalformedArchive(Some(eco_format!(
            "invalid or missing package entrypoint"
        ))));
    }
    let virtual_entry = typst::syntax::VirtualPath::new(manifest.package.entrypoint.as_str())
        .map_err(archive_error)?;
    resolve_sandboxed_workspace_path_with_meta(directory, &virtual_entry).map_err(archive_error)?;
    Ok(())
}
/// 控制连接、总耗时与传输大小，避免坏网络长时间占用预览工作线程。
fn download(spec: &PackageSpec) -> PackageResult<Vec<u8>> {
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
    let mut bytes = Vec::new();
    response
        .take(MAX_ARCHIVE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(network_error)?;
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(PackageError::NetworkFailed(Some(eco_format!(
            "package archive exceeds size limit"
        ))));
    }
    Ok(bytes)
}

/// 限制解压总量和条目数，并拒绝链接及异常路径后才发布临时包目录。
fn unpack(bytes: &[u8], directory: &Path) -> PackageResult<()> {
    unpack_with_limit(bytes, directory, MAX_UNPACKED_BYTES)
}

/// 包含 tar 扩展头在内的全部解压数据共享总限额。
fn unpack_with_limit(bytes: &[u8], directory: &Path, limit: u64) -> PackageResult<()> {
    let decoder = GzDecoder::new(Cursor::new(bytes)).take(limit.saturating_add(1));
    let mut archive = tar::Archive::new(decoder);
    let mut total = 0u64;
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
        total = total.checked_add(entry.size()).ok_or_else(|| {
            PackageError::MalformedArchive(Some(eco_format!("archive size overflow")))
        })?;
        if total > limit || entry.size() > super::MAX_WORKSPACE_FILE_BYTES {
            return Err(PackageError::MalformedArchive(Some(eco_format!(
                "package exceeds extraction size limit"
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
    let mut tail = [0u8; 8192];
    let mut decoder = archive.into_inner();
    let mut trailing = 0u64;
    loop {
        let read = decoder.read(&mut tail).map_err(archive_error)?;
        if read == 0 {
            break;
        }
        trailing = trailing.saturating_add(read as u64);
        if trailing > limit {
            return Err(PackageError::MalformedArchive(Some(eco_format!(
                "archive trailer exceeds size limit"
            ))));
        }
    }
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
            allow_download: Arc::new(AtomicBool::new(false)),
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
            allow_download: Arc::new(AtomicBool::new(false)),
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
            allow_download: allow.clone(),
        };
        assert!(packages.check_permission().is_ok());
        allow.store(false, Ordering::Release);
        assert!(packages.check_permission().is_err());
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
            allow_download: Arc::new(AtomicBool::new(true)),
        };
        let first = online.obtain(&spec).expect("download");
        assert!(first.join("typst.toml").is_file());
        let offline = Packages {
            data: None,
            cache,
            allow_download: Arc::new(AtomicBool::new(false)),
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
