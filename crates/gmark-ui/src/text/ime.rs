// @author kongweiguang

//! Unified native IME composition state machine shared by `TextInput` and `SourceLine`.
//!
//! Stages preedit text virtually on top of the immutable baseline fragment until the
//! platform reports an explicit [`CompositionEnd`] terminal event. Never substitutes
//! unconfirmed preedit text when cancellation or finish-rejection occurs.

use std::borrow::Cow;
use std::ops::Range;

use gpui::{CompositionEnd, SharedString, UTF16Selection, Window};

pub use super::ime_codec::{
    clamp_ime_range, clamp_ime_range_preserving_direction, sanitize_single_line_text,
    utf8_range_to_utf16, utf8_to_utf16, utf16_range_to_utf8, utf16_to_utf8,
};

/// Identifies which text surface owns an active native IME composition.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ImeCompositionOwner {
    /// Single-line `TextInput` control.
    TextInput,
    /// Shared source-code line surface.
    SourceLine,
    /// Named extension surface for specialized hosts.
    Custom(SharedString),
}

/// Directional selection captured when composition begins so cancellation can restore it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImeOriginalSelection {
    /// Normalized UTF-8 byte range (`start <= end`).
    pub range: Range<usize>,
    /// True when the caret was at `range.start`.
    pub reversed: bool,
}

/// Active native composition session pinned to a baseline slice of the underlying text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImeComposition {
    /// Surface that opened the composition session.
    pub owner: ImeCompositionOwner,
    /// Baseline byte range in the underlying text replaced by the session.
    pub replacement_range: Range<usize>,
    /// Immutable snapshot of `base_text[replacement_range]` used to detect stale rebases.
    pub baseline_fragment: String,
    /// Result fragments already confirmed by the OS before the terminal event arrives.
    pub committed_prefix: String,
    /// Currently marked unconfirmed preedit string.
    pub preedit: String,
    /// Whether at least one preedit update arrived.
    pub has_preedit_update: bool,
    /// Whether at least one confirmed OS result arrived via `replace_text_in_range`.
    pub has_confirmed_result: bool,
    /// Caret or selection inside `preedit` in UTF-8 bytes (may be reversed: `start > end`).
    pub selection_in_preedit: Range<usize>,
    /// Original selection snapshot prior to composition start.
    pub original_selection: ImeOriginalSelection,
    /// Marks the window between publishing the final result and clearing the session.
    pub result_committed: bool,
}

/// Input arguments bundled for [`ImeCompositionState::stage_preedit`].
#[derive(Clone, Debug)]
pub struct ImePreeditRequest<'a> {
    pub owner: ImeCompositionOwner,
    pub base_text: &'a str,
    pub selection: ImeOriginalSelection,
    pub range_utf16: Option<Range<usize>>,
    pub new_text: &'a str,
    pub selected_range_utf16: Option<Range<usize>>,
    pub sanitize_newlines: bool,
}

/// Result of attempting to stage a native preedit update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImeStageOutcome {
    /// Preedit was staged and the surface should repaint.
    Staged,
    /// Implicit platform preedit (e.g. macOS `setMarkedText("")`) was cancelled without mutating text.
    CancelledImplicit {
        restore_selection: Option<ImeOriginalSelection>,
    },
    /// Composition baseline diverged and was rejected until the terminal callback.
    RejectedStale,
    /// Session is already rejecting events until `composition_ended`.
    Ignored,
}

/// Disposition returned by [`ImeCompositionState::commit_result`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImeCommitOutcome {
    /// No active composition owns this insertion; caller should perform normal editing.
    NotActive,
    /// Explicit session (`composition_started`..`composition_ended`) buffered the confirmed text.
    Buffered,
    /// Implicit session (e.g. macOS `NSTextInputClient::insertText` after `setMarkedText`) must commit immediately.
    CommitImmediately {
        replacement_range: Range<usize>,
        text: String,
    },
    /// Composition was stale or already rejected; drop the incoming text.
    Rejected,
}

/// Terminal disposition returned by [`ImeCompositionState::end`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImeEndOutcome {
    /// Final confirmed OS text should be committed over `replacement_range`.
    Committed {
        replacement_range: Range<usize>,
        text: String,
    },
    /// Composition ended without confirmed text; restore the original selection.
    Cancelled {
        restore_selection: Option<ImeOriginalSelection>,
    },
    /// Composition had been rejected as stale before termination.
    Rejected,
}

/// Result of issuing [`Window::finish_ime_composition`] through the unified gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImeFinishRequest {
    /// Platform accepted the finish request; caller must wait for `composition_ended`.
    Queued,
    /// No active composition was pending on the platform or local state.
    NotActive,
    /// Platform rejected or failed to finish while local composition remains active;
    /// caller should emit finish-failed and keep staged candidate text intact.
    Failed,
}

/// Reusable IME state machine embedded by GPUI text surfaces.
#[derive(Clone, Debug, Default)]
pub struct ImeCompositionState {
    active: Option<ImeComposition>,
    awaiting_end: bool,
    reject_until_end: bool,
    /// `true` when the host platform explicitly opened the session via `composition_started`
    /// (Windows IMM / explicit lifecycle); `false` for marked-text-only platforms like macOS `NSTextInputClient`.
    explicit_session: bool,
    compat_marked_range: Option<Range<usize>>,
}

impl ImeCompositionState {
    /// Creates an idle IME state with no active composition.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` whenever a composition is active, awaiting its terminal callback, or draining a stale rejection.
    #[must_use]
    pub fn has_active_ime_composition(&self) -> bool {
        self.awaiting_end || self.active.is_some() || self.reject_until_end
    }

    /// Returns `true` if incoming platform mutations must be dropped until `composition_ended`.
    #[must_use]
    pub fn is_rejecting_until_end(&self) -> bool {
        self.reject_until_end
    }

    /// Returns the owner of the currently staged composition, if any.
    #[must_use]
    pub fn owner(&self) -> Option<&ImeCompositionOwner> {
        self.active.as_ref().map(|session| &session.owner)
    }

    /// Returns the active composition snapshot for diagnostics or coordinate mapping.
    #[must_use]
    pub fn active(&self) -> Option<&ImeComposition> {
        self.active.as_ref()
    }

    /// Captures the owner and baseline at native `composition_started` so result-only IMEs preserve selection.
    pub fn begin(
        &mut self,
        owner: ImeCompositionOwner,
        base_text: &str,
        selection: ImeOriginalSelection,
    ) -> bool {
        if self.reject_until_end {
            return false;
        }
        if let Some(active) = self.active.as_ref() {
            if active.owner == owner && baseline_matches(base_text, active) {
                self.explicit_session = true;
                self.awaiting_end = true;
                return false;
            }
            self.explicit_session = true;
            self.reject_stale();
            return true;
        }
        let Some(session) = new_session(owner, base_text, selection.clone(), selection.range)
        else {
            return false;
        };
        self.active = Some(session);
        self.explicit_session = true;
        self.awaiting_end = true;
        true
    }

    /// Stages unconfirmed preedit text without mutating the underlying text buffer.
    pub fn stage_preedit(&mut self, request: ImePreeditRequest<'_>) -> ImeStageOutcome {
        if self.reject_until_end {
            return ImeStageOutcome::Ignored;
        }
        let preedit = if request.sanitize_newlines {
            sanitize_single_line_text(request.new_text)
        } else {
            request.new_text.to_owned()
        };
        if !self.explicit_session && !cfg!(target_os = "windows") && preedit.is_empty() {
            let restore_selection = self.active.take().map(|session| session.original_selection);
            self.awaiting_end = false;
            self.compat_marked_range = None;
            return if restore_selection.is_some() {
                ImeStageOutcome::CancelledImplicit { restore_selection }
            } else {
                ImeStageOutcome::Ignored
            };
        }
        let selection_in_preedit = request
            .selected_range_utf16
            .as_ref()
            .map(|range| utf16_range_to_utf8(&preedit, range))
            .unwrap_or_else(|| preedit.len()..preedit.len());

        if let Some(active) = self.active.as_ref() {
            if active.owner != request.owner || !baseline_matches(request.base_text, active) {
                self.reject_stale();
                return ImeStageOutcome::RejectedStale;
            }
        } else {
            let replacement_range = request
                .range_utf16
                .as_ref()
                .map(|range| utf16_range_to_utf8(request.base_text, range))
                .unwrap_or_else(|| request.selection.range.clone());
            let Some(session) = new_session(
                request.owner,
                request.base_text,
                request.selection,
                replacement_range,
            ) else {
                return ImeStageOutcome::Ignored;
            };
            self.active = Some(session);
            if cfg!(target_os = "windows") {
                self.explicit_session = true;
            }
        }

        if let Some(session) = self.active.as_mut() {
            session.preedit = preedit;
            session.has_preedit_update = true;
            session.selection_in_preedit =
                clamp_ime_range_preserving_direction(&session.preedit, selection_in_preedit);
            session.result_committed = false;
        }
        self.awaiting_end = true;
        ImeStageOutcome::Staged
    }

    /// Appends a confirmed result in explicit sessions or finishes immediately for implicit sessions
    /// (macOS `NSTextInputClient` commits via `insertText` without emitting `composition_ended`).
    pub fn commit_result(
        &mut self,
        base_text: &str,
        result_text: &str,
        sanitize_newlines: bool,
    ) -> ImeCommitOutcome {
        let Some(active) = self.active.as_ref() else {
            return ImeCommitOutcome::NotActive;
        };
        if self.reject_until_end || active.result_committed {
            return ImeCommitOutcome::Rejected;
        }
        if !baseline_matches(base_text, active) {
            self.reject_stale();
            return ImeCommitOutcome::Rejected;
        }
        let sanitized = if sanitize_newlines {
            sanitize_single_line_text(result_text)
        } else {
            result_text.to_owned()
        };
        if !self.explicit_session && !cfg!(target_os = "windows") {
            let Some(mut session) = self.active.take() else {
                return ImeCommitOutcome::NotActive;
            };
            self.awaiting_end = false;
            self.compat_marked_range = None;
            session.committed_prefix.push_str(&sanitized);
            return ImeCommitOutcome::CommitImmediately {
                replacement_range: session.replacement_range,
                text: session.committed_prefix,
            };
        }
        if let Some(session) = self.active.as_mut() {
            session.committed_prefix.push_str(&sanitized);
            session.has_confirmed_result = true;
            session.preedit.clear();
            session.selection_in_preedit = 0..0;
        }
        ImeCommitOutcome::Buffered
    }

    /// Finalizes the active composition on `composition_ended(CompositionEnd)`.
    ///
    /// Confirmed prefixes are still published even if the platform subsequently cancels remaining preedit;
    /// unconfirmed preedit is never substituted as a commit.
    pub fn end(&mut self, end: CompositionEnd, base_text: &str) -> ImeEndOutcome {
        let was_rejecting = self.reject_until_end;
        let session = self.active.take();
        self.compat_marked_range = None;
        self.reject_until_end = false;
        self.awaiting_end = false;
        self.explicit_session = false;

        if was_rejecting {
            return ImeEndOutcome::Rejected;
        }

        let Some(session) = session else {
            return match end {
                CompositionEnd::Committed | CompositionEnd::Cancelled => ImeEndOutcome::Cancelled {
                    restore_selection: None,
                },
            };
        };

        if session.has_confirmed_result && !session.committed_prefix.is_empty() {
            if baseline_matches(base_text, &session) {
                return ImeEndOutcome::Committed {
                    replacement_range: session.replacement_range,
                    text: session.committed_prefix,
                };
            }
            return ImeEndOutcome::Rejected;
        }

        ImeEndOutcome::Cancelled {
            restore_selection: Some(session.original_selection),
        }
    }

    /// Rejects staged preedit locally; explicit sessions ignore remaining callbacks until `composition_ended`,
    /// whereas implicit sessions reset immediately so marked-text-only platforms never deadlock.
    pub fn reject_stale(&mut self) -> Option<ImeOriginalSelection> {
        let restore = self.active.take().map(|session| session.original_selection);
        self.compat_marked_range = None;
        if self.explicit_session || cfg!(target_os = "windows") {
            self.reject_until_end = true;
            self.awaiting_end = true;
        } else {
            self.reject_until_end = false;
            self.awaiting_end = false;
        }
        restore
    }

    /// Clears non-session compatibility marked range or cancels an implicit marked-text session (macOS `unmarkText`);
    /// explicit sessions still terminate strictly on `composition_ended`.
    pub fn unmark_compat(&mut self) -> Option<ImeOriginalSelection> {
        if self.reject_until_end {
            return None;
        }
        if !self.explicit_session && !cfg!(target_os = "windows") {
            self.compat_marked_range = None;
            if let Some(session) = self.active.take() {
                self.awaiting_end = false;
                return Some(session.original_selection);
            }
            return None;
        }
        if self.active.is_none() {
            self.compat_marked_range = None;
        }
        None
    }

    /// Requests native completion through [`Window::finish_ime_composition`] while enforcing terminal-state safety.
    #[must_use]
    pub fn request_finish(&self, window: &Window) -> ImeFinishRequest {
        if !self.has_active_ime_composition() {
            return ImeFinishRequest::NotActive;
        }
        match window.finish_ime_composition() {
            Ok(true) => ImeFinishRequest::Queued,
            Ok(false) | Err(_) => ImeFinishRequest::Failed,
        }
    }

    /// Projects the virtual visible text shown during active composition, borrowing `base_text` when idle.
    #[must_use]
    pub fn visible_text<'a>(&self, base_text: &'a str) -> Cow<'a, str> {
        let Some(session) = self.active.as_ref().filter(|session| {
            !session.result_committed
                && (session.has_preedit_update || session.has_confirmed_result)
        }) else {
            return Cow::Borrowed(base_text);
        };
        splice_ime_text(base_text, session).map_or(Cow::Borrowed(base_text), Cow::Owned)
    }

    /// Maps a UTF-8 byte range in `base_text` into the virtual visible text coordinates during composition.
    #[must_use]
    pub fn visible_range(&self, base_text: &str, range: Range<usize>) -> Range<usize> {
        let Some(session) = self.active.as_ref().filter(|session| {
            !session.result_committed
                && (session.has_preedit_update || session.has_confirmed_result)
        }) else {
            return range;
        };
        if !baseline_matches(base_text, session)
            || range.start > range.end
            || range.end > base_text.len()
            || !base_text.is_char_boundary(range.start)
            || !base_text.is_char_boundary(range.end)
        {
            return range;
        }
        let replacement = &session.replacement_range;
        let inserted_len = session
            .committed_prefix
            .len()
            .saturating_add(session.preedit.len());
        let map_after = |offset: usize| {
            replacement
                .start
                .saturating_add(inserted_len)
                .saturating_add(offset.saturating_sub(replacement.end))
        };
        if range.end <= replacement.start {
            range
        } else if range.start >= replacement.end {
            map_after(range.start)..map_after(range.end)
        } else {
            let start = range.start.min(replacement.start);
            let end = if range.end > replacement.end {
                map_after(range.end)
            } else {
                replacement.start.saturating_add(inserted_len)
            };
            start..end
        }
    }

    /// Returns the UTF-8 byte range of unconfirmed preedit inside `visible_text`, if non-empty.
    #[must_use]
    pub fn marked_range(&self) -> Option<Range<usize>> {
        if let Some(session) = self.active.as_ref() {
            if session.result_committed || session.preedit.is_empty() {
                return None;
            }
            let start = session
                .replacement_range
                .start
                .saturating_add(session.committed_prefix.len());
            return Some(start..start.saturating_add(session.preedit.len()));
        }
        self.compat_marked_range.clone()
    }

    /// Returns the render-time selection `(range, reversed)` in virtual visible-text coordinates.
    #[must_use]
    pub fn render_selection(&self) -> Option<(Range<usize>, bool)> {
        let session = self.active.as_ref().filter(|session| {
            !session.result_committed
                && (session.has_preedit_update || session.has_confirmed_result)
        })?;
        let start = session
            .replacement_range
            .start
            .saturating_add(session.committed_prefix.len());
        let anchor = start.saturating_add(session.selection_in_preedit.start);
        let focus = start.saturating_add(session.selection_in_preedit.end);
        Some((anchor.min(focus)..anchor.max(focus), anchor > focus))
    }

    /// Returns the UTF-16 selection in visible-text coordinates for `EntityInputHandler::selected_text_range`.
    #[must_use]
    pub fn selected_text_range_utf16(
        &self,
        base_text: &str,
        fallback_range: Range<usize>,
        fallback_reversed: bool,
    ) -> Option<UTF16Selection> {
        if self.reject_until_end {
            return None;
        }
        let visible = self.visible_text(base_text);
        let (range, reversed) = self
            .render_selection()
            .unwrap_or((fallback_range, fallback_reversed));
        let normalized = clamp_ime_range(visible.as_ref(), range);
        Some(UTF16Selection {
            range: utf8_range_to_utf16(visible.as_ref(), &normalized),
            reversed,
        })
    }

    /// Returns the UTF-16 marked range in visible-text coordinates for `EntityInputHandler::marked_text_range`.
    #[must_use]
    pub fn marked_text_range_utf16(&self, base_text: &str) -> Option<Range<usize>> {
        if self.reject_until_end {
            return None;
        }
        let marked = self.marked_range()?;
        let visible = self.visible_text(base_text);
        Some(utf8_range_to_utf16(visible.as_ref(), &marked))
    }
}

fn new_session(
    owner: ImeCompositionOwner,
    base_text: &str,
    original_selection: ImeOriginalSelection,
    replacement_range: Range<usize>,
) -> Option<ImeComposition> {
    let replacement_range = clamp_ime_range(base_text, replacement_range);
    let baseline_fragment = base_text.get(replacement_range.clone())?.to_owned();
    Some(ImeComposition {
        owner,
        replacement_range,
        baseline_fragment,
        committed_prefix: String::new(),
        preedit: String::new(),
        has_preedit_update: false,
        has_confirmed_result: false,
        selection_in_preedit: 0..0,
        original_selection,
        result_committed: false,
    })
}

fn baseline_matches(base_text: &str, session: &ImeComposition) -> bool {
    base_text
        .get(session.replacement_range.clone())
        .is_some_and(|fragment| fragment == session.baseline_fragment.as_str())
}

fn splice_ime_text(base: &str, session: &ImeComposition) -> Option<String> {
    if !baseline_matches(base, session) {
        return None;
    }
    let mut visible = String::with_capacity(
        base.len()
            .saturating_sub(session.baseline_fragment.len())
            .saturating_add(session.committed_prefix.len())
            .saturating_add(session.preedit.len()),
    );
    visible.push_str(base.get(..session.replacement_range.start)?);
    visible.push_str(&session.committed_prefix);
    visible.push_str(&session.preedit);
    visible.push_str(base.get(session.replacement_range.end..)?);
    Some(visible)
}
