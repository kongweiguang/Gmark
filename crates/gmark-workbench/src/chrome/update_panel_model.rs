// @author kongweiguang

//! Update the overlay's pure view state model, action enumeration, and localized display text construction.

use gmark_ui::i18n::I18nStrings;
use gpui::SharedString;

/// Update the enumeration of overlay user actions.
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

/// Update the pure view state model of the overlay.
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
    /// Returns whether the overlay should be displayed currently.
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        !matches!(self, Self::Hidden)
    }

    /// Returns a pure informational message indicating whether the current state involves no download/installation actions to be performed. This message can automatically fade away after a timeout occurs.
    #[must_use]
    pub const fn is_auto_dismissible(&self) -> bool {
        matches!(
            self,
            Self::UpToDate { .. } | Self::Succeeded { .. } | Self::UnconfiguredDevBuild
        )
    }

    /// Returns information about whether there are any available updates that are currently being processed or require restarting. This information is used to indicate the status of updates in the top bar, using semantic dots for visualization purposes.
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

    /// Determine whether to render and update the shortcut icons on the right side of the top bar as needed.
    ///
    /// It is only displayed when there are available updates, download/validate/install stages, or
    /// when the process fails and can be retried or downloaded manually. Errors that indicate being
    /// idle, under background check, already up-to-date, or not operable are hidden to avoid
    /// clutter in the top bar.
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

    /// Return the semantically rich hover tooltip for the top-bar update button; in hidden state, return to `None`.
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

    /// The button slot with the current status is available: `(has_secondary, has_primary)`.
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

/// Update the localized heading, details, progress, and primary button texts of the overlay according to the current `I18nStrings`.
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
