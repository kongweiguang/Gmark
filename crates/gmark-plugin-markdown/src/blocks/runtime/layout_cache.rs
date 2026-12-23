// @author kongweiguang

//! 块的排版内容版本、资源尺寸签名与资源引用者登记辅助。
//!
//! 这些签名只服务缓存键与局部失效，不进入文档模型、撤销历史或序列化；设计上把
//! “内容/结构变化”和“资源（图片、公式、图表）尺寸变化”分开，后者才能只失效
//! 实际引用资源的块，而不是整篇重排。

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use super::*;
use crate::assets::{AssetKey, AssetState};
use crate::render::layout_cache::BlockLayoutId;

/// 只哈希影响图片布局/棋盘底纹的资产字段，不遍历像素或正文。
fn hash_asset_value(hasher: &mut DefaultHasher, value: &crate::assets::AssetValue) {
    value.resident_bytes.hash(hasher);
    value.pixel_size.hash(hasher);
    value.intrinsic_logical_size.hash(hasher);
    value.has_transparency.hash(hasher);
}

/// 把加载/成功/失败世代压缩为稳定签名，失败保留 last_good 尺寸。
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

/// 资产键同时包含路径、版本与目标像素尺寸，任一变化都代表引用者几何可能变化。
fn hash_asset_key(hasher: &mut DefaultHasher, key: &AssetKey) {
    key.identity.hash(hasher);
    key.version.hash(hasher);
    key.pixel_width.hash(hasher);
    key.pixel_height.hash(hasher);
}

/// 用类型标签隔离图片/公式/图表资源键，避免不同资源域哈希碰撞后误失效。
fn hash_resource_identity(tag: &str, identity: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    tag.hash(&mut hasher);
    identity.hash(&mut hasher);
    hasher.finish()
}

impl Block {
    /// 稳定缓存身份：始终使用 `BlockRecord.id`，实体复用后保持不变。
    pub(crate) fn layout_block_id(&self) -> BlockLayoutId {
        self.record.id.as_u128()
    }

    /// 资源尺寸/状态签名；仅图片解码、公式 SVG、Mermaid SVG、资源探测与表格列宽
    /// 等影响几何的运行态变化会改变它，纯配色/选区变化不会改变。
    /// 正文内容版本由 `BlockTextElement` 的几何键单独覆盖，避免每帧对全文重复哈希。
    pub(crate) fn layout_resource_signature(&self) -> u64 {
        if self.image_runtime.is_none()
            && self.resource_runtime.is_none()
            && self.record.resource.is_none()
            && self.resource_probe_key.is_none()
            && self.inline_image_asset_states.is_empty()
            && self.html_image_asset_states.is_empty()
            && self.math_preview_key.is_none()
            && self.math_render_error.is_none()
            && self.last_successful_math_render.is_none()
            && self.mermaid_preview_key.is_none()
            && self.mermaid_successful_preview_key.is_none()
            && self.mermaid_render_error.is_none()
            && self.last_successful_mermaid_render.is_none()
            && self.mermaid_view_mode == MermaidViewMode::Preview
            && self.math_edit_session.is_none()
            && self.math_edit_inline_range.is_none()
            && self.image_preview_width_percent.is_none()
            && !self.image_edit_expanded
            && self.table_cell_position.is_none()
            // 仅把用户显式调整/恢复的列宽纳入资源签名，避免自动测量结果被误视为持久覆盖。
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

        self.math_preview_key.hash(&mut hasher);
        self.math_render_error.hash(&mut hasher);
        if let Some(rendered) = self.last_successful_math_render.as_ref() {
            rendered.path.hash(&mut hasher);
            rendered.svg.len().hash(&mut hasher);
        }
        self.mermaid_preview_key.hash(&mut hasher);
        self.mermaid_successful_preview_key.hash(&mut hasher);
        self.mermaid_render_error.hash(&mut hasher);
        format!("{:?}", self.mermaid_view_mode).hash(&mut hasher);
        if let Some(rendered) = self.last_successful_mermaid_render.as_ref() {
            rendered.path.hash(&mut hasher);
            rendered.display_width.to_bits().hash(&mut hasher);
            rendered.display_height.to_bits().hash(&mut hasher);
            rendered.display_scale.to_bits().hash(&mut hasher);
            rendered.svg.len().hash(&mut hasher);
        }
        self.math_edit_session.is_some().hash(&mut hasher);
        self.math_edit_inline_range.hash(&mut hasher);
        self.table_cell_position
            .map(|p| (p.row, p.column))
            .hash(&mut hasher);
        // 与上方早退判断保持一致，仅哈希用户自定义列宽而非自动均衡产生的临时比例。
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

    /// 当前块引用的资源键；资源版本更新时只失效这些引用者的排版缓存。
    pub(crate) fn layout_resource_refs(&self) -> Vec<u64> {
        if self.image_runtime.is_none()
            && self.inline_image_asset_states.is_empty()
            && self.html_image_asset_states.is_empty()
            && self.math_preview_key.is_none()
            && self.last_successful_math_render.is_none()
            && self.mermaid_preview_key.is_none()
            && self.mermaid_successful_preview_key.is_none()
            && self.last_successful_mermaid_render.is_none()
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
        if self.math_preview_key.is_some() || self.last_successful_math_render.is_some() {
            refs.push(hash_resource_identity(
                "math",
                (
                    self.math_preview_key,
                    self.last_successful_math_render
                        .as_ref()
                        .map(|r| r.path.clone()),
                ),
            ));
        }
        if self.mermaid_preview_key.is_some()
            || self.mermaid_successful_preview_key.is_some()
            || self.last_successful_mermaid_render.is_some()
        {
            refs.push(hash_resource_identity(
                "mermaid",
                (
                    self.mermaid_preview_key,
                    self.mermaid_successful_preview_key,
                    self.last_successful_mermaid_render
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
