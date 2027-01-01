// @author kongweiguang

//! Platform lifecycle, startup restoration, and helper acknowledgement wiring.

#[cfg(windows)]
use std::path::Component;
use std::{
    fs::{self, File},
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};

use tempfile::NamedTempFile;
use uuid::Uuid;

#[cfg(any(target_os = "windows", unix))]
use futures::StreamExt;
#[cfg(target_os = "macos")]
use futures::channel::mpsc;
#[cfg(any(target_os = "windows", unix))]
use gpui::Global;
use gpui::{App, BorrowAppContext};

#[cfg(target_os = "macos")]
use crate::file_url::parse_file_url;
#[cfg(any(target_os = "windows", unix))]
use crate::single_instance;
use crate::{
    actions::init_with_keybindings,
    app::document_service::DocumentService,
    app_menu::{
        self, init as init_app_menu, open_editor_window, open_prepared_paged_recovery_window,
        open_workspace_session_window, prepare_paged_recovery, prepare_recovered_document,
    },
    composition::DesktopComposition,
    crash_report,
    i18n::I18nManager,
    net, preferences as config, recovery,
    theme::ThemeManager,
    updater,
};
use gmark_ui::visual_preferences::VisualPreferencesManager;

use super::assets::GmarkAssets;

const UPDATE_ACK_CAPABILITY_ENV: &str = "GMARK_UPDATE_ACK_CAPABILITY";
const ACKNOWLEDGEMENT_FILE_NAME: &str = "startup-ack";
const ACK_CAPABILITY_FILE_PREFIX: &str = "startup-ack-capability-";
const MAX_ACK_CAPABILITY_BYTES: usize = 128;

// Keep platform startup and acknowledgement code in bounded files so the
// bootstrap module remains easy to audit without changing its crate API.
#[path = "runtime_parts/acknowledgement.rs"]
mod acknowledgement;
#[path = "runtime_parts/startup.rs"]
mod startup;

pub(crate) use acknowledgement::{take_update_acknowledgement, write_update_acknowledgement};
#[cfg(all(test, not(target_os = "macos")))]
pub(crate) use acknowledgement::{
    validate_external_v2_install_binding_against, write_update_acknowledgement_for_target,
};
pub(crate) use startup::run_app;

#[cfg(test)]
#[path = "../../../tests/unit/app/bootstrap/runtime.rs"]
mod tests;
