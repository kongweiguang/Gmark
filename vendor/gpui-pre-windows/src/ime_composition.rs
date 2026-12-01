// GMark input lifecycle patch: @author kongweiguang

use std::collections::VecDeque;
use std::sync::OnceLock;

use gpui::{CompositionEnd, PlatformInputHandler};

#[derive(Default)]
pub(crate) struct WindowsImeComposition {
    active: bool,
    result_received: bool,
    generation: usize,
    finish_request_pending: bool,
    pub(crate) owner: Option<PlatformInputHandler>,
    duplicate_char_units: VecDeque<u16>,
    insert_char_preedit: Vec<char>,
    insert_char_caret: usize,
    pending_insert_char_surrogate: Option<u16>,
}

impl WindowsImeComposition {
    /// Identifies the current native session so opt-in diagnostics can correlate asynchronous messages.
    pub(crate) fn generation(&self) -> usize {
        self.generation
    }

    /// Exposes only whether a native finish request has an active Windows session to complete.
    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    /// Pins one input target for the native composition until a single terminal event arrives.
    pub(crate) fn begin(&mut self, owner: Option<PlatformInputHandler>) -> bool {
        if self.active {
            return false;
        }

        self.generation = self.generation.wrapping_add(1).max(1);
        self.active = true;
        self.result_received = false;
        self.finish_request_pending = false;
        self.owner = owner;
        self.duplicate_char_units.clear();
        self.clear_insert_char_preedit();
        true
    }

    /// Inserts a Windows UTF-16 composition unit into replaceable preedit without committing it.
    pub(crate) fn insert_composition_character(
        &mut self,
        unit: u16,
        no_move_caret: bool,
    ) -> Option<(String, usize)> {
        let mut decoded = Vec::with_capacity(2);
        if (0xD800..=0xDBFF).contains(&unit) {
            if self.pending_insert_char_surrogate.take().is_some() {
                decoded.push(('\u{FFFD}', true));
            }
            self.pending_insert_char_surrogate = Some(unit);
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            let character = self
                .pending_insert_char_surrogate
                .take()
                .map(|high| {
                    let scalar = 0x1_0000
                        + (((u32::from(high) - 0xD800) << 10) | (u32::from(unit) - 0xDC00));
                    char::from_u32(scalar).unwrap_or('\u{FFFD}')
                })
                .unwrap_or('\u{FFFD}');
            decoded.push((character, !no_move_caret));
        } else {
            if self.pending_insert_char_surrogate.take().is_some() {
                decoded.push(('\u{FFFD}', true));
            }
            if let Some(character) = char::from_u32(u32::from(unit)).filter(|ch| !ch.is_control()) {
                decoded.push((character, !no_move_caret));
            }
        }

        if decoded.is_empty() {
            return None;
        }

        for (character, move_caret) in decoded {
            let cursor = self.insert_char_caret.min(self.insert_char_preedit.len());
            self.insert_char_preedit.insert(cursor, character);
            self.insert_char_caret = cursor + if move_caret { 1 } else { 0 };
        }

        let caret_utf16 = self
            .insert_char_preedit
            .iter()
            .take(self.insert_char_caret)
            .map(|character| character.len_utf16())
            .sum();
        Some((
            self.insert_char_preedit.iter().copied().collect(),
            caret_utf16,
        ))
    }

    /// Seeds later CS_INSERTCHAR updates from the authoritative IMM composition string.
    pub(crate) fn set_insert_char_preedit(&mut self, text: &str, caret_utf16: Option<usize>) {
        self.insert_char_preedit = text.chars().collect();
        self.pending_insert_char_surrogate = None;
        let target = caret_utf16.unwrap_or_else(|| text.encode_utf16().count());
        let mut offset = 0;
        self.insert_char_caret = self
            .insert_char_preedit
            .iter()
            .take_while(|character| {
                let next = offset + character.len_utf16();
                if next <= target {
                    offset = next;
                    true
                } else {
                    false
                }
            })
            .count();
    }

    /// Clears provisional text whenever authoritative result or terminal state replaces it.
    fn clear_insert_char_preedit(&mut self) {
        self.insert_char_preedit.clear();
        self.insert_char_caret = 0;
        self.pending_insert_char_surrogate = None;
    }

    /// Accepts each native result notification until the OS ends the composition session.
    pub(crate) fn can_receive_result(&self) -> bool {
        self.active
    }

    /// Queues one finish attempt per composition generation and reports whether it needs posting.
    pub(crate) fn queue_finish_request(&mut self) -> Option<(usize, bool)> {
        if !self.active {
            return None;
        }
        if self.finish_request_pending {
            return Some((self.generation, false));
        }

        self.finish_request_pending = true;
        Some((self.generation, true))
    }

    /// Checks that an asynchronously posted request still belongs to the current composition.
    pub(crate) fn has_finish_request(&self, generation: usize) -> bool {
        self.active && self.finish_request_pending && self.generation == generation
    }

    /// Makes a rejected request retryable without ending or replacing the staged composition.
    pub(crate) fn reject_finish_request(&mut self, generation: usize) -> bool {
        if !self.has_finish_request(generation) {
            return false;
        }
        self.finish_request_pending = false;
        true
    }

    /// Records delivered result text and queues its compatibility units without losing earlier chunks.
    pub(crate) fn record_result(&mut self, text: &str) {
        if self.active {
            self.result_received = true;
            self.finish_request_pending = false;
            self.duplicate_char_units.extend(text.encode_utf16());
            self.clear_insert_char_preedit();
        }
    }

    /// Consumes a matching compatibility character emitted after the explicit IME result.
    pub(crate) fn consume_duplicate_char(&mut self, unit: u16) -> bool {
        match self.duplicate_char_units.front().copied() {
            Some(expected) if expected == unit => {
                self.duplicate_char_units.pop_front();
                true
            }
            Some(_) => {
                self.duplicate_char_units.clear();
                false
            }
            None => false,
        }
    }

    /// Drops unpaired compatibility characters before a later ordinary key is translated.
    pub(crate) fn clear_duplicate_chars(&mut self) {
        self.duplicate_char_units.clear();
    }

    /// Ends the active session and returns its pinned owner with an idempotent terminal outcome.
    pub(crate) fn finish(&mut self) -> Option<(Option<PlatformInputHandler>, CompositionEnd)> {
        if !self.active {
            return None;
        }

        self.active = false;
        self.finish_request_pending = false;
        self.clear_insert_char_preedit();
        let end = if self.result_received {
            CompositionEnd::Committed
        } else {
            CompositionEnd::Cancelled
        };
        self.result_received = false;
        Some((self.owner.take(), end))
    }
}

/// Emits opt-in Windows IME metadata without adding a per-message environment lookup.
pub(crate) fn trace_ime(event: std::fmt::Arguments<'_>) {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    if *ENABLED
        .get_or_init(|| std::env::var_os("GMARK_IME_TRACE").is_some_and(|value| value == "1"))
    {
        eprintln!("[gmark-ime] {event}");
    }
}

#[cfg(test)]
mod ime_composition_tests {
    use super::WindowsImeComposition;
    use gpui::CompositionEnd;

    #[test]
    /// Ensures provisional CS_INSERTCHAR text still cancels unless a result string is delivered.
    fn cancellation_terminal_is_idempotent() {
        let mut session = WindowsImeComposition::default();
        assert!(session.begin(None));
        assert_eq!(
            session.insert_composition_character('x' as u16, false),
            Some(("x".to_owned(), 1))
        );
        assert_eq!(
            session.finish().map(|(_, end)| end),
            Some(CompositionEnd::Cancelled)
        );
        assert_eq!(session.finish().map(|(_, end)| end), None);
    }

    #[test]
    /// Verifies that any accepted result commits the terminal state and allows later result events.
    fn commit_terminal_requires_delivered_result() {
        let mut session = WindowsImeComposition::default();
        assert!(session.begin(None));
        assert!(session.can_receive_result());
        assert_eq!(
            session.insert_composition_character('x' as u16, false),
            Some(("x".to_owned(), 1))
        );
        session.record_result("中文");
        assert!(session.can_receive_result());
        assert_eq!(
            session.finish().map(|(_, end)| end),
            Some(CompositionEnd::Committed)
        );
        assert_eq!(session.finish().map(|(_, end)| end), None);
    }

    #[test]
    /// Keeps supplementary characters valid while tracking the Windows caret in UTF-16 units.
    fn inserted_composition_surrogates_are_buffered_and_malformed_units_are_replaced() {
        let mut session = WindowsImeComposition::default();
        assert!(session.begin(None));
        assert_eq!(session.insert_composition_character(0xD83D, false), None);
        assert_eq!(
            session.insert_composition_character(0xDE00, false),
            Some(("😀".to_owned(), 2))
        );
        session.record_result("确认前缀");
        session.set_insert_char_preedit("候选", Some(1));
        assert_eq!(
            session.insert_composition_character('!' as u16, false),
            Some(("候!选".to_owned(), 2))
        );

        session.set_insert_char_preedit("A😀B", Some(1));
        assert_eq!(
            session.insert_composition_character('x' as u16, true),
            Some(("Ax😀B".to_owned(), 1))
        );

        session.set_insert_char_preedit("", None);
        assert_eq!(session.insert_composition_character(0xD800, false), None);
        assert_eq!(
            session.insert_composition_character('x' as u16, false),
            Some(("\u{FFFD}x".to_owned(), 2))
        );
        assert_eq!(
            session.insert_composition_character(0xDC00, false),
            Some(("\u{FFFD}x\u{FFFD}".to_owned(), 3))
        );
    }

    #[test]
    /// Prepares a result-only session at START and rejects duplicate START callback opportunities.
    fn result_only_session_starts_before_result_and_ends_once() {
        let mut session = WindowsImeComposition::default();
        assert!(session.begin(None));
        assert!(session.is_active());
        assert!(session.can_receive_result());
        assert!(!session.begin(None));
        session.record_result("即刻提交");
        assert_eq!(
            session.finish().map(|(_, end)| end),
            Some(CompositionEnd::Committed)
        );
        assert_eq!(session.finish().map(|(_, end)| end), None);
    }

    #[test]
    /// Preserves every distinct native result chunk and its trailing character suppression units.
    fn multiple_result_chunks_are_delivered_within_one_session() {
        let mut session = WindowsImeComposition::default();
        assert!(session.begin(None));
        for result in ["你好", "世界"] {
            assert!(session.can_receive_result());
            session.record_result(result);
        }
        for unit in "你好世界".encode_utf16() {
            assert!(session.consume_duplicate_char(unit));
        }
        assert!(!session.consume_duplicate_char('世' as u16));
        assert_eq!(
            session.finish().map(|(_, end)| end),
            Some(CompositionEnd::Committed)
        );
    }

    #[test]
    /// Verifies that only the matching trailing UTF-16 units are suppressed.
    fn duplicate_ime_characters_are_consumed_once() {
        let mut session = WindowsImeComposition::default();
        assert!(session.begin(None));
        session.record_result("中");
        assert!(session.consume_duplicate_char('中' as u16));
        assert!(!session.consume_duplicate_char('中' as u16));
    }

    #[test]
    /// Verifies retries retain the same owner while stale posted requests cannot target a new session.
    fn rejected_finish_request_can_retry_without_crossing_sessions() {
        let mut session = WindowsImeComposition::default();
        assert!(session.begin(None));
        let (generation, should_post) = session.queue_finish_request().expect("active session");
        assert!(should_post);
        assert_eq!(session.queue_finish_request(), Some((generation, false)));
        assert!(session.reject_finish_request(generation));
        assert_eq!(session.queue_finish_request(), Some((generation, true)));
        assert!(session.finish().is_some());
        assert!(session.begin(None));
        assert!(!session.has_finish_request(generation));
    }
}
