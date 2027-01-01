// @author kongweiguang

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::lexer::{escape_pointer_segment, token_offset};
use super::model::{
    CandidateKey, ContainerKind, ContainerState, Frame, NodeBuild, ParentContext, ProjectedItem,
    Token,
};
use super::*;
use crate::json_graph_model::{
    JsonGraphEdge, JsonGraphEdgeKind, JsonGraphError, JsonGraphField, JsonGraphItemId,
    JsonGraphNode, JsonGraphProjection, JsonValueKind, SourceLocator,
};

impl<'a> GraphParser<'a> {
    pub(super) fn new(
        document: &'a dyn DocumentSnapshot,
        range: std::ops::Range<u64>,
        item_limit: usize,
        cancellation: &'a dyn CancellationSignal,
        root_path: String,
        root_label: String,
    ) -> Result<Self, JsonGraphError> {
        Ok(Self {
            cursor: SnapshotCursor::new(document, range, cancellation),
            item_limit,
            next_sequence: 0,
            truncated: false,
            items: BTreeMap::new(),
            item_keys: HashMap::new(),
            worst_key: None,
            cancellation,
            root_path,
            root_label,
        })
    }

    pub(super) fn parse(mut self) -> Result<JsonGraphProjection, JsonGraphError> {
        self.cursor.skip_utf8_bom()?;
        let first = self.next_token()?;
        let mut frames = Vec::new();
        let mut root_complete = false;
        let root_path = self.root_path.clone();
        let root_label = self.root_label.clone();
        self.consume_value(first, None, root_path, root_label, &mut frames)?;
        if frames.is_empty() {
            root_complete = true;
        }

        while !root_complete {
            if self.cancellation.is_cancelled() {
                return Err(JsonGraphError::Cancelled);
            }
            let (frame_depth, need_key, need_scalar, state_kind) = match frames.last() {
                Some(frame) => {
                    let child_depth = frame.depth.saturating_add(1);
                    let kind = match frame.state {
                        ContainerState::ObjectKeyOrEnd { allow_end } => (0u8, allow_end),
                        ContainerState::ObjectColon => (1u8, false),
                        ContainerState::ObjectValue => (2u8, false),
                        ContainerState::ObjectCommaOrEnd => (3u8, false),
                        ContainerState::ArrayValueOrEnd { allow_end } => (4u8, allow_end),
                        ContainerState::ArrayCommaOrEnd => (5u8, false),
                    };
                    (
                        frame.depth,
                        self.can_admit(child_depth, 0),
                        self.can_admit(child_depth, 1),
                        kind,
                    )
                }
                None => {
                    return Err(
                        self.invalid(self.cursor.position(), "unexpected token after root value")
                    );
                }
            };

            // Object keys/array items that can no longer be admitted beyond item_limit go directly through zero-allocation fast-skip,
            // keeping only parent container child_count statistics, syntax validation, and cancellation responsiveness.
            match state_kind {
                (0, allow_end) if !need_key => {
                    self.cursor.skip_whitespace()?;
                    let pos = self.cursor.position();
                    match self.cursor.peek()? {
                        Some(b'}') if allow_end => {
                            let _ = self.cursor.bump()?;
                            self.finish_frame(&mut frames, self.cursor.position())?;
                        }
                        Some(b'"') => {
                            let _ = self.cursor.bump()?;
                            self.skip_string(pos)?;
                            self.cursor.skip_whitespace()?;
                            if self.cursor.bump()? != Some(b':') {
                                return Err(self.invalid(
                                    self.cursor.position().saturating_sub(1),
                                    "unexpected JSON token",
                                ));
                            }
                            self.truncated = true;
                            let parent_id = frames.last().map(|f| f.node_id.clone());
                            if let Some(is_container) = self.skip_value_returning_is_container()?
                                && is_container
                                && let Some(pid) = parent_id.as_ref()
                            {
                                self.increment_child_count(pid);
                            }
                            if let Some(frame) = frames.last_mut() {
                                frame.state = ContainerState::ObjectCommaOrEnd;
                            }
                        }
                        None => return Err(self.invalid(pos, "unexpected end of JSON")),
                        Some(_) => return Err(self.invalid(pos, "unexpected JSON token")),
                    }
                    root_complete = frames.is_empty();
                    continue;
                }
                (4, allow_end) if !need_key => {
                    self.cursor.skip_whitespace()?;
                    let pos = self.cursor.position();
                    match self.cursor.peek()? {
                        Some(b']') if allow_end => {
                            let _ = self.cursor.bump()?;
                            self.finish_frame(&mut frames, self.cursor.position())?;
                        }
                        None => return Err(self.invalid(pos, "unexpected end of JSON")),
                        Some(_) => {
                            self.truncated = true;
                            let parent_id = frames.last().map(|f| f.node_id.clone());
                            if let Some(is_container) = self.skip_value_returning_is_container()?
                                && is_container
                                && let Some(pid) = parent_id.as_ref()
                            {
                                self.increment_child_count(pid);
                            }
                            if let Some(frame) = frames.last_mut() {
                                frame.next_ordinal += 1;
                                frame.state = ContainerState::ArrayCommaOrEnd;
                            }
                        }
                    }
                    root_complete = frames.is_empty();
                    continue;
                }
                (2, _) if !need_scalar => {
                    self.cursor.skip_whitespace()?;
                    let pos = self.cursor.position();
                    match self.cursor.peek()? {
                        Some(b'{' | b'[') => {
                            // Containers at the same depth take priority over scalars, but this container is still parsed normally.
                        }
                        None => return Err(self.invalid(pos, "unexpected end of JSON")),
                        Some(_) => {
                            self.truncated = true;
                            let _ = self.skip_value_returning_is_container()?;
                            if let Some(frame) = frames.last_mut() {
                                frame.pending_key = None;
                                frame.next_ordinal += 1;
                                frame.state = ContainerState::ObjectCommaOrEnd;
                            }
                            root_complete = frames.is_empty();
                            continue;
                        }
                    }
                }
                (4, allow_end) if !need_scalar => {
                    self.cursor.skip_whitespace()?;
                    let pos = self.cursor.position();
                    match self.cursor.peek()? {
                        Some(b']') if allow_end => {
                            let _ = self.cursor.bump()?;
                            self.finish_frame(&mut frames, self.cursor.position())?;
                            root_complete = frames.is_empty();
                            continue;
                        }
                        Some(b'{' | b'[') => {
                            // Containers at the same depth take priority over scalars, but this container is still parsed normally.
                        }
                        None => return Err(self.invalid(pos, "unexpected end of JSON")),
                        Some(_) => {
                            self.truncated = true;
                            let _ = self.skip_value_returning_is_container()?;
                            if let Some(frame) = frames.last_mut() {
                                frame.next_ordinal += 1;
                                frame.state = ContainerState::ArrayCommaOrEnd;
                            }
                            root_complete = frames.is_empty();
                            continue;
                        }
                    }
                }
                _ => {
                    let _ = frame_depth;
                }
            }

            let token = self.next_token()?;
            let Some(frame) = frames.last_mut() else {
                return Err(
                    self.invalid(self.cursor.position(), "unexpected token after root value")
                );
            };
            match (&mut frame.state, token) {
                (ContainerState::ObjectKeyOrEnd { allow_end }, Token::ObjectEnd(end))
                    if *allow_end =>
                {
                    self.finish_frame(&mut frames, end)?;
                }
                (ContainerState::ObjectKeyOrEnd { .. }, Token::String(key)) => {
                    frame.pending_key = Some(key);
                    frame.state = ContainerState::ObjectColon;
                }
                (ContainerState::ObjectColon, Token::Colon(_)) => {
                    frame.state = ContainerState::ObjectValue;
                }
                (ContainerState::ObjectValue, value) => {
                    let Some(key) = frame.pending_key.take() else {
                        return Err(JsonGraphError::InvalidJson {
                            offset: token_offset(&value),
                            message: "object value has no key".to_owned(),
                        });
                    };
                    let ordinal = frame.next_ordinal;
                    let label = key.display.clone();
                    let child_path = format!(
                        "{}/{}#{}",
                        frame.path,
                        escape_pointer_segment(&key.display),
                        ordinal
                    );
                    let parent = ParentContext {
                        id: frame.node_id.clone(),
                        depth: frame.depth,
                        kind: frame.kind,
                    };
                    frame.next_ordinal += 1;
                    frame.state = ContainerState::ObjectCommaOrEnd;
                    self.consume_value(value, Some(parent), child_path, label, &mut frames)?;
                }
                (ContainerState::ObjectCommaOrEnd, Token::Comma(_)) => {
                    frame.state = ContainerState::ObjectKeyOrEnd { allow_end: false };
                }
                (ContainerState::ObjectCommaOrEnd, Token::ObjectEnd(end)) => {
                    self.finish_frame(&mut frames, end)?;
                }
                (ContainerState::ArrayValueOrEnd { allow_end }, Token::ArrayEnd(end))
                    if *allow_end =>
                {
                    self.finish_frame(&mut frames, end)?;
                }
                (ContainerState::ArrayValueOrEnd { .. }, value) => {
                    let ordinal = frame.next_ordinal;
                    let parent = ParentContext {
                        id: frame.node_id.clone(),
                        depth: frame.depth,
                        kind: frame.kind,
                    };
                    let child_path = format!("{}/{}", frame.path, ordinal);
                    frame.next_ordinal += 1;
                    frame.state = ContainerState::ArrayCommaOrEnd;
                    self.consume_value(
                        value,
                        Some(parent),
                        child_path,
                        format!("[{ordinal}]"),
                        &mut frames,
                    )?;
                }
                (ContainerState::ArrayCommaOrEnd, Token::Comma(_)) => {
                    frame.state = ContainerState::ArrayValueOrEnd { allow_end: false };
                }
                (ContainerState::ArrayCommaOrEnd, Token::ArrayEnd(end)) => {
                    self.finish_frame(&mut frames, end)?;
                }
                (_, Token::Eof(offset)) => {
                    return Err(self.invalid(offset, "unexpected end of JSON"));
                }
                (_, token) => {
                    return Err(self.invalid(token_offset(&token), "unexpected JSON token"));
                }
            }
            root_complete = frames.is_empty();
        }
        match self.next_token()? {
            Token::Eof(_) => {}
            token => return Err(self.invalid(token_offset(&token), "trailing content after JSON")),
        }

        let mut fields = HashMap::<JsonGraphItemId, Vec<JsonGraphField>>::new();
        for item in self.items.values() {
            if let ProjectedItem::Field { parent, field } = item {
                fields
                    .entry(parent.clone())
                    .or_default()
                    .push(field.clone());
            }
        }
        let selected_nodes = self
            .items
            .values()
            .filter_map(|item| match item {
                ProjectedItem::Node(node) => Some(node),
                ProjectedItem::Field { .. } => None,
            })
            .collect::<Vec<_>>();
        let selected_ids = selected_nodes
            .iter()
            .map(|node| node.id.clone())
            .collect::<HashSet<_>>();
        let edges = selected_nodes
            .iter()
            .filter_map(|node| {
                let parent = node.parent.as_ref()?;
                let kind = node.edge_kind?;
                selected_ids.contains(parent).then(|| JsonGraphEdge {
                    id: JsonGraphItemId::new(format!(
                        "edge:{}->{}",
                        parent.as_str(),
                        node.id.as_str()
                    )),
                    from: parent.clone(),
                    to: node.id.clone(),
                    parent_port: JsonGraphItemId::new(format!("port:{}", node.id.as_str())),
                    source: SourceLocator::new(node.source.clone()),
                    kind,
                    label: node.edge_label.clone(),
                })
            })
            .collect::<Vec<_>>();
        let nodes = selected_nodes
            .into_iter()
            .map(|node| JsonGraphNode {
                id: node.id.clone(),
                json_path: node.json_path.clone(),
                source: SourceLocator::new(node.source.clone()),
                kind: node.kind,
                label: node.label.clone(),
                fields: node
                    .root_field
                    .iter()
                    .cloned()
                    .chain(fields.remove(&node.id).unwrap_or_default())
                    .collect::<Vec<_>>()
                    .into(),
                child_count: node.child_count,
            })
            .collect::<Vec<_>>();
        Ok(JsonGraphProjection {
            nodes: nodes.into(),
            edges: edges.into(),
            truncated: self.truncated,
        })
    }

    fn consume_value(
        &mut self,
        token: Token,
        parent: Option<ParentContext>,
        path: String,
        label: String,
        frames: &mut Vec<Frame>,
    ) -> Result<(), JsonGraphError> {
        match token {
            Token::ObjectStart(start) => {
                self.start_container(ContainerKind::Object, start, parent, path, label, frames)
            }
            Token::ArrayStart(start) => {
                self.start_container(ContainerKind::Array, start, parent, path, label, frames)
            }
            Token::String(value) => self.add_scalar(
                parent,
                path,
                label,
                value.start..value.end,
                value.display,
                JsonValueKind::String,
            ),
            Token::Scalar {
                start,
                end,
                display,
                kind,
            } => self.add_scalar(parent, path, label, start..end, display, kind),
            token => Err(self.invalid(token_offset(&token), "expected a JSON value")),
        }
    }

    fn start_container(
        &mut self,
        kind: ContainerKind,
        start: u64,
        parent: Option<ParentContext>,
        path: String,
        label: String,
        frames: &mut Vec<Frame>,
    ) -> Result<(), JsonGraphError> {
        if let Some(parent) = &parent {
            self.increment_child_count(&parent.id);
        }
        let depth = parent.as_ref().map_or(0, |parent| parent.depth + 1);
        // If the current container cannot possibly be admitted by the budget, zero-allocation skip its entire subtree, avoiding building Frames and path strings for discarded nodes.
        if !self.can_admit(depth, 0) {
            self.truncated = true;
            return self.skip_container_after_open(kind);
        }
        let node_id = JsonGraphItemId::new(format!("node:{path}"));
        let edge_kind = parent.as_ref().map(|parent| match parent.kind {
            ContainerKind::Object => JsonGraphEdgeKind::ObjectMember,
            ContainerKind::Array => JsonGraphEdgeKind::ArrayItem,
        });
        self.consider_item(
            depth,
            ProjectedItem::Node(NodeBuild {
                id: node_id.clone(),
                json_path: Arc::from(path.clone()),
                source: start..start.saturating_add(1),
                kind: match kind {
                    ContainerKind::Object => JsonValueKind::Object,
                    ContainerKind::Array => JsonValueKind::Array,
                },
                label: Arc::from(label.clone()),
                child_count: 0,
                root_field: None,
                parent: parent.as_ref().map(|parent| parent.id.clone()),
                edge_kind,
                edge_label: Arc::from(label),
            }),
        );
        frames.push(Frame {
            kind,
            state: match kind {
                ContainerKind::Object => ContainerState::ObjectKeyOrEnd { allow_end: true },
                ContainerKind::Array => ContainerState::ArrayValueOrEnd { allow_end: true },
            },
            node_id,
            depth,
            path,
            next_ordinal: 0,
            pending_key: None,
        });
        Ok(())
    }

    fn add_scalar(
        &mut self,
        parent: Option<ParentContext>,
        path: String,
        label: String,
        source: std::ops::Range<u64>,
        display: String,
        kind: JsonValueKind,
    ) -> Result<(), JsonGraphError> {
        if let Some(parent) = parent {
            self.consider_item(
                parent.depth + 1,
                ProjectedItem::Field {
                    parent: parent.id,
                    field: JsonGraphField {
                        id: JsonGraphItemId::new(format!("field:{path}")),
                        json_path: Arc::from(path),
                        label: Arc::from(label),
                        display_value: Arc::from(display),
                        source: SourceLocator::new(source),
                        kind,
                    },
                },
            );
            return Ok(());
        }
        let root_field = JsonGraphField {
            id: JsonGraphItemId::new("field:$"),
            json_path: Arc::from("$"),
            label: Arc::from("value"),
            display_value: Arc::from(display),
            source: SourceLocator::new(source.clone()),
            kind,
        };
        self.consider_item(
            0,
            ProjectedItem::Node(NodeBuild {
                id: JsonGraphItemId::new(format!("node:{path}")),
                json_path: Arc::from(path),
                source,
                kind,
                label: Arc::from("$"),
                child_count: 0,
                root_field: Some(root_field),
                parent: None,
                edge_kind: None,
                edge_label: Arc::from("$"),
            }),
        );
        Ok(())
    }

    fn finish_frame(&mut self, frames: &mut Vec<Frame>, end: u64) -> Result<(), JsonGraphError> {
        let Some(frame) = frames.pop() else {
            return Err(self.invalid(end.saturating_sub(1), "unexpected container terminator"));
        };
        if let Some(key) = self.item_keys.get(&frame.node_id).copied()
            && let Some(ProjectedItem::Node(node)) = self.items.get_mut(&key)
        {
            node.source.end = end;
        }
        Ok(())
    }

    fn increment_child_count(&mut self, parent: &JsonGraphItemId) {
        if let Some(key) = self.item_keys.get(parent).copied()
            && let Some(ProjectedItem::Node(node)) = self.items.get_mut(&key)
        {
            node.child_count = node.child_count.saturating_add(1);
        }
    }

    /// Determine whether a candidate item of the given `(depth, kind_rank)` still qualifies for admission under the current `item_limit` budget.
    ///
    /// Because `CandidateKey` compares monotonically increasing by `(depth, kind_rank, sequence)`,
    /// `worst_key` only shrinks monotonically once full, so items returning `false` here or their subtrees never have a chance to enter the projection.
    fn can_admit(&self, depth: usize, kind_rank: u8) -> bool {
        if self.items.len() < self.item_limit {
            return true;
        }
        let Some(worst) = self.worst_key else {
            return true;
        };
        (depth, kind_rank) < (worst.depth, worst.kind_rank)
    }

    /// Zero-allocation skip a complete JSON value while validating syntax; returns whether the value is a container (`{` or `[`).
    fn skip_value_returning_is_container(&mut self) -> Result<Option<bool>, JsonGraphError> {
        self.cursor.skip_whitespace()?;
        let start = self.cursor.position();
        let Some(byte) = self.cursor.bump()? else {
            return Err(self.invalid(start, "unexpected end of JSON"));
        };
        match byte {
            b'{' => {
                self.skip_container_after_open(ContainerKind::Object)?;
                Ok(Some(true))
            }
            b'[' => {
                self.skip_container_after_open(ContainerKind::Array)?;
                Ok(Some(true))
            }
            b'"' => {
                self.skip_string(start)?;
                Ok(Some(false))
            }
            b't' => {
                self.skip_literal(b"rue")?;
                Ok(Some(false))
            }
            b'f' => {
                self.skip_literal(b"alse")?;
                Ok(Some(false))
            }
            b'n' => {
                self.skip_literal(b"ull")?;
                Ok(Some(false))
            }
            b'-' | b'0'..=b'9' => {
                self.skip_number(start, byte)?;
                Ok(Some(false))
            }
            _ => Err(self.invalid(start, "invalid JSON token")),
        }
    }

    /// Use an iterative state stack to zero-allocation skip a container subtree whose opening bracket was already read, still fully checking JSON syntax and cancellation signals.
    fn skip_container_after_open(
        &mut self,
        root_kind: ContainerKind,
    ) -> Result<(), JsonGraphError> {
        let mut stack = vec![match root_kind {
            ContainerKind::Object => ContainerState::ObjectKeyOrEnd { allow_end: true },
            ContainerKind::Array => ContainerState::ArrayValueOrEnd { allow_end: true },
        }];
        let mut step = 0usize;
        while let Some(state) = stack.last_mut() {
            if step.is_multiple_of(256) && self.cancellation.is_cancelled() {
                return Err(JsonGraphError::Cancelled);
            }
            step = step.wrapping_add(1);
            self.cursor.skip_whitespace()?;
            let pos = self.cursor.position();
            match state {
                ContainerState::ObjectKeyOrEnd { allow_end } => {
                    let Some(byte) = self.cursor.bump()? else {
                        return Err(self.invalid(pos, "unexpected end of JSON"));
                    };
                    match byte {
                        b'}' if *allow_end => {
                            stack.pop();
                        }
                        b'"' => {
                            self.skip_string(pos)?;
                            *state = ContainerState::ObjectColon;
                        }
                        _ => return Err(self.invalid(pos, "unexpected JSON token")),
                    }
                }
                ContainerState::ObjectColon => {
                    if self.cursor.bump()? != Some(b':') {
                        return Err(self.invalid(pos, "unexpected JSON token"));
                    }
                    *state = ContainerState::ObjectValue;
                }
                ContainerState::ObjectValue => {
                    let Some(byte) = self.cursor.bump()? else {
                        return Err(self.invalid(pos, "unexpected end of JSON"));
                    };
                    *state = ContainerState::ObjectCommaOrEnd;
                    match byte {
                        b'{' => stack.push(ContainerState::ObjectKeyOrEnd { allow_end: true }),
                        b'[' => stack.push(ContainerState::ArrayValueOrEnd { allow_end: true }),
                        b'"' => self.skip_string(pos)?,
                        b't' => self.skip_literal(b"rue")?,
                        b'f' => self.skip_literal(b"alse")?,
                        b'n' => self.skip_literal(b"ull")?,
                        b'-' | b'0'..=b'9' => self.skip_number(pos, byte)?,
                        _ => return Err(self.invalid(pos, "invalid JSON token")),
                    }
                }
                ContainerState::ObjectCommaOrEnd => {
                    let Some(byte) = self.cursor.bump()? else {
                        return Err(self.invalid(pos, "unexpected end of JSON"));
                    };
                    match byte {
                        b',' => *state = ContainerState::ObjectKeyOrEnd { allow_end: false },
                        b'}' => {
                            stack.pop();
                        }
                        _ => return Err(self.invalid(pos, "unexpected JSON token")),
                    }
                }
                ContainerState::ArrayValueOrEnd { allow_end } => {
                    let Some(byte) = self.cursor.bump()? else {
                        return Err(self.invalid(pos, "unexpected end of JSON"));
                    };
                    if byte == b']' && *allow_end {
                        stack.pop();
                        continue;
                    }
                    *state = ContainerState::ArrayCommaOrEnd;
                    match byte {
                        b'{' => stack.push(ContainerState::ObjectKeyOrEnd { allow_end: true }),
                        b'[' => stack.push(ContainerState::ArrayValueOrEnd { allow_end: true }),
                        b'"' => self.skip_string(pos)?,
                        b't' => self.skip_literal(b"rue")?,
                        b'f' => self.skip_literal(b"alse")?,
                        b'n' => self.skip_literal(b"ull")?,
                        b'-' | b'0'..=b'9' => self.skip_number(pos, byte)?,
                        _ => return Err(self.invalid(pos, "invalid JSON token")),
                    }
                }
                ContainerState::ArrayCommaOrEnd => {
                    let Some(byte) = self.cursor.bump()? else {
                        return Err(self.invalid(pos, "unexpected end of JSON"));
                    };
                    match byte {
                        b',' => *state = ContainerState::ArrayValueOrEnd { allow_end: false },
                        b']' => {
                            stack.pop();
                        }
                        _ => return Err(self.invalid(pos, "unexpected JSON token")),
                    }
                }
            }
        }
        Ok(())
    }

    /// Always keep only the shallowest items within budget that appear first at their depth; the source is still fully scanned to validate syntax.
    fn consider_item(&mut self, depth: usize, item: ProjectedItem) {
        // Prefer keeping container cards at the same depth, ensuring truncated graphs still have selectable, focusable structural entry points;
        // scalar rows then fill the remaining budget in source order.
        let kind_rank = match &item {
            ProjectedItem::Node(_) => 0,
            ProjectedItem::Field { .. } => 1,
        };
        let key = CandidateKey {
            depth,
            kind_rank,
            sequence: self.next_sequence,
        };
        self.next_sequence = self.next_sequence.wrapping_add(1);
        if self.items.len() >= self.item_limit {
            self.truncated = true;
            let Some((&worst_key, _)) = self.items.last_key_value() else {
                return;
            };
            if key >= worst_key {
                return;
            }
            if let Some(evicted) = self.items.remove(&worst_key) {
                self.item_keys.remove(evicted.id());
            }
        }
        self.item_keys.insert(item.id().clone(), key);
        self.items.insert(key, item);
        self.worst_key = self.items.last_key_value().map(|(&k, _)| k);
    }
}
