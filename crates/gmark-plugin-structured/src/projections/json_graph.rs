// @author kongweiguang

//! JSON Graph `DerivedProjectionProvider` backed by `crate::json_graph_model::JsonGraphProvider`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::json_graph_model::{
    DEFAULT_JSON_GRAPH_ITEM_LIMIT, JsonGraphError, JsonGraphProvider, JsonGraphRequest,
    JsonGraphRoot, SourceLocator as JsonSourceLocator,
};
use gmark_document_core::{
    DerivedProjectionProvider, DerivedProjectionRequest, DerivedProjectionSnapshot,
    DocumentSnapshot, DocumentViewId, ProjectionCancellation, ProjectionError, ViewDescriptor,
    ViewFormat,
};

/// Shared per-(epoch, generation) focus-root override map for subgraph zooming.
pub type JsonFocusedRoots = Arc<Mutex<HashMap<(u64, u64), JsonGraphRoot>>>;

/// Backend-agnostic JSON Graph projection provider producing real `JsonGraphSnapshot`s.
pub struct JsonGraphProjectionProvider {
    descriptor: ViewDescriptor,
    focused_roots: JsonFocusedRoots,
}

impl JsonGraphProjectionProvider {
    /// Constructs a JSON Graph provider sharing `focused_roots` for optional subgraph focus.
    #[must_use]
    pub fn new(focused_roots: JsonFocusedRoots) -> Self {
        Self {
            descriptor: ViewDescriptor {
                id: DocumentViewId::json_graph(),
                label: Arc::from("JSON Graph"),
                icon: Arc::from("graph"),
                supported_formats: Arc::from([ViewFormat::Json]),
                available: true,
                // Edits always go through revision-checked Source transactions.
                read_only: false,
                max_items: Some(DEFAULT_JSON_GRAPH_ITEM_LIMIT),
            },
            focused_roots,
        }
    }

    /// Returns a handle to the focused-roots map so UI can drill into subtrees.
    #[must_use]
    pub fn focused_roots(&self) -> &JsonFocusedRoots {
        &self.focused_roots
    }
}

impl Default for JsonGraphProjectionProvider {
    fn default() -> Self {
        Self::new(Arc::new(Mutex::new(HashMap::new())))
    }
}

impl DerivedProjectionProvider for JsonGraphProjectionProvider {
    fn descriptor(&self) -> &ViewDescriptor {
        &self.descriptor
    }

    fn build(
        &self,
        document: &dyn DocumentSnapshot,
        request: &DerivedProjectionRequest,
        cancellation: &dyn ProjectionCancellation,
    ) -> Result<Arc<dyn DerivedProjectionSnapshot>, ProjectionError> {
        let json_request = JsonGraphRequest {
            document_epoch: request.document_epoch,
            revision: request.revision,
            generation: request.generation,
            root: self
                .focused_roots
                .lock()
                .ok()
                .and_then(|mut roots| roots.remove(&(request.document_epoch, request.generation)))
                .or_else(|| {
                    request.root.as_ref().map(|root| {
                        JsonGraphRoot::new(JsonSourceLocator::new(root.range.clone()), "$", "$")
                    })
                }),
            item_limit: request.item_limit,
        };
        let snapshot = JsonGraphProvider
            .build(document, &json_request, cancellation)
            .map_err(map_json_graph_error)?;
        Ok(Arc::new(snapshot))
    }
}

fn map_json_graph_error(error: JsonGraphError) -> ProjectionError {
    match error {
        JsonGraphError::Cancelled => ProjectionError::Cancelled,
        JsonGraphError::SourceChanged => ProjectionError::SourceChanged,
        JsonGraphError::InvalidRange { start, end, len } => {
            ProjectionError::InvalidSourceRange { start, end, len }
        }
        JsonGraphError::RangeTooLarge => ProjectionError::Build("source range is too large".into()),
        JsonGraphError::InvalidJson { offset, message } => {
            ProjectionError::InvalidJson { offset, message }
        }
        JsonGraphError::Read(error) => ProjectionError::Build(error.to_string()),
    }
}
