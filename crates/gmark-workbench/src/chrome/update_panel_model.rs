// @author kongweiguang

//! 更新进度浮层的纯视图状态模型、动作枚举与本地化展示文案构造。

use gmark_ui::i18n::I18nStrings;
use gpui::SharedString;

/// 更新浮层用户动作枚举。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdatePanelAction {
    Download,
    Pause,
    Resume,
    Retry,
    InstallAndRestart,
    OpenRelease,
    OpenManualDownload,
    CopyErrorAndDismiss,
    Dismiss,
}

/// 更新进度浮层的纯视图状态模型。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdatePanelState {
    #[default]
    Hidden,
    Restoring,
    Checking,
    UpToDate {
        current_version: SharedString,
        latest_version: SharedString,
    },
    Available {
        version: SharedString,
        notes: SharedString,
        can_self_install: bool,
        unsigned: bool,
    },
    Downloading {
        version: SharedString,
        downloaded_bytes: u64,
        total_bytes: u64,
        bytes_per_second: u64,
    },
    Paused {
        version: SharedString,
        downloaded_bytes: u64,
        total_bytes: u64,
    },
    Verifying {
        version: SharedString,
    },
    Ready {
        version: SharedString,
        unsigned: bool,
    },
    StagingInstall {
        version: SharedString,
    },
    Succeeded {
        version: SharedString,
        message: SharedString,
    },
    UnconfiguredDevBuild,
    Failed {
        message: SharedString,
        retryable: bool,
        has_manual_download: bool,
    },
}

impl UpdatePanelState {
    /// 返回更新浮层当前是否应当展示。
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        !matches!(self, Self::Hidden)
    }

    /// 返回当前状态是否为无下载/安装待决动作的纯信息提示，允许在超时后自动柔和消退。
    #[must_use]
    pub const fn is_auto_dismissible(&self) -> bool {
        matches!(
            self,
            Self::UpToDate { .. } | Self::Succeeded { .. } | Self::UnconfiguredDevBuild
        )
    }

    /// 返回当前是否存在可用、进行中或待重启安装的更新状态（供顶栏更新图标语义圆点指示）。
    #[must_use]
    pub const fn has_pending_update(&self) -> bool {
        matches!(
            self,
            Self::Available { .. }
                | Self::Downloading { .. }
                | Self::Paused { .. }
                | Self::Verifying { .. }
                | Self::Ready { .. }
                | Self::StagingInstall { .. }
        )
    }

    /// 返回顶栏右侧是否应按需渲染更新快捷图标。
    ///
    /// 仅在存在可用更新、下载/校验/安装阶段或可重试/可手动下载的失败态时显示；
    /// 空闲、后台检查中、已是最新或不可操作的错误态一律隐藏，避免顶栏常驻噪点。
    #[must_use]
    pub const fn shows_titlebar_button(&self) -> bool {
        matches!(
            self,
            Self::Available { .. }
                | Self::Downloading { .. }
                | Self::Paused { .. }
                | Self::Verifying { .. }
                | Self::Ready { .. }
                | Self::StagingInstall { .. }
                | Self::Failed {
                    retryable: true,
                    ..
                }
                | Self::Failed {
                    has_manual_download: true,
                    ..
                }
        )
    }

    /// 返回顶栏更新按钮的语义化悬停提示文案；隐藏态返回 `None`。
    #[must_use]
    pub fn titlebar_tooltip(&self, strings: &I18nStrings) -> Option<SharedString> {
        let sh = &strings.shell;
        match self {
            Self::Available { version, .. } => {
                Some(format!("{} (v{version})", strings.update_available_title).into())
            }
            Self::Downloading {
                version,
                downloaded_bytes,
                total_bytes,
                ..
            } => {
                let pct = (compute_fraction(*downloaded_bytes, *total_bytes) * 100.0).round();
                Some(
                    format!(
                        "{} ({pct:.0}%)",
                        sh.update_panel_downloading_template
                            .replace("{version}", version.as_ref())
                    )
                    .into(),
                )
            }
            Self::Paused { version, .. } => Some(
                sh.update_panel_paused_template
                    .replace("{version}", version.as_ref())
                    .into(),
            ),
            Self::Verifying { version } => Some(
                sh.update_panel_verifying_template
                    .replace("{version}", version.as_ref())
                    .into(),
            ),
            Self::Ready { version, .. } => Some(
                sh.update_panel_ready_template
                    .replace("{version}", version.as_ref())
                    .into(),
            ),
            Self::StagingInstall { version } => Some(
                sh.update_panel_staging_template
                    .replace("{version}", version.as_ref())
                    .into(),
            ),
            Self::Failed {
                retryable: true, ..
            }
            | Self::Failed {
                has_manual_download: true,
                ..
            } => Some(sh.update_panel_failed_title.clone().into()),
            Self::Hidden
            | Self::Restoring
            | Self::Checking
            | Self::UpToDate { .. }
            | Self::Succeeded { .. }
            | Self::UnconfiguredDevBuild
            | Self::Failed { .. } => None,
        }
    }

    /// 返回当前状态的按钮槽位可用性 `(has_secondary, has_primary)`。
    #[must_use]
    pub const fn button_slots(&self) -> (bool, bool) {
        match self {
            Self::UpToDate { .. } | Self::Succeeded { .. } | Self::UnconfiguredDevBuild => {
                (false, true)
            }
            Self::Available { .. } | Self::Paused { .. } | Self::Ready { .. } => (true, true),
            Self::Downloading { .. } => (true, false),
            Self::Failed {
                retryable,
                has_manual_download,
                ..
            } => (true, *retryable || *has_manual_download),
            Self::Hidden
            | Self::Restoring
            | Self::Checking
            | Self::Verifying { .. }
            | Self::StagingInstall { .. } => (false, false),
        }
    }
}

pub(super) struct UpdatePresentation {
    pub(super) title: SharedString,
    pub(super) detail: String,
    pub(super) progress: Option<f32>,
    pub(super) primary: Option<(&'static str, SharedString, UpdatePanelAction)>,
    pub(super) secondary: Option<(&'static str, SharedString, UpdatePanelAction)>,
}

/// 按当前 `I18nStrings` 构造更新浮层的本地化标题、详情、进度与主次按钮文案。
pub(super) fn build_presentation(
    state: &UpdatePanelState,
    strings: &I18nStrings,
) -> UpdatePresentation {
    let sh = &strings.shell;
    match state {
        UpdatePanelState::Hidden => UpdatePresentation {
            title: "".into(),
            detail: String::new(),
            progress: None,
            primary: None,
            secondary: None,
        },
        UpdatePanelState::Restoring => UpdatePresentation {
            title: sh.update_panel_title.clone().into(),
            detail: sh.update_panel_restoring.clone(),
            progress: None,
            primary: None,
            secondary: None,
        },
        UpdatePanelState::Checking => UpdatePresentation {
            title: sh.update_panel_title.clone().into(),
            detail: sh.update_panel_checking.clone(),
            progress: None,
            primary: None,
            secondary: None,
        },
        UpdatePanelState::UpToDate {
            current_version,
            latest_version,
        } => UpdatePresentation {
            title: strings.update_up_to_date_title.clone().into(),
            detail: format!("v{current_version} · v{latest_version}"),
            progress: None,
            primary: Some((
                "wb-update-ok",
                strings.info_dialog_ok.clone().into(),
                UpdatePanelAction::Dismiss,
            )),
            secondary: None,
        },
        UpdatePanelState::Available {
            version,
            notes,
            can_self_install,
            unsigned,
        } => {
            let mut detail = format!("v{version}\n{}", notes.trim());
            if *unsigned {
                detail.push('\n');
                detail.push_str(&sh.update_panel_unsigned_note);
            }
            let primary = if *can_self_install {
                (
                    "wb-update-download",
                    sh.update_panel_download.clone().into(),
                    UpdatePanelAction::Download,
                )
            } else {
                (
                    "wb-update-open-release",
                    sh.update_panel_open_release_page.clone().into(),
                    UpdatePanelAction::OpenRelease,
                )
            };
            UpdatePresentation {
                title: strings.update_available_title.clone().into(),
                detail,
                progress: None,
                primary: Some(primary),
                secondary: Some((
                    "wb-update-later",
                    strings.update_later.clone().into(),
                    UpdatePanelAction::Dismiss,
                )),
            }
        }
        UpdatePanelState::Downloading {
            version,
            downloaded_bytes,
            total_bytes,
            bytes_per_second,
        } => {
            let fraction = compute_fraction(*downloaded_bytes, *total_bytes);
            UpdatePresentation {
                title: sh
                    .update_panel_downloading_template
                    .replace("{version}", version.as_ref())
                    .into(),
                detail: format!(
                    "{} / {} · {}/s · {:.0}%",
                    format_bytes(*downloaded_bytes),
                    format_bytes(*total_bytes),
                    format_bytes(*bytes_per_second),
                    fraction * 100.0
                ),
                progress: Some(fraction),
                primary: None,
                secondary: Some((
                    "wb-update-pause",
                    sh.update_panel_pause.clone().into(),
                    UpdatePanelAction::Pause,
                )),
            }
        }
        UpdatePanelState::Paused {
            version,
            downloaded_bytes,
            total_bytes,
        } => UpdatePresentation {
            title: sh
                .update_panel_paused_template
                .replace("{version}", version.as_ref())
                .into(),
            detail: format!(
                "{} / {}",
                format_bytes(*downloaded_bytes),
                format_bytes(*total_bytes)
            ),
            progress: Some(compute_fraction(*downloaded_bytes, *total_bytes)),
            primary: Some((
                "wb-update-resume",
                sh.update_panel_resume.clone().into(),
                UpdatePanelAction::Resume,
            )),
            secondary: Some((
                "wb-update-later",
                strings.update_later.clone().into(),
                UpdatePanelAction::Dismiss,
            )),
        },
        UpdatePanelState::Verifying { version } => UpdatePresentation {
            title: sh
                .update_panel_verifying_template
                .replace("{version}", version.as_ref())
                .into(),
            detail: sh.update_panel_verifying_detail.clone(),
            progress: Some(1.0),
            primary: None,
            secondary: None,
        },
        UpdatePanelState::Ready { version, unsigned } => {
            let mut detail = sh.update_panel_ready_detail.clone();
            if *unsigned {
                detail.push('\n');
                detail.push_str(&sh.update_panel_unsigned_note);
            }
            UpdatePresentation {
                title: sh
                    .update_panel_ready_template
                    .replace("{version}", version.as_ref())
                    .into(),
                detail,
                progress: Some(1.0),
                primary: Some((
                    "wb-update-install",
                    sh.update_panel_install_and_restart.clone().into(),
                    UpdatePanelAction::InstallAndRestart,
                )),
                secondary: Some((
                    "wb-update-later",
                    strings.update_later.clone().into(),
                    UpdatePanelAction::Dismiss,
                )),
            }
        }
        UpdatePanelState::StagingInstall { version } => UpdatePresentation {
            title: sh
                .update_panel_staging_template
                .replace("{version}", version.as_ref())
                .into(),
            detail: sh.update_panel_staging_detail.clone(),
            progress: Some(1.0),
            primary: None,
            secondary: None,
        },
        UpdatePanelState::Succeeded { version, message } => UpdatePresentation {
            title: sh
                .update_panel_succeeded_template
                .replace("{version}", version.as_ref())
                .into(),
            detail: message.to_string(),
            progress: Some(1.0),
            primary: Some((
                "wb-update-ok",
                strings.info_dialog_ok.clone().into(),
                UpdatePanelAction::Dismiss,
            )),
            secondary: None,
        },
        UpdatePanelState::UnconfiguredDevBuild => UpdatePresentation {
            title: sh.update_panel_dev_build_title.clone().into(),
            detail: sh.update_panel_unconfigured_key.clone(),
            progress: None,
            primary: Some((
                "wb-update-ok",
                strings.info_dialog_ok.clone().into(),
                UpdatePanelAction::Dismiss,
            )),
            secondary: None,
        },
        UpdatePanelState::Failed {
            message,
            retryable,
            has_manual_download,
        } => {
            let primary = if *retryable {
                Some((
                    "wb-update-retry",
                    sh.update_panel_retry.clone().into(),
                    UpdatePanelAction::Retry,
                ))
            } else if *has_manual_download {
                Some((
                    "wb-update-manual",
                    sh.update_panel_open_release_page.clone().into(),
                    UpdatePanelAction::OpenManualDownload,
                ))
            } else {
                None
            };
            UpdatePresentation {
                title: sh.update_panel_failed_title.clone().into(),
                detail: message.to_string(),
                progress: None,
                primary,
                secondary: Some((
                    "wb-update-copy-close",
                    sh.update_panel_copy_and_close.clone().into(),
                    UpdatePanelAction::CopyErrorAndDismiss,
                )),
            }
        }
    }
}

fn compute_fraction(downloaded: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        (downloaded as f32 / total as f32).clamp(0.0, 1.0)
    }
}

fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}
