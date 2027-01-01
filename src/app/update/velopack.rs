// @author kongweiguang

//! Velopack adapter fed only by Gmark's already verified update artifact.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use velopack::sources::UpdateSource;
use velopack::{UpdateInfo, UpdateManager, VelopackAsset, VelopackAssetFeed};

use gmark_updater::transport::{ArtifactFormat, UpdateRelease};

const VELOPACK_PACKAGE_ID: &str = "GMark";

#[derive(Clone)]
struct VerifiedPackageSource {
    artifact_path: PathBuf,
    asset: VelopackAsset,
}

/// Describes a package already imported into Velopack; keeping only immutable metadata lets the
/// UI wait for quit approval without retaining a live download operation or starting a second copy.
#[derive(Clone)]
pub(super) struct StagedInstall {
    pub(super) release: UpdateRelease,
    pub(super) artifact_path: PathBuf,
    asset: VelopackAsset,
}

impl UpdateSource for VerifiedPackageSource {
    /// Return a single asset feed constructed from the signed V2 manifest, to prevent Velopack from trusting another unsigned remote index again.
    fn get_release_feed(
        &self,
        _channel: &str,
        _app: &velopack::bundle::Manifest,
        _staged_user_id: &str,
    ) -> Result<VelopackAssetFeed, velopack::Error> {
        Ok(VelopackAssetFeed {
            Assets: vec![self.asset.clone()],
        })
    }

    /// Only those files that have completed the Ed25519, size, and SHA-256 validation processes
    /// will be handed over to Velopack. After that, Velopack will perform another validation using
    /// the same SHA-256 and size criteria before proceeding with the installation in the cache.
    fn download_release_entry(
        &self,
        _asset: &VelopackAsset,
        local_file: &Path,
        progress_sender: Option<Sender<i16>>,
    ) -> Result<(), velopack::Error> {
        if let Some(sender) = &progress_sender {
            let _ = sender.send(10);
        }
        std::fs::copy(&self.artifact_path, local_file)?;
        if let Some(sender) = &progress_sender {
            let _ = sender.send(100);
        }
        Ok(())
    }
}

/// Only Velopack displays the self-installation option when it can locate the managed installation
/// layout from the current executable file. This ensures that DEB, source-based builds, and old
/// Inno direct installations do not fail after clicking on the option.
pub(super) fn is_managed_install() -> bool {
    UpdateManager::new(velopack::sources::NoneSource {}, None, None)
        .is_ok_and(|manager| manager.get_app_id() == VELOPACK_PACKAGE_ID)
}

/// Builds the single Velopack asset from Gmark's already verified release metadata.
fn build_asset(release: &UpdateRelease, artifact_path: &Path) -> Result<VelopackAsset, String> {
    validate_platform_package(release.artifact_format)?;
    validate_verified_file(artifact_path)?;
    let filename = package_filename(&release.artifact_url)?;

    Ok(VelopackAsset {
        PackageId: VELOPACK_PACKAGE_ID.to_owned(),
        Version: release.version.clone(),
        Type: "Full".to_owned(),
        FileName: filename,
        SHA1: String::new(),
        SHA256: release.artifact_sha256.clone(),
        Size: release.artifact_size,
        NotesMarkdown: release.notes.clone(),
        NotesHtml: String::new(),
    })
}

/// Imports the verified package into Velopack's package cache without starting an external
/// updater; this is deliberately called only from the background staging worker.
pub(super) fn stage_install(
    release: &UpdateRelease,
    artifact_path: &Path,
) -> Result<StagedInstall, String> {
    let asset = build_asset(release, artifact_path)?;
    let source = VerifiedPackageSource {
        artifact_path: artifact_path.to_path_buf(),
        asset: asset.clone(),
    };
    let manager = UpdateManager::new(source, None, None)
        .map_err(|error| format!("当前安装不是可自更新的 Velopack 布局：{error}"))?;
    if manager.get_app_id() != VELOPACK_PACKAGE_ID {
        return Err("当前 Velopack 安装标识与 Gmark 不匹配".to_owned());
    }
    let update = UpdateInfo {
        TargetFullRelease: asset.clone(),
        BaseRelease: None,
        DeltasToTarget: Vec::new(),
        IsDowngrade: false,
    };
    manager
        .download_updates(&update, None)
        .map_err(|error| format!("无法把已验证更新交给 Velopack：{error}"))?;
    Ok(StagedInstall {
        release: release.clone(),
        artifact_path: artifact_path.to_path_buf(),
        asset,
    })
}

/// Recreates a lightweight manager after quit approval and performs only Velopack's wait handoff;
/// the package copy already happened during staging, so this path must not call download_updates.
pub(super) fn handoff_staged_install(staged: &StagedInstall) -> Result<(), String> {
    let source = VerifiedPackageSource {
        artifact_path: staged.artifact_path.clone(),
        asset: staged.asset.clone(),
    };
    let manager = UpdateManager::new(source, None, None)
        .map_err(|error| format!("当前安装不是可自更新的 Velopack 布局：{error}"))?;
    if manager.get_app_id() != VELOPACK_PACKAGE_ID {
        return Err("当前 Velopack 安装标识与 Gmark 不匹配".to_owned());
    }
    manager
        .wait_exit_then_apply_updates(&staged.asset, false, true, std::env::args_os().skip(1))
        .map_err(|error| format!("无法启动 Velopack 更新进程：{error}"))
}

/// It is ensured that each platform only accepts the corresponding Velopack package. This prevents
/// compatibility issues where users who use Inno/AppImage/Bundle mistakenly install the software in
/// a new installation path, resulting in two separate installation processes.
fn validate_platform_package(format: ArtifactFormat) -> Result<(), String> {
    let expected = if cfg!(target_os = "windows") {
        ArtifactFormat::WindowsVelopackNupkg
    } else if cfg!(target_os = "macos") {
        ArtifactFormat::MacosVelopackNupkg
    } else if cfg!(target_os = "linux") {
        ArtifactFormat::LinuxVelopackNupkg
    } else {
        return Err("当前平台不支持应用内更新".to_owned());
    };
    if format == expected {
        Ok(())
    } else {
        Err("签名清单中的安装包格式不是当前平台的 Velopack 更新包".to_owned())
    }
}

/// Before the transfer, reject links or non-standard files again to prevent the path from being replaced locally after the validation is completed.
fn validate_verified_file(path: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| format!("无法检查已验证更新包：{error}"))?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err("已验证更新包必须是普通非链接文件".to_owned());
    }
    Ok(())
}

/// Extract the file name from the URLs that have been restricted to official GitHub releases. Then,
/// reformat it into a single nupkg name. This prevents remote fields from being involved in the
/// concatenation of local cache paths within Velopack.
fn package_filename(artifact_url: &str) -> Result<String, String> {
    let url = url::Url::parse(artifact_url).map_err(|error| format!("更新包 URL 无效：{error}"))?;
    let filename = url
        .path_segments()
        .and_then(|mut segments| segments.rfind(|segment| !segment.is_empty()))
        .ok_or_else(|| "更新包 URL 没有文件名".to_owned())?;
    if filename.len() > 180
        || filename == "."
        || filename == ".."
        || !filename.to_ascii_lowercase().ends_with(".nupkg")
        || filename.contains(['/', '\\'])
    {
        return Err("更新包 URL 文件名不是安全的 nupkg 名称".to_owned());
    }
    Ok(filename.to_owned())
}

#[cfg(test)]
#[path = "../../../tests/unit/updater/velopack.rs"]
mod tests;
