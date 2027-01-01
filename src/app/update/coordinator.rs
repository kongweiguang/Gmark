// @author kongweiguang

//! GPUI-facing update coordinator.

use super::*;

#[derive(Clone)]

pub(crate) struct UpdateCoordinator(Entity<UpdateService>);

#[cfg(test)]
thread_local! {
    static HANDOFF_TEST_RESULT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
    static HANDOFF_TEST_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Global for UpdateCoordinator {}

impl UpdateCoordinator {
    /// Publishes the updater without monitoring installation in the old
    /// process; a relaunched process may observe only its own terminal result.
    pub(crate) fn init(auto_check: bool, relaunched_transaction: Option<PathBuf>, cx: &mut App) {
        let updates_root = match update_cache_root() {
            Ok(root) => root,
            Err(error) => {
                let service = cx.new(|_| {
                    UpdateService::new_unavailable(
                        format!("software updater is unavailable: {error:#}"),
                        auto_check,
                    )
                });
                cx.set_global(Self(service));
                return;
            }
        };
        #[cfg(feature = "updater-e2e")]
        let e2e_failure = std::env::var_os("GMARK_UPDATER_E2E_FAILURE")
            .and_then(|value| value.into_string().ok())
            .filter(|value| !value.is_empty());
        #[cfg(feature = "updater-e2e")]
        let has_e2e_failure = e2e_failure.is_some();
        let service = cx.new(move |_| {
            let service = UpdateService::new(updates_root, auto_check);
            #[cfg(feature = "updater-e2e")]
            {
                let mut service = service;
                if let Some(message) = e2e_failure {
                    // Failed to write the first frame properly, resulting in visual inspection being dependent on an additional input or background scheduling.
                    service.state = UpdateState::Failed {
                        release: None,
                        message,
                        retryable: false,
                    };
                }
                service
            }
            #[cfg(not(feature = "updater-e2e"))]
            service
        });
        cx.set_global(Self(service.clone()));

        // The first frame must not hash or clean the update cache; restoration starts only after
        // the entity is published so its result can wake all existing windows safely.
        service.update(cx, |service, cx| service.start_restore(cx));

        if let Some(transaction_dir) = relaunched_transaction {
            let result_service = service.clone();
            // The result file is only accessible during a short window after restarting, to avoid endless 200ms of idle time when the result.json file is not persisted to disk by the helper process.
            const MAX_RELAUNCH_POLL_ATTEMPTS: usize = 150; // 150 * 200ms = 30s
            cx.spawn(async move |cx: &mut AsyncApp| {
                for _ in 0..MAX_RELAUNCH_POLL_ATTEMPTS {
                    cx.background_executor()
                        .timer(Duration::from_millis(200))
                        .await;
                    let found = result_service.update(cx, |service, cx| {
                        service.refresh_relaunched_transaction(&transaction_dir, cx)
                    });
                    if found {
                        break;
                    }
                }
            })
            .detach();
        }

        // Deterministic failure scenarios must be persisted until the acceptance checks are completed. Automatic resets of the panel to the "Idle" state should not occur within ten seconds.
        #[cfg(feature = "updater-e2e")]
        let automatic_check_allowed = !has_e2e_failure;
        #[cfg(not(feature = "updater-e2e"))]
        let automatic_check_allowed = true;
        if auto_check && automatic_check_allowed && service.read(cx).automatic_check_due() {
            cx.spawn(async move |cx: &mut AsyncApp| {
                cx.background_executor().timer(AUTO_CHECK_DELAY).await;
                service.update(cx, |service, cx| {
                    if service.auto_check_enabled {
                        service.check(CheckOrigin::Automatic, cx)
                    }
                });
            })
            .detach();
        }
    }

    pub(crate) fn entity(cx: &App) -> Entity<UpdateService> {
        cx.global::<Self>().0.clone()
    }

    pub(crate) fn state(cx: &App) -> UpdateState {
        Self::entity(cx).read(cx).state.clone()
    }

    pub(crate) fn try_state(cx: &App) -> Option<UpdateState> {
        let entity = cx
            .try_global::<Self>()
            .map(|coordinator| coordinator.0.clone())?;
        Some(entity.read(cx).state.clone())
    }

    pub(crate) fn accessibility_status(cx: &App) -> Option<String> {
        match Self::try_state(cx)? {
            UpdateState::Restoring => Some("Restoring software update".to_owned()),
            UpdateState::Downloading {
                downloaded, total, ..
            } if total > 0 => Some(format!(
                "Downloading software update: {} percent",
                downloaded.saturating_mul(100) / total
            )),
            UpdateState::Verifying { .. } => Some("Verifying software update".to_owned()),
            UpdateState::StagingInstall { .. } => {
                Some("Preparing software update for restart".to_owned())
            }
            _ => None,
        }
    }

    /// Linux updates must target a writable, managed AppImage rather than a symlink.
    pub(crate) fn can_self_install() -> bool {
        #[cfg(target_os = "linux")]
        {
            let Some(path) = std::env::var_os("APPIMAGE").map(PathBuf::from) else {
                return false;
            };
            super::velopack::is_managed_install()
                && std::fs::symlink_metadata(path)
                    .map(|metadata| {
                        metadata.file_type().is_file()
                            && !metadata.file_type().is_symlink()
                            && !metadata.permissions().readonly()
                    })
                    .unwrap_or(false)
        }
        #[cfg(not(target_os = "linux"))]
        super::velopack::is_managed_install()
    }

    pub(crate) fn check(origin: CheckOrigin, cx: &mut App) {
        let entity = Self::entity(cx);
        entity.update(cx, |service, cx| service.check(origin, cx));
    }

    pub(crate) fn download(cx: &mut App) {
        let entity = Self::entity(cx);
        entity.update(cx, |service, cx| service.download(cx));
    }

    pub(crate) fn pause(cx: &mut App) {
        let entity = Self::entity(cx);
        entity.update(cx, |service, cx| service.pause(cx));
    }

    pub(crate) fn resume(cx: &mut App) {
        let entity = Self::entity(cx);
        entity.update(cx, |service, cx| service.resume(cx));
    }

    pub(crate) fn retry(cx: &mut App) {
        let entity = Self::entity(cx);
        entity.update(cx, |service, cx| service.retry(cx));
    }

    pub(crate) fn dismiss(cx: &mut App) {
        let entity = Self::entity(cx);
        entity.update(cx, |service, cx| service.dismiss(cx));
    }

    pub(crate) fn set_auto_check(enabled: bool, cx: &mut App) {
        let Some(entity) = cx
            .try_global::<Self>()
            .map(|coordinator| coordinator.0.clone())
        else {
            return;
        };
        entity.update(cx, |service, _cx| service.auto_check_enabled = enabled);
    }

    /// Starts local staging first; the normal quit flow is requested only after Velopack has
    /// imported the package so dirty windows can veto before any external updater is launched.
    pub(crate) fn install_and_restart(cx: &mut App) {
        let Some(entity) = cx
            .try_global::<Self>()
            .map(|coordinator| coordinator.0.clone())
        else {
            return;
        };
        if !entity.update(cx, |service, _cx| {
            service.state.accepts(UpdateCommand::InstallAndRestart)
        }) {
            return;
        }
        // Staging is local and asynchronous; only its completion starts the ordinary quit flow.
        entity.update(cx, |service, cx| service.stage_install(cx));
    }

    /// Commits the Velopack wait handoff after the quit coordinator has approved every editor
    /// window; keeping this adapter narrow prevents the quit lifecycle from owning updater state.
    pub(crate) fn handoff_install_after_quit_approval(cx: &mut App) -> bool {
        #[cfg(test)]
        if let Some(result) = HANDOFF_TEST_RESULT.with(std::cell::Cell::take) {
            HANDOFF_TEST_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
            return result;
        }
        let Some(entity) = cx
            .try_global::<Self>()
            .map(|coordinator| coordinator.0.clone())
        else {
            return false;
        };
        entity.update(cx, |service, cx| {
            service.handoff_install_after_quit_approval(cx)
        })
    }

    /// Test assistance: Sets the results for the next transfer process, and clears the call count. When values are set to "Some" (true/false), no actual updates will occur in the real-time editor.
    #[cfg(test)]
    pub(crate) fn set_handoff_test_result(result: Option<bool>) {
        HANDOFF_TEST_CALLS.with(|calls| calls.set(0));
        HANDOFF_TEST_RESULT.with(|slot| slot.set(result));
    }

    /// Test assistance: Count the number of calls to read the test transfer hook.
    #[cfg(test)]
    pub(crate) fn handoff_test_calls() -> usize {
        HANDOFF_TEST_CALLS.with(std::cell::Cell::get)
    }

    /// Cancel the ongoing local staging process in the background. The already staged packages will be retained for retrying the exit approval process next time.
    pub(crate) fn cancel_pending_install(cx: &mut App) {
        let Some(entity) = cx
            .try_global::<Self>()
            .map(|coordinator| coordinator.0.clone())
        else {
            return;
        };
        entity.update(cx, |service, cx| service.cancel_staging(cx));
    }
}
