// @author kongweiguang

//! Update the overlay's pure view state model, action enumeration, and localized display text construction.

use kong_gpui_workbench::{
    UpdateCopy, UpdatePanelAction as KongUpdatePanelAction,
    UpdatePanelState as KongUpdatePanelState, UpdateTextKey, compute_progress_fraction,
};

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

fn compute_fraction(downloaded: u64, total: u64) -> f32 {
    compute_progress_fraction(downloaded, Some(total))
}

/// Converts GMark's `UpdatePanelState` into `kong_gpui_workbench::UpdatePanelState`.
pub(super) fn to_kong_state(state: &UpdatePanelState) -> KongUpdatePanelState {
    match state {
        UpdatePanelState::Hidden => KongUpdatePanelState::Hidden,
        UpdatePanelState::Restoring => KongUpdatePanelState::Restoring,
        UpdatePanelState::Checking => KongUpdatePanelState::Checking,
        UpdatePanelState::UpToDate {
            current_version,
            latest_version,
        } => KongUpdatePanelState::UpToDate {
            current_version: current_version.to_string(),
            latest_version: latest_version.to_string(),
        },
        UpdatePanelState::Available {
            version,
            notes,
            can_self_install,
            unsigned,
        } => KongUpdatePanelState::Available {
            version: version.to_string(),
            notes: notes.to_string(),
            release_url: None,
            can_self_install: *can_self_install,
            unsigned: *unsigned,
            size_bytes: None,
        },
        UpdatePanelState::Downloading {
            version,
            downloaded_bytes,
            total_bytes,
            bytes_per_second,
        } => KongUpdatePanelState::Downloading {
            version: version.to_string(),
            downloaded_bytes: *downloaded_bytes,
            total_bytes: Some(*total_bytes),
            bytes_per_second: *bytes_per_second,
        },
        UpdatePanelState::Paused {
            version,
            downloaded_bytes,
            total_bytes,
        } => KongUpdatePanelState::Paused {
            version: version.to_string(),
            downloaded_bytes: *downloaded_bytes,
            total_bytes: Some(*total_bytes),
        },
        UpdatePanelState::Verifying { version } => KongUpdatePanelState::Verifying {
            version: version.to_string(),
        },
        UpdatePanelState::Ready { version, unsigned } => KongUpdatePanelState::ReadyToInstall {
            version: version.to_string(),
            release_url: None,
            unsigned: *unsigned,
        },
        UpdatePanelState::StagingInstall { version } => KongUpdatePanelState::Installing {
            version: version.to_string(),
        },
        UpdatePanelState::Succeeded { version, message } => KongUpdatePanelState::Succeeded {
            version: version.to_string(),
            message: message.to_string(),
        },
        UpdatePanelState::UnconfiguredDevBuild => KongUpdatePanelState::UnconfiguredDevBuild,
        UpdatePanelState::Failed {
            message,
            retryable,
            has_manual_download,
        } => KongUpdatePanelState::Failed {
            message: message.to_string(),
            retryable: *retryable,
            has_manual_download: *has_manual_download,
            release_url: None,
        },
    }
}

/// Converts GMark's `UpdatePanelAction` into `kong_gpui_workbench::UpdatePanelAction`.
pub(super) const fn to_kong_action(action: UpdatePanelAction) -> KongUpdatePanelAction {
    match action {
        UpdatePanelAction::Download => KongUpdatePanelAction::Download,
        UpdatePanelAction::Pause => KongUpdatePanelAction::Pause,
        UpdatePanelAction::Resume => KongUpdatePanelAction::Resume,
        UpdatePanelAction::Retry => KongUpdatePanelAction::Retry,
        UpdatePanelAction::InstallAndRestart => KongUpdatePanelAction::InstallAndRestart,
        UpdatePanelAction::OpenRelease => KongUpdatePanelAction::OpenRelease,
        UpdatePanelAction::OpenManualDownload => KongUpdatePanelAction::OpenManualDownload,
        UpdatePanelAction::CopyErrorAndDismiss => KongUpdatePanelAction::CopyErrorAndDismiss,
        UpdatePanelAction::Dismiss => KongUpdatePanelAction::Dismiss,
    }
}

/// Maps `kong_gpui_workbench::UpdatePanelAction` back into GMark's `UpdatePanelAction`.
pub(super) const fn from_kong_action(action: KongUpdatePanelAction) -> Option<UpdatePanelAction> {
    match action {
        KongUpdatePanelAction::Download => Some(UpdatePanelAction::Download),
        KongUpdatePanelAction::Pause => Some(UpdatePanelAction::Pause),
        KongUpdatePanelAction::Resume => Some(UpdatePanelAction::Resume),
        KongUpdatePanelAction::Retry => Some(UpdatePanelAction::Retry),
        KongUpdatePanelAction::InstallAndRestart => Some(UpdatePanelAction::InstallAndRestart),
        KongUpdatePanelAction::OpenRelease => Some(UpdatePanelAction::OpenRelease),
        KongUpdatePanelAction::OpenManualDownload => Some(UpdatePanelAction::OpenManualDownload),
        KongUpdatePanelAction::CopyErrorAndDismiss => Some(UpdatePanelAction::CopyErrorAndDismiss),
        KongUpdatePanelAction::Dismiss => Some(UpdatePanelAction::Dismiss),
        KongUpdatePanelAction::CheckNow
        | KongUpdatePanelAction::Cancel
        | KongUpdatePanelAction::DiscardDownload => None,
    }
}

/// Adapts GMark's localized `I18nStrings` into `kong_gpui_workbench::UpdateCopy`.
pub(super) fn build_update_copy(strings: &I18nStrings) -> UpdateCopy {
    let sh = &strings.shell;
    UpdateCopy::new()
        .with_override(UpdateTextKey::PanelTitle, &sh.update_panel_title)
        .with_override(UpdateTextKey::Checking, &sh.update_panel_checking)
        .with_override(UpdateTextKey::UpToDate, &strings.update_up_to_date_title)
        .with_override(
            UpdateTextKey::AvailableTitle,
            &strings.update_available_title,
        )
        .with_override(
            UpdateTextKey::DownloadingTitle,
            &sh.update_panel_downloading_template,
        )
        .with_override(UpdateTextKey::PausedTitle, &sh.update_panel_paused_template)
        .with_override(
            UpdateTextKey::VerifyingTitle,
            &sh.update_panel_verifying_template,
        )
        .with_override(UpdateTextKey::Verifying, &sh.update_panel_verifying_detail)
        .with_override(UpdateTextKey::ReadyTitle, &sh.update_panel_ready_template)
        .with_override(UpdateTextKey::ReadyDetail, &sh.update_panel_ready_detail)
        .with_override(
            UpdateTextKey::InstallingTitle,
            &sh.update_panel_staging_template,
        )
        .with_override(UpdateTextKey::Applying, &sh.update_panel_staging_detail)
        .with_override(
            UpdateTextKey::SucceededTitle,
            &sh.update_panel_succeeded_template,
        )
        .with_override(UpdateTextKey::DevTitle, &sh.update_panel_dev_build_title)
        .with_override(
            UpdateTextKey::Unconfigured,
            &sh.update_panel_unconfigured_key,
        )
        .with_override(UpdateTextKey::ErrorTitle, &sh.update_panel_failed_title)
        .with_override(UpdateTextKey::ActionDownload, &sh.update_panel_download)
        .with_override(UpdateTextKey::ActionPause, &sh.update_panel_pause)
        .with_override(UpdateTextKey::ActionResume, &sh.update_panel_resume)
        .with_override(UpdateTextKey::ActionRetry, &sh.update_panel_retry)
        .with_override(
            UpdateTextKey::ActionInstall,
            &sh.update_panel_install_and_restart,
        )
        .with_override(UpdateTextKey::ActionLater, &strings.update_later)
        .with_override(UpdateTextKey::ActionOk, &strings.info_dialog_ok)
        .with_override(
            UpdateTextKey::ActionReleasePage,
            &sh.update_panel_open_release_page,
        )
        .with_override(
            UpdateTextKey::ActionCopyClose,
            &sh.update_panel_copy_and_close,
        )
        .with_override(UpdateTextKey::UnsignedNote, &sh.update_panel_unsigned_note)
}
