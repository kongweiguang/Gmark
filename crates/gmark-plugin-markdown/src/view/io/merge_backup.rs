// @author kongweiguang

use super::MarkdownView;

impl MarkdownView {
    /// 将自动合并前本地快照写成独立可重放的恢复日志，使崩溃或重开后仍能找回
    /// 合并前版本；正文恢复主日志随后继续记录合并后的脏内容。
    pub(super) fn write_merge_backup_journal(&mut self) {
        self.clear_merge_backup_journal();
        let Some(recovery_dir) = self.recovery_dir.clone() else {
            return;
        };
        let backup = self
            .document
            .handle()
            .lock()
            .ok()
            .and_then(|mut controller| controller.take_external_merge_backup());
        let Some(backup) = backup else {
            return;
        };
        let Some(format) = backup.source_format.clone() else {
            return;
        };
        let Ok(bytes) = backup.read_all() else {
            return;
        };
        let Ok(source) = String::from_utf8(bytes) else {
            return;
        };
        let file_path = self.file_path.clone().or_else(|| {
            let path = backup.identity.canonical_path.clone();
            (!path.as_os_str().is_empty()).then_some(path)
        });
        match gmark_document_runtime::ResidentRecoveryJournal::create_formatted(
            &recovery_dir,
            file_path,
            source,
            format,
        ) {
            Ok(journal) => {
                let mut journal = journal.with_format_id("markdown");
                match journal.persist_initial_base() {
                    Ok(()) => self.merge_backup_journal = Some(journal.path().to_path_buf()),
                    Err(error) => {
                        eprintln!("markdown merge recovery backup write failed: {error}")
                    }
                }
            }
            Err(error) => {
                eprintln!("markdown merge recovery backup create failed: {error}")
            }
        }
    }

    /// 清理已不再需要的合并前恢复副本，避免保存/丢弃后留下陈旧恢复会话。
    pub(super) fn clear_merge_backup_journal(&mut self) {
        if let Some(path) = self.merge_backup_journal.take()
            && let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("markdown merge recovery backup cleanup failed: {error}");
        }
    }
}
