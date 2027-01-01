// @author kongweiguang

//! It assists in determining the version of the block's layout content, resource size signature, and resource referenceer registration.
//!
//! These signatures only serve cache keys and local failures, and do not affect the document model,
//! undo history, or serialization. The design separates "content/structure changes" from "resource
//! (images, formulas, charts) size changes". Only the resources that are actually referenced will
//! be affected by the reflow, rather than the entire document being reflowed.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use super::*;
use crate::assets::{AssetKey, AssetState};
use crate::render::layout_cache::BlockLayoutId;

/// Only the asset fields that affect the image layout/chessboard background are hashed, without traversing pixels or text.
fn hash_asset_value(hasher: &mut DefaultHasher, value: &crate::assets::AssetValue) {
    value.resident_bytes.hash(hasher);
    value.pixel_size.hash(hasher);
    value.intrinsic_logical_size.hash(hasher);
    value.has_transparency.hash(hasher);
}

/// Compress the generations related to loading/success/failure into stable signatures. For failed cases, retain the size of the last good generation.
fn hash_asset_state(hasher: &mut DefaultHasher, state: &AssetState) {
    match state {
        AssetState::Idle => 0u8.hash(hasher),
        AssetState::Loading {
            generation,
            last_good,
        } => {
            1u8.hash(hasher);
            generation.hash(hasher);
            if let Some(value) = last_good.as_ref() {
                hash_asset_value(hasher, value);
            }
        }
        AssetState::Ready(value) => {
            2u8.hash(hasher);
            hash_asset_value(hasher, value);
        }
        AssetState::Failed {
            generation,
            error,
            last_good,
        } => {
            3u8.hash(hasher);
            generation.hash(hasher);
            error.hash(hasher);
            if let Some(value) = last_good.as_ref() {
                hash_asset_value(hasher, value);
            }
        }
    }
}

/// The asset key includes the path, version, and target pixel size. Any change in these values indicates a potential change in the geometry of the referenced object.
fn hash_asset_key(hasher: &mut DefaultHasher, key: &AssetKey) {
    key.identity.hash(hasher);
    key.version.hash(hasher);
    key.pixel_width.hash(hasher);
    key.pixel_height.hash(hasher);
}

/// Use type tags to isolate resources such as images, formulas, and charts. This prevents errors caused by hash collisions between different resources.
fn hash_resource_identity(tag: &str, identity: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    tag.hash(&mut hasher);
    identity.hash(&mut hasher);
    hasher.finish()
}

impl Block {
    /// Stable cache identity: Always use `BlockRecord.id`, and remain unchanged after entity reuse.
    pub(crate) fn layout_block_id(&self) -> BlockLayoutId {
        self.record.id.as_u128()
    }

    /// Resource size/status signature; only image decoding, formula SVG, Mermaid SVG, resource
    /// detection, and table column width changes that affect the geometric state will alter it.
    /// Changes in color scheme/selection will not cause any changes. The text content version is
    /// overwritten by the geometry key of `BlockTextElement`, to avoid repeating the hash of the
    /// entire text for each frame.
    pub(crate) fn layout_resource_signature(&self) -> u64 {
        if self.image_runtime.is_none()
            && self.resource_runtime.is_none()
            && self.record.resource.is_none()
            && self.resource_probe_key.is_none()
            && self.inline_image_asset_states.is_empty()
            && self.html_image_asset_states.is_empty()
            && self.math.is_none()
            && self.mermaid.is_none()
            && self.image_preview_width_percent.is_none()
            && !self.image_edit_expanded
            && self.table_cell_position.is_none()
            // Only the column widths that are explicitly adjusted or restored by the user are included in the resource signature, to avoid misinterpreting automatic measurement results as permanent overwriting.
            && self.user_table_column_layout.is_none()
            && self.toc_entries.is_empty()
            && self.html_details_state.is_empty()
        {
            return 0;
        }
        let mut hasher = DefaultHasher::new();
        if let Some(runtime) = self.image_runtime.as_ref() {
            1u8.hash(&mut hasher);
            runtime.width_percent.hash(&mut hasher);
            runtime.has_explicit_width.hash(&mut hasher);
            runtime.src.hash(&mut hasher);
            self.image_preview_width_percent.hash(&mut hasher);
            self.image_edit_expanded.hash(&mut hasher);
            if let Some(key) = runtime.asset_key.as_ref() {
                hash_asset_key(&mut hasher, key);
            }
            hash_asset_state(&mut hasher, &runtime.asset_state);
        }
        if let Some(runtime) = self.resource_runtime.as_ref() {
            2u8.hash(&mut hasher);
            runtime.record.destination.hash(&mut hasher);
            format!("{:?}", runtime.status).hash(&mut hasher);
        } else if let Some(resource) = self.record.resource.as_ref() {
            5u8.hash(&mut hasher);
            resource.destination.hash(&mut hasher);
        }
        self.resource_probe_key.hash(&mut hasher);

        let mut inline_assets: Vec<(&PathBuf, &AssetKey, &AssetState)> = self
            .inline_image_asset_states
            .iter()
            .map(|(path, (key, state))| (path, key, state))
            .collect();
        inline_assets.sort_by(|left, right| left.0.cmp(right.0));
        3u8.hash(&mut hasher);
        inline_assets.len().hash(&mut hasher);
        for (path, key, state) in inline_assets {
            path.hash(&mut hasher);
            hash_asset_key(&mut hasher, key);
            hash_asset_state(&mut hasher, state);
        }

        let mut html_assets: Vec<(u64, &AssetKey, &AssetState)> = self
            .html_image_asset_states
            .iter()
            .map(|(node_id, (key, state))| (node_id.0, key, state))
            .collect();
        html_assets.sort_by_key(|(node_id, _, _)| *node_id);
        4u8.hash(&mut hasher);
        html_assets.len().hash(&mut hasher);
        for (node_id, key, state) in html_assets {
            node_id.hash(&mut hasher);
            hash_asset_key(&mut hasher, key);
            hash_asset_state(&mut hasher, state);
        }

        if let Some(math) = self.math_state() {
            math.preview_key.hash(&mut hasher);
            math.render_error.hash(&mut hasher);
            if let Some(rendered) = math.last_successful_render.as_ref() {
                rendered.path.hash(&mut hasher);
                rendered.svg.len().hash(&mut hasher);
            }
        }
        if let Some(mermaid) = self.mermaid_state() {
            mermaid.preview_key.hash(&mut hasher);
            mermaid.successful_preview_key.hash(&mut hasher);
            mermaid.render_error.hash(&mut hasher);
            format!("{:?}", mermaid.view_mode).hash(&mut hasher);
            if let Some(rendered) = mermaid.last_successful_render.as_ref() {
                rendered.path.hash(&mut hasher);
                rendered.display_width.to_bits().hash(&mut hasher);
                rendered.display_height.to_bits().hash(&mut hasher);
                rendered.display_scale.to_bits().hash(&mut hasher);
                rendered.svg.len().hash(&mut hasher);
            }
        }
        let (has_math_session, math_inline_range) = self
            .math_state()
            .map(|m| (m.edit_session.is_some(), m.edit_inline_range.clone()))
            .unwrap_or((false, None));
        has_math_session.hash(&mut hasher);
        math_inline_range.hash(&mut hasher);
        self.table_cell_position
            .map(|p| (p.row, p.column))
            .hash(&mut hasher);
        // Consistent with the above early departure criteria, it only applies to hash of user-defined column widths, rather than temporary ratios generated by automatic balancing.
        if let Some(layout) = self.user_table_column_layout.as_ref() {
            for fraction in layout.fractions() {
                fraction.to_bits().hash(&mut hasher);
            }
        }
        self.toc_entries.len().hash(&mut hasher);
        for entry in self.toc_entries.iter() {
            entry.level.hash(&mut hasher);
            entry.title.hash(&mut hasher);
            entry.target.as_u64().hash(&mut hasher);
        }
        let mut details: Vec<(u64, bool)> = self
            .html_details_state
            .iter()
            .map(|(node_id, open)| (node_id.0, *open))
            .collect();
        details.sort_unstable();
        details.hash(&mut hasher);
        hasher.finish()
    }

    /// The resource key referenced by the current block; only the layout caches of these references are invalidated when the resource version is updated.
    pub(crate) fn layout_resource_refs(&self) -> Vec<u64> {
        if self.image_runtime.is_none()
            && self.inline_image_asset_states.is_empty()
            && self.html_image_asset_states.is_empty()
            && self.math.is_none()
            && self.mermaid.is_none()
        {
            return Vec::new();
        }
        let mut refs = Vec::new();
        if let Some(runtime) = self.image_runtime.as_ref()
            && let Some(key) = runtime.asset_key.as_ref()
        {
            refs.push(hash_resource_identity("image", key));
        }
        for (key, _) in self.inline_image_asset_states.values() {
            refs.push(hash_resource_identity("inline-image", key));
        }
        for (key, _) in self.html_image_asset_states.values() {
            refs.push(hash_resource_identity("html-image", key));
        }
        if let Some(math) = self.math_state()
            && (math.preview_key.is_some() || math.last_successful_render.is_some())
        {
            refs.push(hash_resource_identity(
                "math",
                (
                    math.preview_key,
                    math.last_successful_render.as_ref().map(|r| r.path.clone()),
                ),
            ));
        }
        if let Some(mermaid) = self.mermaid_state()
            && (mermaid.preview_key.is_some()
                || mermaid.successful_preview_key.is_some()
                || mermaid.last_successful_render.is_some())
        {
            refs.push(hash_resource_identity(
                "mermaid",
                (
                    mermaid.preview_key,
                    mermaid.successful_preview_key,
                    mermaid
                        .last_successful_render
                        .as_ref()
                        .map(|r| r.path.clone()),
                ),
            ));
        }
        refs.sort_unstable();
        refs.dedup();
        refs
    }
}
