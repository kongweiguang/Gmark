// @author kongweiguang

//! 自动保存延迟常量与纯资格判定规则。

use std::time::Duration;

use gmark_config::AutoSavePreference;

/// 符合条件的脏文档在编辑静止后触发自动保存的默认间隔。
pub const AUTO_SAVE_IDLE_DELAY: Duration = Duration::from_secs(1);

/// 决定是否挂载自动保存防抖定时器所需的状态快照。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoSaveScheduleInput {
    pub preference: AutoSavePreference,
    pub has_file_path: bool,
    pub recovered_session: bool,
    pub external_file_conflict: bool,
    pub has_source_commit_error: bool,
}

/// 自动保存定时器到期前的二次复核输入快照。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoSaveTriggerInput {
    pub preference: AutoSavePreference,
    pub is_document_dirty: bool,
    pub has_file_path: bool,
    pub recovered_session: bool,
    pub external_file_conflict: bool,
    pub pending_save: bool,
    pub pending_save_as: bool,
    pub save_in_flight: bool,
    pub has_active_ime_composition: bool,
    pub has_source_commit_error: bool,
}

/// 自动保存资格判定门面；供工作台与壳层统一复用。
#[derive(Clone, Copy, Debug, Default)]
pub struct AutoSaveEligibility;

impl AutoSaveEligibility {
    /// 判断一次编辑是否允许启动自动保存防抖计时。
    pub fn can_schedule(input: AutoSaveScheduleInput) -> bool {
        can_schedule_auto_save(input)
    }

    /// 定时器到期时二次确认是否仍满足安全落盘条件（规避 IME 组合中、冲突与并发保存）。
    pub fn can_trigger(input: AutoSaveTriggerInput) -> bool {
        can_trigger_auto_save(input)
    }
}

/// 判断一次文档编辑是否允许预约自动保存定时器。
pub fn can_schedule_auto_save(input: AutoSaveScheduleInput) -> bool {
    input.preference == AutoSavePreference::AfterDelay
        && input.has_file_path
        && !input.recovered_session
        && !input.external_file_conflict
        && !input.has_source_commit_error
}

/// 定时器到期前二次校验自动保存资格，防止外部冲突、恢复态或 IME 组合期间静默写入。
pub fn can_trigger_auto_save(input: AutoSaveTriggerInput) -> bool {
    input.preference == AutoSavePreference::AfterDelay
        && input.is_document_dirty
        && input.has_file_path
        && !input.recovered_session
        && !input.external_file_conflict
        && !input.pending_save
        && !input.pending_save_as
        && !input.save_in_flight
        && !input.has_active_ime_composition
        && !input.has_source_commit_error
}
