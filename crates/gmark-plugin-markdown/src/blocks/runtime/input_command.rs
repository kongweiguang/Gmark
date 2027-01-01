// @author kongweiguang

use super::*;
use crate::blocks::BlockInputCommand;

impl Block {
    /// Normal editing actions cannot use the IME RESULT channel; the same intention will still be executed after the original owner reaches a final state.
    pub fn guard_input_command(
        &mut self,
        command: BlockInputCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.is_read_only() && command != BlockInputCommand::SelectAll {
            return true;
        }
        if !self.defer_input_command_if_composing(command, cx) {
            return false;
        }
        if !matches!(window.finish_ime_composition(), Ok(true)) {
            cx.emit(BlockEvent::ImeCompositionFinishFailed);
        }
        true
    }

    /// Only the original entities can replay local actions; document cross-blocks and table selections are processed by the Editor in advance.
    pub fn replay_input_command(
        &mut self,
        command: BlockInputCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gmark_ui::actions::*;
        match command {
            BlockInputCommand::Cut => self.on_cut(&Cut, window, cx),
            BlockInputCommand::Paste => self.on_paste(&Paste, window, cx),
            BlockInputCommand::PasteAsPlainText => {
                self.on_paste_as_plain_text(&PasteAsPlainText, window, cx)
            }
            BlockInputCommand::Delete => self.on_delete(&Delete, window, cx),
            BlockInputCommand::DeleteBack => self.on_delete_back(&DeleteBack, window, cx),
            BlockInputCommand::WordDeleteBack => {
                self.on_word_delete_back(&WordDeleteBack, window, cx)
            }
            BlockInputCommand::WordDeleteForward => {
                self.on_word_delete_forward(&WordDeleteForward, window, cx)
            }
            BlockInputCommand::SelectAll => self.on_select_all(&SelectAll, window, cx),
        }
    }
}
