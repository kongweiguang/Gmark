// @author kongweiguang

//! Close the workflow (deduplicate by `DocumentId`), persist the state machine, and perform unit tests for the gate that does not support UTF-8 encoding conversion.

use std::error::Error;
use std::path::PathBuf;
use std::time::Duration;

use gmark_application::{
    AUTO_SAVE_IDLE_DELAY, AutoSaveEligibility, AutoSaveScheduleInput, AutoSaveTriggerInput,
    CloseTargetScope, CloseWorkflowPhase, CloseWorkflowState, CloseWorkflowStep,
    DirtyDocumentCandidate, EncodingConversionDecision, EncodingConversionGate,
    ExternalConflictDecision, PersistencePhase, PersistenceWorkflowState, WorkflowTransitionError,
};
use gmark_config::AutoSavePreference;
use gmark_document_core::TextEncoding;
use gmark_document_runtime::DocumentId;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

#[test]
fn close_workflow_deduplicates_dirty_documents_across_panes_and_saves_once_each() -> TestResult {
    let doc_a = DocumentId::new();
    let doc_b = DocumentId::new();
    let path_a = PathBuf::from("a.md");
    let path_b = PathBuf::from("b.md");

    // Pane 1 and Pane 2 both have shared dirty document A open, and Pane 2 also has dirty document B open.
    let mut workflow = CloseWorkflowState::begin(
        CloseTargetScope::Window,
        vec![
            DirtyDocumentCandidate {
                document_id: doc_a,
                display_name: "a.md".to_owned(),
                file_path: Some(path_a.clone()),
                pane_id: 1,
                tab_id: 10,
                owned_leases: 1,
                total_leases: 2,
                encoding: TextEncoding::Utf8 { bom: false },
                has_external_conflict: false,
            },
            DirtyDocumentCandidate {
                document_id: doc_a,
                display_name: "a.md".to_owned(),
                file_path: Some(path_a.clone()),
                pane_id: 2,
                tab_id: 20,
                owned_leases: 1,
                total_leases: 2,
                encoding: TextEncoding::Utf8 { bom: false },
                has_external_conflict: false,
            },
            DirtyDocumentCandidate {
                document_id: doc_b,
                display_name: "b.md".to_owned(),
                file_path: Some(path_b.clone()),
                pane_id: 2,
                tab_id: 21,
                owned_leases: 1,
                total_leases: 1,
                encoding: TextEncoding::Utf8 { bom: false },
                has_external_conflict: false,
            },
        ],
    );

    assert_eq!(workflow.dirty_documents().len(), 2);
    assert_eq!(workflow.dirty_documents()[0].document_id, doc_a);
    assert_eq!(workflow.dirty_documents()[0].pane_ids, vec![1, 2]);
    assert_eq!(workflow.dirty_documents()[0].tab_ids, vec![10, 20]);
    assert_eq!(workflow.dirty_documents()[0].owned_leases, 2);
    assert!(workflow.dirty_documents()[0].can_discard_safely());
    assert_eq!(
        workflow.initial_step(),
        CloseWorkflowStep::PromptUser { dirty_count: 2 }
    );

    let step1 = workflow.choose_save_all()?;
    assert_eq!(
        step1,
        CloseWorkflowStep::ExecuteSave {
            document_id: doc_a,
            target_path: path_a,
            convert_to_utf8: false,
        }
    );

    let step2 = workflow.mark_current_saved()?;
    assert_eq!(
        step2,
        CloseWorkflowStep::ExecuteSave {
            document_id: doc_b,
            target_path: path_b,
            convert_to_utf8: false,
        }
    );

    let done = workflow.mark_current_saved()?;
    assert_eq!(done, CloseWorkflowStep::CloseReady);
    assert_eq!(workflow.saved_documents(), &[doc_a, doc_b]);
    assert_eq!(
        workflow.phase(),
        CloseWorkflowPhase::Completed { should_close: true }
    );
    Ok(())
}

#[test]
fn close_workflow_gates_untitled_external_conflict_and_non_utf8_encoding() -> TestResult {
    let untitled_legacy = DocumentId::new();
    let mut workflow = CloseWorkflowState::begin(
        CloseTargetScope::Pane { pane_id: 1 },
        vec![DirtyDocumentCandidate {
            document_id: untitled_legacy,
            display_name: "legacy.md".to_owned(),
            file_path: None,
            pane_id: 1,
            tab_id: 1,
            owned_leases: 1,
            total_leases: 2,
            encoding: TextEncoding::Legacy("GBK".to_owned()),
            has_external_conflict: true,
        }],
    );

    assert!(!workflow.dirty_documents()[0].can_discard_safely());
    assert_eq!(
        workflow.choose_save_all()?,
        CloseWorkflowStep::PromptSaveAs {
            document_id: untitled_legacy,
            display_name: "legacy.md".to_owned(),
        }
    );

    // The path is empty, so it must be rejected.
    assert_eq!(
        workflow.provide_save_as_path(PathBuf::new()),
        Err(WorkflowTransitionError::EmptyTargetPath)
    );

    let target = PathBuf::from("saved-legacy.md");
    assert_eq!(
        workflow.provide_save_as_path(target.clone())?,
        CloseWorkflowStep::PromptExternalConflict {
            document_id: untitled_legacy,
            target_path: target.clone(),
        }
    );

    // Even after confirming the overwrite conflict, it is still necessary to perform a non-UTF-8 encoding conversion for the gate.
    assert_eq!(
        workflow.resolve_external_conflict(ExternalConflictDecision::OverwriteDisk)?,
        CloseWorkflowStep::PromptEncodingConversion {
            document_id: untitled_legacy,
            target_path: target.clone(),
            encoding: TextEncoding::Legacy("GBK".to_owned()),
        }
    );

    // If you decide to keep the original encoding, please retain the encoding metadata and proceed with the writing process.
    assert_eq!(
        workflow.confirm_encoding_conversion(EncodingConversionDecision::KeepOriginalEncoding)?,
        CloseWorkflowStep::ExecuteSave {
            document_id: untitled_legacy,
            target_path: target,
            convert_to_utf8: false,
        }
    );
    assert_eq!(
        workflow.dirty_documents()[0].encoding,
        TextEncoding::Legacy("GBK".to_owned())
    );

    // If the disk write operation fails, do not close the window under any circumstances.
    let failed = workflow.mark_current_failed("disk full")?;
    assert_eq!(
        failed,
        CloseWorkflowStep::Aborted {
            reason: "disk full".to_owned(),
        }
    );
    assert_eq!(
        workflow.phase(),
        CloseWorkflowPhase::Completed {
            should_close: false,
        }
    );
    Ok(())
}

#[test]
fn encoding_conversion_gate_blocks_non_utf8_until_confirmed() -> TestResult {
    assert!(!EncodingConversionGate::requires_confirmation(
        &TextEncoding::Utf8 { bom: false }
    ));
    assert!(!EncodingConversionGate::requires_confirmation(
        &TextEncoding::Utf8 { bom: true }
    ));
    assert!(EncodingConversionGate::requires_confirmation(
        &TextEncoding::Utf16Le
    ));
    assert!(EncodingConversionGate::requires_confirmation(
        &TextEncoding::Utf16Be
    ));
    assert!(EncodingConversionGate::requires_confirmation(
        &TextEncoding::Legacy("GB18030".to_owned())
    ));

    let path = PathBuf::from("gbk.md");
    let mut state = PersistenceWorkflowState::default();
    let phase = state.begin_save(
        Some(path.clone()),
        TextEncoding::Legacy("GBK".to_owned()),
        false,
    )?;
    assert_eq!(
        phase,
        &PersistencePhase::AwaitingEncodingConversion {
            target_path: path.clone(),
            source_encoding: TextEncoding::Legacy("GBK".to_owned()),
        }
    );
    // It is not possible to call complete_write before the encoding conversion is confirmed.
    assert!(matches!(
        state.complete_write(),
        Err(WorkflowTransitionError::InvalidPhase { .. })
    ));

    let writing = state.resolve_encoding_conversion(EncodingConversionDecision::ConvertToUtf8)?;
    assert_eq!(
        writing,
        &PersistencePhase::Writing {
            target_path: path.clone(),
            convert_to_utf8: true,
            is_save_as: false,
        }
    );

    let completed = state.complete_write()?;
    assert_eq!(
        completed,
        &PersistencePhase::Completed {
            saved_path: path,
            converted_to_utf8: true,
        }
    );
    Ok(())
}

#[test]
fn persistence_workflow_handles_save_as_conflict_and_external_conflict() -> TestResult {
    let occupied_id = DocumentId::new();
    let occupied_path = PathBuf::from("open.md");
    let free_path = PathBuf::from("free.md");

    let mut state = PersistenceWorkflowState::default();
    state.begin_save_as(TextEncoding::Utf8 { bom: false })?;
    let conflict = state.submit_save_as_target(occupied_path.clone(), Some(occupied_id))?;
    assert_eq!(
        conflict,
        &PersistencePhase::AwaitingSaveAsConflict {
            target_path: occupied_path.clone(),
            occupied_document_id: occupied_id,
        }
    );

    // After the path is re-selected, the system can proceed with writing operations normally.
    assert_eq!(
        state.repick_save_as_path()?,
        &PersistencePhase::AwaitingSaveAsPath
    );
    assert_eq!(
        state.submit_save_as_target(free_path.clone(), None)?,
        &PersistencePhase::Writing {
            target_path: free_path.clone(),
            convert_to_utf8: false,
            is_save_as: true,
        }
    );
    state.complete_write()?;

    // It also supports using ReloadFromDisk when external conflicts occur.
    state.begin_save(Some(free_path), TextEncoding::Utf8 { bom: false }, true)?;
    assert_eq!(
        state.resolve_external_conflict(ExternalConflictDecision::ReloadFromDisk)?,
        &PersistencePhase::ReloadRequested
    );
    Ok(())
}

#[test]
fn auto_save_eligibility_enforces_idle_delay_and_safety_guards() {
    assert_eq!(AUTO_SAVE_IDLE_DELAY, Duration::from_secs(1));

    let schedule_ok = AutoSaveScheduleInput {
        preference: AutoSavePreference::AfterDelay,
        has_file_path: true,
        recovered_session: false,
        external_file_conflict: false,
        has_source_commit_error: false,
    };
    assert!(AutoSaveEligibility::can_schedule(schedule_ok));
    assert!(!AutoSaveEligibility::can_schedule(AutoSaveScheduleInput {
        external_file_conflict: true,
        ..schedule_ok
    }));

    let trigger_ok = AutoSaveTriggerInput {
        preference: AutoSavePreference::AfterDelay,
        is_document_dirty: true,
        has_file_path: true,
        recovered_session: false,
        external_file_conflict: false,
        pending_save: false,
        pending_save_as: false,
        save_in_flight: false,
        has_active_ime_composition: false,
        has_source_commit_error: false,
    };
    assert!(AutoSaveEligibility::can_trigger(trigger_ok));
    assert!(!AutoSaveEligibility::can_trigger(AutoSaveTriggerInput {
        has_active_ime_composition: true,
        ..trigger_ok
    }));
    assert!(!AutoSaveEligibility::can_trigger(AutoSaveTriggerInput {
        save_in_flight: true,
        ..trigger_ok
    }));
}
