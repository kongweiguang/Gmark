// @author kongweiguang

//! Real CSV/TSV delimited-table `DerivedProjectionProvider` and snapshot (BUG-10 fix).
//!
//! Builds a bounded `DelimitedWindowProjection` populated with real parsed headers, record counts,
//! cell display values, and exact record `SourceLocator` byte ranges via `DelimitedIndex`.

use std::any::Any;
use std::sync::Arc;

use gmark_document_core::{
    DEFAULT_DELIMITED_COLUMN_WINDOW, DEFAULT_DELIMITED_ROW_WINDOW, DelimitedCellProjection,
    DelimitedWindowProjection, DerivedProjectionProvider, DerivedProjectionRequest,
    DerivedProjectionSnapshot, DerivedProjectionStatus, DocumentSnapshot, DocumentViewId,
    ProjectionCancellation, ProjectionError, SourceLocator, ViewDescriptor, ViewFormat,
};
use gmark_paged_document::{DelimitedIndex, DelimitedIndexOptions, SearchCancellation};

use super::{read_bounded_bytes, validate_projection_request};

/// Real structured snapshot emitted by [`DelimitedTableProjectionProvider`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelimitedTableProjectionSnapshot {
    pub document_epoch: u64,
    pub revision: u64,
    pub generation: u64,
    pub delimiter: u8,
    pub headers: Arc<[Arc<str>]>,
    pub record_count: u64,
    pub column_count: usize,
    pub window: DelimitedWindowProjection,
    pub truncated: bool,
    locators: Vec<SourceLocator>,
}

impl DelimitedTableProjectionSnapshot {
    /// Returns the bounded cell window materialized by this snapshot.
    #[must_use]
    pub fn window(&self) -> &DelimitedWindowProjection {
        &self.window
    }

    /// Returns parsed column headers.
    #[must_use]
    pub fn headers(&self) -> &[Arc<str>] {
        &self.headers
    }
}

impl DerivedProjectionSnapshot for DelimitedTableProjectionSnapshot {
    fn document_epoch(&self) -> u64 {
        self.document_epoch
    }

    fn revision(&self) -> u64 {
        self.revision
    }

    fn generation(&self) -> u64 {
        self.generation
    }

    fn status(&self) -> DerivedProjectionStatus {
        if self.truncated {
            DerivedProjectionStatus::LimitExceeded
        } else {
            DerivedProjectionStatus::Ready
        }
    }

    fn source_locators(&self) -> &[SourceLocator] {
        &self.locators
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Real projection provider for CSV (`b','`) and TSV (`b'\t'`) delimited tables.
pub struct DelimitedTableProjectionProvider {
    descriptor: ViewDescriptor,
    delimiter: u8,
}

impl DelimitedTableProjectionProvider {
    /// Creates a provider configured with `delimiter` (`b','` for CSV, `b'\t'` for TSV).
    #[must_use]
    pub fn new(delimiter: u8) -> Self {
        Self {
            descriptor: ViewDescriptor {
                id: DocumentViewId::delimited_table(),
                label: Arc::from("Delimited Table"),
                icon: Arc::from("table"),
                supported_formats: Arc::from([ViewFormat::Delimited]),
                available: true,
                read_only: false,
                max_items: Some(DEFAULT_DELIMITED_ROW_WINDOW * DEFAULT_DELIMITED_COLUMN_WINDOW),
            },
            delimiter,
        }
    }

    /// Convenience constructor for CSV (`b','`).
    #[must_use]
    pub fn csv() -> Self {
        Self::new(b',')
    }

    /// Convenience constructor for TSV (`b'\t'`).
    #[must_use]
    pub fn tsv() -> Self {
        Self::new(b'\t')
    }
}

impl Default for DelimitedTableProjectionProvider {
    fn default() -> Self {
        Self::csv()
    }
}

impl DerivedProjectionProvider for DelimitedTableProjectionProvider {
    fn descriptor(&self) -> &ViewDescriptor {
        &self.descriptor
    }

    fn build(
        &self,
        document: &dyn DocumentSnapshot,
        request: &DerivedProjectionRequest,
        cancellation: &dyn ProjectionCancellation,
    ) -> Result<Arc<dyn DerivedProjectionSnapshot>, ProjectionError> {
        let range = validate_projection_request(document, request, cancellation)?;
        let (bytes, bytes_truncated) = read_bounded_bytes(document, range.clone(), cancellation)?;
        let (snapshot_bytes, bom_offset): (Arc<[u8]>, u64) =
            if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
                (Arc::from(&bytes[3..]), 3)
            } else {
                (bytes.into(), 0)
            };
        let content_start = range.start.saturating_add(bom_offset);
        let options = DelimitedIndexOptions {
            delimiter: self.delimiter,
            ..DelimitedIndexOptions::default()
        };
        let search_cancel = SearchCancellation::default();
        if cancellation.is_cancelled() {
            return Err(ProjectionError::Cancelled);
        }
        let index =
            DelimitedIndex::build_snapshot_cancellable(snapshot_bytes, options, &search_cancel)
                .map_err(|err| ProjectionError::Build(err.to_string()))?;
        if cancellation.is_cancelled() {
            return Err(ProjectionError::Cancelled);
        }

        let headers: Vec<Arc<str>> = index
            .headers()
            .iter()
            .map(|header| Arc::from(header.as_str()))
            .collect();
        let column_count = index.column_count();
        let record_count = index.record_count();

        let col_end = column_count.min(DEFAULT_DELIMITED_COLUMN_WINDOW);
        let max_cells = request.item_limit.max(1);
        let max_rows_by_budget = max_cells
            .checked_div(col_end)
            .map_or(DEFAULT_DELIMITED_ROW_WINDOW, |rows| {
                rows.clamp(1, DEFAULT_DELIMITED_ROW_WINDOW)
            });
        let row_limit = (record_count as usize).min(max_rows_by_budget);

        let records = index
            .read_records_columns(0, row_limit, 0..col_end)
            .map_err(|err| ProjectionError::Build(err.to_string()))?;

        let mut cells = Vec::with_capacity(records.len().saturating_mul(col_end));
        let mut locators = Vec::with_capacity(records.len().saturating_add(1));

        if let Ok(Some(header_rec)) = index.read_header() {
            locators.push(SourceLocator::new(
                content_start.saturating_add(header_rec.byte_range.start)
                    ..content_start.saturating_add(header_rec.byte_range.end),
            ));
        }

        for rec in &records {
            let rec_locator = SourceLocator::new(
                content_start.saturating_add(rec.byte_range.start)
                    ..content_start.saturating_add(rec.byte_range.end),
            );
            locators.push(rec_locator.clone());
            for (col_idx, value) in rec.fields.iter().enumerate() {
                cells.push(DelimitedCellProjection {
                    record_index: rec.record_index,
                    column_index: col_idx,
                    source: rec_locator.clone(),
                    display_value: Arc::from(value.as_str()),
                });
            }
        }

        let truncated =
            bytes_truncated || (row_limit as u64) < record_count || col_end < column_count;
        let window = DelimitedWindowProjection {
            record_range: 0..records.len() as u64,
            column_range: 0..col_end,
            cells: cells.into(),
        };

        Ok(Arc::new(DelimitedTableProjectionSnapshot {
            document_epoch: request.document_epoch,
            revision: request.revision,
            generation: request.generation,
            delimiter: self.delimiter,
            headers: headers.into(),
            record_count,
            column_count,
            window,
            truncated,
            locators,
        }))
    }
}
