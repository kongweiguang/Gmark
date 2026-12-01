// @author kongweiguang

//! 更新进度浮层的纯视图状态模型、动作枚举与展示文案构造。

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

    /// 返回当前状态的按钮槽位可用性 `(has_secondary, has_primary)`。
    #[must_use]
    pub const fn button_slots(&self) -> (bool, bool) {
        match self {
            Self::UpToDate { .. } | Self::Succeeded { .. } => (false, true),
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

pub(super) fn build_presentation(state: &UpdatePanelState) -> UpdatePresentation {
    match state {
        UpdatePanelState::Hidden => UpdatePresentation {
            title: "".into(),
            detail: String::new(),
            progress: None,
            primary: None,
            secondary: None,
        },
        UpdatePanelState::Restoring => UpdatePresentation {
            title: "Software Update".into(),
            detail: "Restoring local update state...".to_owned(),
            progress: None,
            primary: None,
            secondary: None,
        },
        UpdatePanelState::Checking => UpdatePresentation {
            title: "Software Update".into(),
            detail: "Checking for updates...".to_owned(),
            progress: None,
            primary: None,
            secondary: None,
        },
        UpdatePanelState::UpToDate {
            current_version,
            latest_version,
        } => UpdatePresentation {
            title: "You're up to date".into(),
            detail: format!("v{current_version} · v{latest_version}"),
            progress: None,
            primary: Some(("wb-update-ok", "OK".into(), UpdatePanelAction::Dismiss)),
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
                detail.push_str("\nThis release is not yet code-signed.");
            }
            let primary = if *can_self_install {
                (
                    "wb-update-download",
                    "Download Update".into(),
                    UpdatePanelAction::Download,
                )
            } else {
                (
                    "wb-update-open-release",
                    "Open Release Page".into(),
                    UpdatePanelAction::OpenRelease,
                )
            };
            UpdatePresentation {
                title: "Software Update".into(),
                detail,
                progress: None,
                primary: Some(primary),
                secondary: Some((
                    "wb-update-later",
                    "Later".into(),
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
                title: format!("Downloading v{version}").into(),
                detail: format!(
                    "{} / {} · {}/s · {:.0}%",
                    format_bytes(*downloaded_bytes),
                    format_bytes(*total_bytes),
                    format_bytes(*bytes_per_second),
                    fraction * 100.0
                ),
                progress: Some(fraction),
                primary: None,
                secondary: Some(("wb-update-pause", "Pause".into(), UpdatePanelAction::Pause)),
            }
        }
        UpdatePanelState::Paused {
            version,
            downloaded_bytes,
            total_bytes,
        } => UpdatePresentation {
            title: format!("Download paused v{version}").into(),
            detail: format!(
                "{} / {}",
                format_bytes(*downloaded_bytes),
                format_bytes(*total_bytes)
            ),
            progress: Some(compute_fraction(*downloaded_bytes, *total_bytes)),
            primary: Some((
                "wb-update-resume",
                "Resume".into(),
                UpdatePanelAction::Resume,
            )),
            secondary: Some((
                "wb-update-later",
                "Later".into(),
                UpdatePanelAction::Dismiss,
            )),
        },
        UpdatePanelState::Verifying { version } => UpdatePresentation {
            title: format!("Verifying v{version}").into(),
            detail: "Checking update integrity and signature...".to_owned(),
            progress: Some(1.0),
            primary: None,
            secondary: None,
        },
        UpdatePanelState::Ready { version, unsigned } => {
            let mut detail = "Save your work, then restart to finish installing.".to_owned();
            if *unsigned {
                detail.push_str("\nThis release is not yet code-signed.");
            }
            UpdatePresentation {
                title: format!("Update ready v{version}").into(),
                detail,
                progress: Some(1.0),
                primary: Some((
                    "wb-update-install",
                    "Restart and Install".into(),
                    UpdatePanelAction::InstallAndRestart,
                )),
                secondary: Some((
                    "wb-update-later",
                    "Later".into(),
                    UpdatePanelAction::Dismiss,
                )),
            }
        }
        UpdatePanelState::StagingInstall { version } => UpdatePresentation {
            title: format!("Preparing installation v{version}").into(),
            detail: "Preparing the verified update in the background.".to_owned(),
            progress: Some(1.0),
            primary: None,
            secondary: None,
        },
        UpdatePanelState::Succeeded { version, message } => UpdatePresentation {
            title: format!("Update complete v{version}").into(),
            detail: message.to_string(),
            progress: Some(1.0),
            primary: Some(("wb-update-ok", "OK".into(), UpdatePanelAction::Dismiss)),
            secondary: None,
        },
        UpdatePanelState::Failed {
            message,
            retryable,
            has_manual_download,
        } => {
            let primary = if *retryable {
                Some(("wb-update-retry", "Retry".into(), UpdatePanelAction::Retry))
            } else if *has_manual_download {
                Some((
                    "wb-update-manual",
                    "Open Release Page".into(),
                    UpdatePanelAction::OpenManualDownload,
                ))
            } else {
                None
            };
            UpdatePresentation {
                title: "Update failed".into(),
                detail: message.to_string(),
                progress: None,
                primary,
                secondary: Some((
                    "wb-update-copy-close",
                    "Copy & Close".into(),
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
