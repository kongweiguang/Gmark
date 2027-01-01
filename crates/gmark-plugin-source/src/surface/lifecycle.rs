// @author kongweiguang

//! Source-surface destruction and asynchronous recovery close barriers.

use super::SourceSurfaceView;

impl Drop for SourceSurfaceView {
    /// When the last lease is closed, only the Flush/Checkpoint barriers are processed asynchronously. There is no need to wait or join the blocked UI during the Drop process.
    fn drop(&mut self) {
        self.stop_drag_autoscroll();
        self.jump_flash_generation = self.jump_flash_generation.wrapping_add(1);
        self.jump_flash_task = None;
        self.symbol_hover = None;
        self.symbol_hover_subscriptions.clear();
        self.symbol_hover_window_subscription = None;
        self.symbol_hover_event_subscription = None;
        self.invalidate_symbols();
        if let Some(cancel) = self.fold_cancellation.take() {
            cancel.cancel();
        }
        if let Some(cancel) = self.format_cancellation.take() {
            cancel.cancel();
        }
        if let Some(cancel) = self.search_cancellation.take() {
            cancel.cancel();
        }
        let recovery = self.document.recovery_state();
        if !self.document.owns_lease()
            || self.document.lease_count() > 1
            || recovery.is_discarded()
            || !recovery.begin_close_barrier()
        {
            return;
        }
        if self.document.is_dirty() {
            if recovery.has_active_journal()
                && let Err(error) = self.enqueue_close_snapshot_and_flush()
            {
                eprintln!("gmark-plugin-source: drop recovery snapshot/flush failed: {error}");
            }
        } else if recovery.journal_path().is_some() {
            if let Ok(snapshot) = self.document.save_snapshot()
                && let Err(error) =
                    recovery.checkpoint_and_flush_async(snapshot.revision, snapshot, false)
            {
                eprintln!("gmark-plugin-source: drop recovery checkpoint enqueue failed: {error}");
            }
        } else if recovery.has_active_journal()
            && let Err(error) = recovery.request_flush_async()
        {
            eprintln!("gmark-plugin-source: drop recovery flush enqueue failed: {error}");
        }
    }
}
