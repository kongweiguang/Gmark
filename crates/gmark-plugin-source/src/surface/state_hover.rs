// @author kongweiguang

//! Modifier-hover lifecycle and viewport-invalidation helpers for [`SourceSurfaceView`].

use std::ops::Range;

use gmark_plugin_sdk::{PaneItemEvent, SymbolNavigationAnchor};
use gmark_ui::text::{SourceLine, SourceLineEvent};
use gpui::{
    Context, Entity, Focusable as _, Modifiers, ModifiersChangedEvent, MouseExitEvent,
    MouseMoveEvent, Pixels, Point, Window,
};

use super::{SourceSurfaceEvent, SourceSurfaceView};

/// The mounted row and shaped-window anchor for the current modifier-hover identifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ActiveSymbolHover {
    pub(super) line: usize,
    pub(super) range: Range<usize>,
    pub(super) symbol: String,
    pub(super) anchor: SymbolNavigationAnchor,
    pub(super) revision: u64,
}

impl SourceSurfaceView {
    /// Clears the painted underline and drops row-specific edit/blur subscriptions.
    pub(super) fn clear_symbol_hover(&mut self, cx: &mut Context<Self>) {
        let previous = self.symbol_hover.take();
        let had_hover = previous.is_some();
        let had_subscriptions = !self.symbol_hover_subscriptions.is_empty();
        self.symbol_hover_subscriptions.clear();
        if let Some(hover) = previous
            && let Some(entity) = self.row_lines.get(&hover.line).cloned()
        {
            entity.update(cx, |source_line, cx| {
                source_line.set_symbol_hover_range(None, cx);
            });
        }
        if had_hover || had_subscriptions {
            cx.notify();
        }
    }

    /// Invalidates hover geometry after any viewport scroll without forgetting the held modifier.
    pub(super) fn handle_viewport_scroll(&mut self, cx: &mut Context<Self>) {
        self.clear_symbol_hover(cx);
        self.last_pointer_position = None;
        self.emit_viewport_invalidated_if_changed();
    }

    /// Queues `PaneItemEvent::ViewportInvalidated` only when the viewport signature
    /// (visible top line, horizontal scroll offset, document revision) actually changed.
    ///
    /// This suppresses duplicate events on identical no-op frames while still catching
    /// every real scroll, edit, or row eviction that would orphan a viewport-anchored
    /// overlay (DefinitionPicker / DefinitionNotFound) over the wrong line.
    pub(super) fn emit_viewport_invalidated_if_changed(&mut self) {
        let signature = (
            self.visible_top_line(),
            self.horizontal_scroll_px.to_bits(),
            self.document.revision(),
        );
        if self.last_viewport_signature == Some(signature) {
            return;
        }
        self.last_viewport_signature = Some(signature);
        self.queue_pane_event(PaneItemEvent::ViewportInvalidated {
            item_id: self.item_id,
        });
    }

    /// Clears all pointer-dependent state when the editor row or window loses focus.
    pub(super) fn handle_editor_blur(&mut self, cx: &mut Context<Self>) {
        self.clear_symbol_hover(cx);
        self.last_pointer_position = None;
        self.last_pointer_pressed = false;
        self.link_modifier_active = false;
        cx.notify();
    }

    /// Installs window-activation and document-event observers for immediate hover cleanup.
    pub(super) fn ensure_symbol_hover_window_subscription(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.symbol_hover_event_subscription.is_none() {
            self.symbol_hover_event_subscription = Some(cx.subscribe_self(|this, event, cx| {
                if matches!(
                    event,
                    SourceSurfaceEvent::ContentChanged { .. } | SourceSurfaceEvent::Reloaded
                ) {
                    this.clear_symbol_hover(cx);
                    this.last_pointer_position = None;
                    // Content revision changed: anchored overlays must dismiss because
                    // their anchor line geometry may have shifted underneath them.
                    this.emit_viewport_invalidated_if_changed();
                }
            }));
        }
        if self.symbol_hover_window_subscription.is_some() {
            return;
        }
        self.symbol_hover_window_subscription =
            Some(cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.handle_editor_blur(cx);
                }
            }));
    }

    /// Drops stale hover state before painting after edits, row eviction, or window deactivation.
    pub(super) fn reconcile_symbol_hover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_symbol_hover_window_subscription(window, cx);
        if !window.is_window_active() {
            if self.symbol_hover.is_some()
                || self.link_modifier_active
                || self.last_pointer_position.is_some()
            {
                self.handle_editor_blur(cx);
            }
            return;
        }
        if self.on_ctrl_click.is_some() {
            self.link_modifier_active = false;
            self.clear_symbol_hover(cx);
            return;
        }
        self.clear_stale_symbol_hover(cx);
    }

    /// Clears hover whose document revision or mounted row is no longer current.
    pub(super) fn clear_stale_symbol_hover(&mut self, cx: &mut Context<Self>) {
        let stale = self.symbol_hover.as_ref().is_some_and(|hover| {
            hover.revision != self.document.revision() || !self.row_lines.contains_key(&hover.line)
        });
        if stale {
            self.clear_symbol_hover(cx);
            self.last_pointer_position = None;
        }
    }

    /// Re-hit-tests a resting pointer on modifier transitions and clears immediately on release.
    pub(super) fn handle_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.on_ctrl_click.is_some() {
            self.link_modifier_active = false;
            self.clear_symbol_hover(cx);
            return;
        }
        let active = event.modifiers.control || event.modifiers.platform;
        self.link_modifier_active = active;
        if !active {
            self.clear_symbol_hover(cx);
            return;
        }
        let Some(position) = self.last_pointer_position else {
            self.clear_symbol_hover(cx);
            return;
        };
        let pressed = self.last_pointer_pressed;
        self.refresh_symbol_hover(position, event.modifiers, pressed, window, cx);
    }

    /// Tracks the latest pointer and refreshes modifier-hover only when no button is held.
    pub(super) fn handle_symbol_hover_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_pointer_pressed = event.pressed_button.is_some();
        self.refresh_symbol_hover(
            event.position,
            event.modifiers,
            event.pressed_button.is_some(),
            window,
            cx,
        );
    }

    /// Records button release without re-hovering the origin row after a definition click.
    pub(super) fn handle_symbol_hover_mouse_up(&mut self) {
        self.last_pointer_pressed = false;
    }

    /// Clears painted feedback as soon as the pointer leaves the source viewport.
    pub(super) fn handle_symbol_hover_mouse_exit(
        &mut self,
        event: &MouseExitEvent,
        cx: &mut Context<Self>,
    ) {
        self.last_pointer_pressed = event.pressed_button.is_some();
        self.clear_symbol_hover(cx);
        self.last_pointer_position = None;
    }

    /// Reconciles one pointer sample with strict row, identifier, and shaped-bounds hit-testing.
    fn refresh_symbol_hover(
        &mut self,
        position: Point<Pixels>,
        modifiers: Modifiers,
        pressed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_pointer_position = Some(position);
        if self.on_ctrl_click.is_some() {
            self.link_modifier_active = false;
            self.clear_symbol_hover(cx);
            return;
        }
        self.link_modifier_active = modifiers.control || modifiers.platform;
        if !self.link_modifier_active
            || pressed
            || self.is_pointer_drag_active()
            || !window.is_window_active()
        {
            self.clear_symbol_hover(cx);
            return;
        }
        let Some(hit) = self.hit_test_navigable_identifier(position, window, cx) else {
            self.clear_symbol_hover(cx);
            return;
        };
        let changed = self.symbol_hover.as_ref().is_none_or(|hover| {
            hover.line != hit.line
                || hover.range != hit.identifier.range
                || hover.symbol != hit.identifier.name
                || hover.revision != self.document.revision()
        });
        if !changed {
            if let Some(hover) = self.symbol_hover.as_mut() {
                hover.anchor = hit.anchor;
            }
            return;
        }

        self.clear_symbol_hover(cx);
        let Some(entity) = self.row_lines.get(&hit.line).cloned() else {
            return;
        };
        let range = hit.identifier.range.clone();
        entity.update(cx, |source_line, cx| {
            source_line.set_symbol_hover_range(Some(range), cx);
        });
        self.symbol_hover = Some(ActiveSymbolHover {
            line: hit.line,
            range: hit.identifier.range,
            symbol: hit.identifier.name,
            anchor: hit.anchor,
            revision: self.document.revision(),
        });
        self.install_symbol_hover_subscriptions(&entity, window, cx);
        cx.notify();
    }

    /// Uses row events for synchronous edit cleanup and focus events for editor-blur cleanup.
    fn install_symbol_hover_subscriptions(
        &mut self,
        entity: &Entity<SourceLine>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.symbol_hover_subscriptions.clear();
        let edit = cx.subscribe(entity, |this, _, event, cx| {
            if matches!(event, SourceLineEvent::Edited { .. }) {
                this.clear_symbol_hover(cx);
                this.last_pointer_position = None;
            }
        });
        let focus_handle = entity
            .read(cx)
            .host_input_focus_handle()
            .cloned()
            .unwrap_or_else(|| entity.read(cx).focus_handle(cx));
        let blur = cx.on_blur(&focus_handle, window, |this, _, cx| {
            this.handle_editor_blur(cx);
        });
        let release = cx.observe_release(entity, |this, _, cx| {
            this.clear_symbol_hover(cx);
            this.last_pointer_position = None;
        });
        self.symbol_hover_subscriptions = vec![edit, blur, release];
    }
}
