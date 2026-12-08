// @author kongweiguang

//! `MarkdownView` 本地图片与 SVG 的有界解码调度。
//!
//! 复原重构前 `sync_render_asset_lifecycle` 的世代安全资产管理路径：
//! - 统一将本地 PNG/JPG/WebP/SVG 路由到 [`decode_local_image`] / [`decode_local_svg`]；
//! - 向块注入解码后的 `RenderImage`、`pixel_size`、`intrinsic_logical_size` 与 `has_transparency`，
//!   从而同时支撑未指定 `width` 图片的自然逻辑宽渲染与透明 PNG/SVG 的 12px 棋盘底纹。

use std::path::{Path, PathBuf};

use gmark_ui::theme::ThemeManager;
use gpui::{Context, WeakEntity, Window};

use crate::assets::{
    AssetKey, AssetState, SharedRenderAssetManager, decode_local_image, decode_local_svg,
    recommended_decode_concurrency, target_pixel_size,
};
use crate::blocks::{Block, BlockKind, ImageResolvedSource};

use super::MarkdownView;

const INLINE_IMAGE_ASSET_SUFFIX: &str = "#inline-image";
const INLINE_IMAGE_DECODE_LOGICAL_WIDTH: f32 = 384.0;
const INLINE_IMAGE_DECODE_LOGICAL_HEIGHT: f32 = 128.0;

enum BlockImageAssetTarget {
    Standalone,
    HtmlNode(gmark_markdown::HtmlNodeId),
    InlineImage(PathBuf),
}

fn is_svg_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

fn html_node_id_from_asset_key(key: &AssetKey) -> Option<gmark_markdown::HtmlNodeId> {
    let (_, raw_id) = key.identity.rsplit_once("#html-node-")?;
    raw_id.parse::<u64>().ok().map(gmark_markdown::HtmlNodeId)
}

fn is_inline_image_asset_key(key: &AssetKey) -> bool {
    key.identity.ends_with(INLINE_IMAGE_ASSET_SUFFIX)
}

/// 按目标类型把资产键与状态绑定到块对应的运行态槽位。
fn bind_block_asset_state(
    block: &mut Block,
    target: &BlockImageAssetTarget,
    key: AssetKey,
    state: AssetState,
) {
    match target {
        BlockImageAssetTarget::Standalone => {
            block.bind_image_asset_state(key, state);
        }
        BlockImageAssetTarget::HtmlNode(node_id) => {
            block.bind_html_image_asset_state(*node_id, key, state);
        }
        BlockImageAssetTarget::InlineImage(path) => {
            block.bind_inline_image_asset_state(path.clone(), key, state);
        }
    }
}

/// 按完成任务的资产键把最新解码状态投影回单个块（覆盖独立图、安全 HTML 图与行内图）。
fn apply_completed_asset_state(
    block: &mut Block,
    task_key: &AssetKey,
    html_node_id: Option<gmark_markdown::HtmlNodeId>,
    is_inline_image: bool,
    state: AssetState,
) {
    if let Some(node_id) = html_node_id {
        block.set_html_image_asset_state(node_id, task_key, state);
    } else if is_inline_image {
        block.set_inline_image_asset_state(task_key, state);
    } else {
        block.set_image_asset_state(task_key.clone(), state);
    }
}

impl MarkdownView {
    /// 调度当前可见块与表格单元格内所有本地图片/SVG（含独立图、安全 HTML 图与行内图片/徽章）
    /// 的有界解码，并把缓存命中或异步结果世代安全地投影到块状态。
    pub(super) fn sync_render_asset_lifecycle(&mut self, window: &Window, cx: &mut Context<Self>) {
        let decode_limit = std::thread::available_parallelism()
            .map(std::num::NonZeroUsize::get)
            .map(recommended_decode_concurrency)
            .unwrap_or(1);
        let theme = cx.global::<ThemeManager>().current_arc();
        // 铺满窗口时保持有限逻辑解码宽度上限，绝不向光栅/SVG 解码器传入 INFINITY。
        const UNLIMITED_IMAGE_DECODE_LOGICAL_WIDTH: f32 = 2400.0;
        let logical_width = if theme.dimensions.content_width_unlimited {
            UNLIMITED_IMAGE_DECODE_LOGICAL_WIDTH
        } else {
            theme
                .dimensions
                .centered_max_width
                .clamp(768.0, UNLIMITED_IMAGE_DECODE_LOGICAL_WIDTH)
        };
        let default_logical = (
            logical_width,
            theme.dimensions.image_root_max_height.max(512.0),
        );
        let scale_factor = window.scale_factor();
        let render_assets = cx
            .try_global::<SharedRenderAssetManager>()
            .cloned()
            .unwrap_or_else(|| self.render_assets.clone());
        let scope_id = self.item_id.as_uuid().as_u128() as u64;
        let doc_revision = self.document.revision();

        let mut block_entities = Vec::new();
        for visible in self.tree.visible_blocks() {
            block_entities.push(visible.entity.clone());
            if visible.entity.read(cx).kind() == BlockKind::Table
                && let Some(runtime) = visible.entity.read(cx).table_runtime.clone()
            {
                block_entities.extend(runtime.header);
                for row in runtime.rows {
                    block_entities.extend(row);
                }
            }
        }

        for entity in block_entities {
            let (requests, retry_requested) =
                entity.update(cx, |block, _cx| {
                    let mut requests = Vec::new();
                    if let Some(path) =
                        block
                            .image_runtime()
                            .and_then(|runtime| match &runtime.resolved_source {
                                ImageResolvedSource::Local(path) => Some(path.clone()),
                                ImageResolvedSource::Remote(_) => None,
                            })
                    {
                        requests.push((BlockImageAssetTarget::Standalone, path));
                    }
                    requests.extend(
                        block
                            .local_html_image_requests()
                            .into_iter()
                            .map(|request| {
                                (
                                    BlockImageAssetTarget::HtmlNode(request.node_id),
                                    request.path,
                                )
                            }),
                    );
                    requests.extend(block.local_inline_image_requests().into_iter().map(
                        |request| {
                            (
                                BlockImageAssetTarget::InlineImage(request.path.clone()),
                                request.path,
                            )
                        },
                    ));
                    (requests, block.take_image_retry_request())
                });

            let mut retry_deferred = false;
            for (target, path) in requests {
                let canonical = dunce::canonicalize(&path).unwrap_or(path);
                let version = std::fs::metadata(&canonical)
                    .ok()
                    .and_then(|metadata| {
                        let modified = metadata
                            .modified()
                            .ok()?
                            .duration_since(std::time::UNIX_EPOCH)
                            .ok()?;
                        Some(format!("{}:{}", modified.as_nanos(), metadata.len()))
                    })
                    .unwrap_or_else(|| "missing".to_owned());
                let (pixel_width, pixel_height) = match &target {
                    BlockImageAssetTarget::InlineImage(_) => target_pixel_size(
                        INLINE_IMAGE_DECODE_LOGICAL_WIDTH,
                        INLINE_IMAGE_DECODE_LOGICAL_HEIGHT,
                        scale_factor,
                    ),
                    BlockImageAssetTarget::Standalone | BlockImageAssetTarget::HtmlNode(_) => {
                        target_pixel_size(default_logical.0, default_logical.1, scale_factor)
                    }
                };
                let target_suffix = match &target {
                    BlockImageAssetTarget::Standalone => String::new(),
                    BlockImageAssetTarget::HtmlNode(node_id) => format!("#html-node-{}", node_id.0),
                    BlockImageAssetTarget::InlineImage(_) => INLINE_IMAGE_ASSET_SUFFIX.to_owned(),
                };
                let key = AssetKey::new(
                    format!(
                        "doc/{}/{}/{}{}",
                        scope_id,
                        doc_revision,
                        canonical.display(),
                        target_suffix,
                    ),
                    version,
                    pixel_width,
                    pixel_height,
                );

                if self.render_asset_tasks.contains_key(&key) {
                    let state = render_assets.state(&key);
                    entity.update(cx, |block, _cx| {
                        bind_block_asset_state(block, &target, key.clone(), state.clone());
                    });
                    continue;
                }

                if !retry_requested && render_assets.entry(&key).is_some() {
                    let state = render_assets.state(&key);
                    entity.update(cx, |block, _cx| {
                        bind_block_asset_state(block, &target, key.clone(), state.clone());
                    });
                    continue;
                }

                if self.render_asset_tasks.len() >= decode_limit {
                    if retry_requested {
                        retry_deferred = true;
                    }
                    continue;
                }

                let token = render_assets.begin_load(key.clone());
                let loading_state = render_assets.state(&key);
                entity.update(cx, |block, _cx| {
                    bind_block_asset_state(block, &target, key.clone(), loading_state);
                });

                let task_key = key.clone();
                let assets_handle = render_assets.clone();
                let task = cx.spawn(async move |this: WeakEntity<MarkdownView>, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            if is_svg_path(&canonical) {
                                decode_local_svg(&canonical, (pixel_width, pixel_height))
                            } else {
                                decode_local_image(&canonical, (pixel_width, pixel_height))
                            }
                        })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        view.render_asset_tasks.remove(&task_key);
                        match result {
                            Ok(value) => {
                                let _ = assets_handle.complete(&task_key, token, value);
                            }
                            Err(error) => {
                                let _ = assets_handle.fail(&task_key, token, error.to_string());
                            }
                        }
                        let state = assets_handle.state(&task_key);
                        let html_node_id = html_node_id_from_asset_key(&task_key);
                        let is_inline_image = is_inline_image_asset_key(&task_key);
                        for visible in view.tree.visible_blocks() {
                            visible.entity.update(cx, |block, _cx| {
                                apply_completed_asset_state(
                                    block,
                                    &task_key,
                                    html_node_id,
                                    is_inline_image,
                                    state.clone(),
                                );
                            });
                            if visible.entity.read(cx).kind() == BlockKind::Table
                                && let Some(runtime) = visible.entity.read(cx).table_runtime.clone()
                            {
                                for cell in runtime.header {
                                    cell.update(cx, |block, _cx| {
                                        apply_completed_asset_state(
                                            block,
                                            &task_key,
                                            html_node_id,
                                            is_inline_image,
                                            state.clone(),
                                        );
                                    });
                                }
                                for row in runtime.rows {
                                    for cell in row {
                                        cell.update(cx, |block, _cx| {
                                            apply_completed_asset_state(
                                                block,
                                                &task_key,
                                                html_node_id,
                                                is_inline_image,
                                                state.clone(),
                                            );
                                        });
                                    }
                                }
                            }
                        }
                        cx.notify();
                    });
                });
                self.render_asset_tasks.insert(key, (task, token));
            }
            if retry_deferred {
                entity.update(cx, |block, _cx| block.restore_image_retry_request());
            }
        }
    }
}
