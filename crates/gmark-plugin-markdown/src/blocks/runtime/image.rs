// @author kongweiguang

//! Rendered standalone image runtime state.

use super::*;
use crate::assets::{AssetKey, AssetState};

/// Cached standalone image presentation state for a block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageRuntime {
    pub alt: String,
    pub src: String,
    pub title: Option<String>,
    pub width_percent: u8,
    /// Whether the Markdown source explicitly declared `{width=N%}`.
    pub has_explicit_width: bool,
    pub resolved_source: ImageResolvedSource,
    /// Process-local bounded image preparation identity. Remote sources leave
    /// this unset and continue through GPUI's URL/resource loader unchanged.
    pub asset_key: Option<AssetKey>,
    /// Explicit local preparation state projected by the editor scheduler.
    pub asset_state: AssetState,
}

impl ImageRuntime {
    pub fn local_asset_state(&self) -> Option<(&AssetKey, &AssetState)> {
        self.asset_key.as_ref().map(|key| (key, &self.asset_state))
    }
}

/// The local image construction generates a placeholder asset key, ensuring that the first frame is
/// loaded without any restrictions using the GPUI path loader. After the view scheduler binds to
/// the actual scope key, the placeholder key is replaced and enters controlled decoding mode.
pub(crate) fn pending_local_image_asset_key(path: &Path) -> AssetKey {
    AssetKey::new(
        format!("pending-local:{}", path.to_string_lossy()),
        "unbound",
        0,
        0,
    )
}

/// A local `<img>` discovered inside the shared safe HTML tree.  The editor
/// scheduler owns its decoded payload; the HTML renderer only consumes the
/// projected key/state by node id.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HtmlImageAssetRequest {
    pub node_id: gmark_markdown::HtmlNodeId,
    pub path: PathBuf,
}

/// Asset decoding requests for inline local images within tables cells, including link packages, emblems, and inline images in table cells.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InlineImageAssetRequest {
    pub path: PathBuf,
}

/// Specifically, it refers to the retry target for failures in the image slots. This helps prevent the rerun of other independent resources within the same block due to a failure in one image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum ImageRetryTarget {
    Standalone,
    HtmlNode(gmark_markdown::HtmlNodeId),
    InlineImage(PathBuf),
}

impl Block {
    /// Collect all inline local image/SVG paths within the current block that need to be decoded
    /// using `AssetManager` (already deduplicated). Independent images are scheduled exclusively by
    /// `image_runtime`; this step is skipped to prevent duplicate decoding of the same resources.
    pub fn local_inline_image_requests(&self) -> Vec<InlineImageAssetRequest> {
        if self.image_runtime.is_some() {
            return Vec::new();
        }
        let mut requests: Vec<InlineImageAssetRequest> = Vec::new();
        for fragment in &self.record.title.fragments {
            let Some(image) = fragment.image.as_ref() else {
                continue;
            };
            let Some(resolved) = image
                .syntax
                .resolve_target(&self.image_reference_definitions)
            else {
                continue;
            };
            if let ImageResolvedSource::Local(path) =
                resolve_image_source(&resolved.src, self.image_base_dir.as_deref())
                && !requests.iter().any(|existing| existing.path == path)
            {
                requests.push(InlineImageAssetRequest { path });
            }
        }
        requests
    }

    /// Query the asset key currently bound to the specified inline image path and its generation security decoding status.
    pub fn inline_image_asset_state(&self, path: &Path) -> Option<(&AssetKey, &AssetState)> {
        self.inline_image_asset_states
            .get(path)
            .map(|(key, state)| (key, state))
    }

    /// Bind or update the asset key and status corresponding to the local image path in the specified inline.
    pub fn bind_inline_image_asset_state(
        &mut self,
        path: PathBuf,
        key: AssetKey,
        state: AssetState,
    ) -> bool {
        let entry = self
            .inline_image_asset_states
            .entry(path)
            .or_insert_with(|| (key.clone(), AssetState::Idle));
        let changed = entry.0 != key || entry.1 != state;
        *entry = (key, state);
        changed
    }

    /// Press the asset key to write back the async decoding results, ensuring that callbacks for older generations/older paths do not contaminate the latest document state.
    pub fn set_inline_image_asset_state(&mut self, key: &AssetKey, state: AssetState) -> bool {
        let mut changed = false;
        for (current_key, current_state) in self.inline_image_asset_states.values_mut() {
            if current_key == key && *current_state != state {
                *current_state = state.clone();
                changed = true;
            }
        }
        changed
    }

    /// For any inline support, parse the inline image during runtime and inject the bound local `AssetManager` state.
    pub fn inline_image_runtime_for_syntax(&self, syntax: &ImageSyntax) -> Option<ImageRuntime> {
        let resolved_target = syntax.resolve_target(&self.image_reference_definitions)?;
        let resolved_source =
            resolve_image_source(&resolved_target.src, self.image_base_dir.as_deref());
        let (asset_key, asset_state) = match &resolved_source {
            ImageResolvedSource::Local(path) => self
                .inline_image_asset_state(path)
                .map(|(key, state)| (Some(key.clone()), state.clone()))
                .unwrap_or_else(|| (Some(pending_local_image_asset_key(path)), AssetState::Idle)),
            ImageResolvedSource::Remote(_) => (None, AssetState::Idle),
        };
        Some(ImageRuntime {
            alt: syntax.alt.clone(),
            src: resolved_target.src,
            title: resolved_target.title,
            width_percent: syntax.width_percent,
            has_explicit_width: syntax.has_explicit_width,
            resolved_source,
            asset_key,
            asset_state,
        })
    }

    pub fn local_html_image_requests(&self) -> Vec<HtmlImageAssetRequest> {
        let Some(document) = self.record.html.as_ref().filter(|doc| doc.is_semantic()) else {
            return Vec::new();
        };
        let mut requests = Vec::new();
        collect_html_image_requests(
            &document.nodes,
            self.image_base_dir.as_deref(),
            &mut requests,
        );
        requests
    }

    pub fn html_image_asset_state(
        &self,
        node_id: gmark_markdown::HtmlNodeId,
    ) -> Option<(&AssetKey, &AssetState)> {
        self.html_image_asset_states
            .get(&node_id)
            .map(|(key, state)| (key, state))
    }

    pub fn bind_html_image_asset_state(
        &mut self,
        node_id: gmark_markdown::HtmlNodeId,
        key: AssetKey,
        state: AssetState,
    ) -> bool {
        let entry = self
            .html_image_asset_states
            .entry(node_id)
            .or_insert_with(|| (key.clone(), AssetState::Idle));
        let changed = entry.0 != key || entry.1 != state;
        *entry = (key, state);
        changed
    }

    pub fn set_html_image_asset_state(
        &mut self,
        node_id: gmark_markdown::HtmlNodeId,
        key: &AssetKey,
        state: AssetState,
    ) -> bool {
        let Some((current_key, current_state)) = self.html_image_asset_states.get_mut(&node_id)
        else {
            return false;
        };
        if current_key != key || *current_state == state {
            return false;
        }
        *current_state = state;
        true
    }

    pub fn bind_image_asset_state(&mut self, key: AssetKey, state: AssetState) -> bool {
        let Some(runtime) = self.image_runtime.as_mut() else {
            return false;
        };
        let changed = runtime.asset_key.as_ref() != Some(&key) || runtime.asset_state != state;
        runtime.asset_key = Some(key);
        runtime.asset_state = state;
        changed
    }

    /// Projects editor-owned image preparation state into the block snapshot.
    /// The key guard prevents a completion for an old path/size bucket from
    /// mutating a runtime that has already changed in the document.
    pub fn set_image_asset_state(&mut self, key: AssetKey, state: AssetState) -> bool {
        let Some(runtime) = self.image_runtime.as_mut() else {
            return false;
        };
        if runtime.asset_key.as_ref() != Some(&key) || runtime.asset_state == state {
            return false;
        }
        runtime.asset_state = state;
        true
    }
}

fn collect_html_image_requests(
    nodes: &[crate::markdown::html::HtmlNode],
    base_dir: Option<&Path>,
    output: &mut Vec<HtmlImageAssetRequest>,
) {
    for node in nodes {
        if node.tag_name == "img"
            && let Some(node_id) = node.id
            && let Some(src) = node
                .attrs
                .iter()
                .find(|attribute| attribute.name == "src")
                .and_then(|attribute| attribute.value.as_deref())
                .filter(|src| !src.trim().is_empty())
            && let ImageResolvedSource::Local(path) = resolve_image_source(src, base_dir)
        {
            output.push(HtmlImageAssetRequest { node_id, path });
        }
        collect_html_image_requests(&node.children, base_dir, output);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ImageResizeSession {
    pub start_x: Pixels,
    pub start_percent: u8,
    pub available_width: f32,
}

impl Block {
    pub fn image_runtime(&self) -> Option<&ImageRuntime> {
        self.image_runtime.as_ref()
    }

    /// Determine whether the current block type can be displayed using a standalone image control.
    pub(super) fn can_present_as_image(&self) -> bool {
        self.is_table_cell()
            || matches!(
                self.kind(),
                BlockKind::Paragraph
                    | BlockKind::BulletedListItem
                    | BlockKind::NumberedListItem
                    | BlockKind::TaskListItem { .. }
            )
    }

    /// Whether this block's text is a lone image that renders as a
    /// self-contained image widget. Unlike `showing_rendered_image`, this is
    /// derived from the title text rather than the computed runtime, so it is
    /// valid before image runtimes are (re)built.
    pub fn renders_as_standalone_image(&self) -> bool {
        self.can_present_as_image() && self.standalone_image_markdown_for_runtime().is_some()
    }

    pub(super) fn compute_image_runtime(
        &self,
        base_dir: Option<&Path>,
        syntax: ImageSyntax,
    ) -> Option<ImageRuntime> {
        let resolved_target = syntax.resolve_target(&self.image_reference_definitions)?;
        let resolved_source = resolve_image_source(&resolved_target.src, base_dir);
        let asset_key = match &resolved_source {
            ImageResolvedSource::Local(path) => Some(pending_local_image_asset_key(path)),
            ImageResolvedSource::Remote(_) => None,
        };
        self.can_present_as_image().then(|| ImageRuntime {
            alt: syntax.alt.clone(),
            src: resolved_target.src.clone(),
            title: resolved_target.title.clone(),
            width_percent: syntax.width_percent,
            has_explicit_width: syntax.has_explicit_width,
            resolved_source,
            asset_key,
            asset_state: AssetState::Idle,
        })
    }

    pub fn image_base_dir(&self) -> Option<&Path> {
        self.image_base_dir.as_deref()
    }

    /// Does the current block contain any image assets hosted by `AssetManager` (either standalone images, inline images, or secure HTML images)?
    fn has_managed_image_assets(&self) -> bool {
        self.image_runtime.is_some()
            || !self.inline_image_asset_states.is_empty()
            || !self.html_image_asset_states.is_empty()
    }

    pub(super) fn sync_image_runtime(&mut self) {
        let next_runtime = if self.can_present_as_image() {
            self.standalone_image_markdown_for_runtime()
                .and_then(|markdown| parse_standalone_image(&markdown))
                .and_then(|syntax| {
                    self.compute_image_runtime(self.image_base_dir.as_deref(), syntax)
                })
        } else {
            None
        };

        self.image_runtime = next_runtime;
        if !self.inline_image_asset_states.is_empty() {
            let active_paths: Vec<PathBuf> = self
                .local_inline_image_requests()
                .into_iter()
                .map(|request| request.path)
                .collect();
            self.inline_image_asset_states
                .retain(|path, _| active_paths.iter().any(|active| active == path));
        }
        if self.image_runtime.is_none() {
            self.image_edit_expanded = false;
            self.image_expand_requested = false;
            if !self.has_managed_image_assets() {
                self.image_retry_requested = false;
                self.image_retry_targets.clear();
            }
        }
    }

    /// Records the retry intention after failing to store local images. Simultaneously send `BlockEvent::RequestImageRetry` to immediately wake up the view layer `AssetManager` scheduler.
    pub fn request_image_retry(&mut self, cx: &mut Context<Self>) {
        if self.has_managed_image_assets() {
            self.image_retry_requested = true;
            cx.emit(BlockEvent::RequestImageRetry);
            cx.notify();
        }
    }

    /// Public independent image retry entry: Only requeues the target slot, without affecting other images within the block.
    pub fn request_standalone_image_retry(&mut self, cx: &mut Context<Self>) {
        self.request_targeted_image_retry(ImageRetryTarget::Standalone, cx);
    }

    /// Public secure HTML image retry entry: Locate the target slot by stable node ID.
    pub fn request_html_image_retry(
        &mut self,
        node_id: gmark_markdown::HtmlNodeId,
        cx: &mut Context<Self>,
    ) {
        self.request_targeted_image_retry(ImageRetryTarget::HtmlNode(node_id), cx);
    }

    /// Public inline image retry entry: The same duplicate path shares the same resource key, and the target is locked according to the resolved path.
    pub fn request_inline_image_retry(&mut self, path: impl Into<PathBuf>, cx: &mut Context<Self>) {
        self.request_targeted_image_retry(ImageRetryTarget::InlineImage(path.into()), cx);
    }

    /// The target requests are deduplicated and notified to the view immediately; exceptions/permission failures are also only triggered explicitly by the user, and do not automatically cycle here.
    pub(crate) fn request_targeted_image_retry(
        &mut self,
        target: ImageRetryTarget,
        cx: &mut Context<Self>,
    ) {
        if !self.has_managed_image_assets() {
            return;
        }
        if !self.image_retry_targets.contains(&target) {
            self.image_retry_targets.push(target);
        }
        cx.emit(BlockEvent::RequestImageRetry);
        cx.notify();
    }

    pub fn take_image_retry_request(&mut self) -> bool {
        std::mem::take(&mut self.image_retry_requested)
    }

    pub(crate) fn take_image_retry_targets(&mut self) -> Vec<ImageRetryTarget> {
        std::mem::take(&mut self.image_retry_targets)
    }

    pub(crate) fn has_pending_image_retry(&self) -> bool {
        self.image_retry_requested || !self.image_retry_targets.is_empty()
    }

    /// When the concurrency slots are full, causing this frame to be delayed in scheduling, the retry flag is reset to ensure that the synchronization process continues with retries next time.
    pub fn restore_image_retry_request(&mut self) {
        if self.has_managed_image_assets() {
            self.image_retry_requested = true;
        }
    }

    fn standalone_image_markdown_for_runtime(&self) -> Option<String> {
        let visible = self.record.title.visible_text();
        if parse_standalone_image(&visible).is_some() {
            return Some(visible);
        }
        let serialized = self.record.title.serialize_markdown();
        parse_standalone_image(&serialized)
            .is_some()
            .then_some(serialized)
    }

    pub fn request_image_edit_expansion(&mut self) {
        if self.image_runtime.is_some() {
            self.image_expand_requested = true;
        }
    }

    pub(super) fn consume_requested_image_edit_expansion(&mut self) -> bool {
        if self.image_runtime.is_some() && self.image_expand_requested && !self.image_edit_expanded
        {
            self.image_expand_requested = false;
            self.image_edit_expanded = true;
            self.clear_inline_projection();
            self.assign_collapsed_selection_offset(
                self.visible_len(),
                CollapsedCaretAffinity::Default,
                None,
            );
            self.cursor_blink_epoch = Instant::now();
            self.clear_vertical_motion();
            return true;
        }
        false
    }

    /// Synchronize the focus state of inline images; if there are still inline/HTML image assets within the block, do not clear `image_retry_requested` in advance.
    pub fn sync_image_focus_state(&mut self, focused: bool) -> bool {
        if self.image_runtime.is_none() {
            let clear_retry = self.has_pending_image_retry() && !self.has_managed_image_assets();
            let had_image_state = self.image_edit_expanded
                || self.image_expand_requested
                || clear_retry
                || self.image_selected
                || self.image_resize_session.is_some()
                || self.image_preview_width_percent.is_some();
            if had_image_state {
                self.image_edit_expanded = false;
                self.image_expand_requested = false;
                if clear_retry {
                    self.image_retry_requested = false;
                    self.image_retry_targets.clear();
                }
                self.image_selected = false;
                self.image_resize_session = None;
                self.image_preview_width_percent = None;
                self.clear_inline_projection();
                return true;
            }
            return false;
        }

        if focused {
            return self.consume_requested_image_edit_expansion();
        }

        self.image_selected = false;
        self.image_resize_session = None;
        self.image_preview_width_percent = None;

        if self.image_edit_expanded {
            self.image_edit_expanded = false;
            self.clear_inline_projection();
            return true;
        }

        false
    }

    pub fn showing_rendered_image(&self) -> bool {
        self.image_runtime.is_some() && !self.is_source_raw_mode() && !self.image_edit_expanded
    }

    pub fn select_rendered_image(&mut self, cx: &mut Context<Self>) {
        if !self.is_read_only() && self.showing_rendered_image() && !self.image_selected {
            self.image_selected = true;
            self.selected_range = 0..0;
            self.marked_range = None;
            cx.notify();
        }
    }

    pub fn current_image_width_percent(&self) -> u8 {
        self.image_preview_width_percent
            .or_else(|| {
                self.image_runtime
                    .as_ref()
                    .map(|runtime| runtime.width_percent)
            })
            .unwrap_or(100)
            .clamp(10, 100)
    }

    /// Return whether the current image has an explicitly scaled width (source `{width=N%}` or being dragged for scaling).
    pub fn has_explicit_image_width(&self) -> bool {
        self.image_preview_width_percent.is_some()
            || self
                .image_runtime
                .as_ref()
                .is_some_and(|runtime| runtime.has_explicit_width)
    }

    pub fn start_image_resize(
        &mut self,
        start_x: Pixels,
        available_width: f32,
        cx: &mut Context<Self>,
    ) {
        if self.is_read_only() || !self.image_selected || !self.showing_rendered_image() {
            return;
        }
        let start_percent = self.current_image_width_percent();
        self.image_resize_session = Some(ImageResizeSession {
            start_x,
            start_percent,
            available_width: available_width.max(1.0),
        });
        self.image_preview_width_percent = Some(start_percent);
        cx.notify();
    }

    pub fn update_image_resize(&mut self, pointer_x: Pixels, cx: &mut Context<Self>) {
        let Some(session) = self.image_resize_session else {
            return;
        };
        let delta_percent = ((f32::from(pointer_x - session.start_x) / session.available_width)
            * 100.0)
            .round() as i32;
        let next = (i32::from(session.start_percent) + delta_percent).clamp(10, 100) as u8;
        if self.image_preview_width_percent != Some(next) {
            self.image_preview_width_percent = Some(next);
            cx.notify();
        }
    }

    pub fn finish_image_resize(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.image_resize_session.take() else {
            return false;
        };
        let next = self
            .image_preview_width_percent
            .take()
            .unwrap_or(session.start_percent);
        if next == session.start_percent {
            cx.notify();
            return true;
        }
        let source = self.record.title.visible_text().to_owned();
        let Some(rewritten) = rewrite_standalone_image_width(&source, next) else {
            cx.notify();
            return true;
        };
        self.prepare_undo_capture(UndoCaptureKind::NonCoalescible, cx);
        self.replace_text_in_visible_range(0..self.visible_len(), &rewritten, None, false, cx);
        true
    }

    pub fn cancel_image_selection(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.image_selected {
            return false;
        }
        self.image_selected = false;
        self.image_resize_session = None;
        self.image_preview_width_percent = None;
        cx.notify();
        true
    }
}
