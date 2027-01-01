// @author kongweiguang

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use super::*;

fn preview_key(source: &str, parameters: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    source.hash(&mut hasher);
    parameters.hash(&mut hasher);
    hasher.finish()
}

/// 计算未显式声明宽度的图片在内容列中的自然展示宽度（像素）。
///
/// 显式声明 `{width=N%}` 或正在拖拽缩放时返回 `None`（交由外层按显式比例铺宽）；
/// 未声明宽度时返回受 `max_height_px` 等比约束后的固有逻辑宽，再配合外层 `max_w(100%)`
/// 实现 `min(固有逻辑宽, 内容列可用宽)`，避免 256px 图标被拉大模糊铺满整列。
#[must_use]
pub fn natural_image_frame_width_px(
    explicit_width: bool,
    intrinsic_logical_size: Option<(u32, u32)>,
    max_height_px: f32,
) -> Option<f32> {
    if explicit_width {
        return None;
    }
    let (width, height) = intrinsic_logical_size?;
    if width == 0 || height == 0 {
        return None;
    }
    let width = width as f32;
    let height = height as f32;
    let max_height = max_height_px.max(1.0);
    let fitted_width = if height > max_height {
        width * (max_height / height)
    } else {
        width
    };
    Some(fitted_width.max(1.0))
}

impl Block {
    #[cfg(feature = "native-html-render")]
    pub(super) fn on_html_details_toggle_mouse_down(
        &mut self,
        node_id: gmark_markdown::HtmlNodeId,
        initial_open: bool,
        _: &MouseDownEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = self
            .html_details_state
            .get(&node_id)
            .copied()
            .unwrap_or(initial_open);
        self.html_details_state.insert(node_id, !current);
        cx.stop_propagation();
        cx.notify();
    }

    #[cfg(feature = "native-html-render")]
    pub(super) fn sync_html_details_state(&mut self, source: &str) {
        let mut hasher = DefaultHasher::new();
        source.hash(&mut hasher);
        let source_hash = hasher.finish();
        if self.html_details_source_hash != Some(source_hash) {
            self.html_details_state.clear();
            self.html_image_asset_states.clear();
            self.html_details_source_hash = Some(source_hash);
        }
    }

    /// 按当前图片呈现偏好分派渲染；Card/Link 提前返回时仍携带原槽位重试目标，
    /// 远端图片只走既有 GPUI 回退占位，不接入本地 AssetManager 重试。
    pub(super) fn render_image_content(
        &self,
        runtime: ImageRuntime,
        layout: ImageBoxLayout,
        env: BlockRenderEnv<'_>,
        retry_target: ImageRetryTarget,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match crate::settings::MarkdownEditorSettings::media_display(cx).image_mode {
            gmark_config::ImageDisplayMode::Inline => {}
            gmark_config::ImageDisplayMode::Card => {
                return self.render_image_card(&runtime, env.theme, retry_target, cx);
            }
            gmark_config::ImageDisplayMode::Link => {
                return self.render_image_link(&runtime, env.theme, retry_target, cx);
            }
        }
        let ImageBoxLayout {
            max_width,
            explicit_width,
            max_height,
            placeholder_height,
            resize_basis_width,
            allow_resize,
        } = layout;
        let theme = env.theme;
        let strings = env.strings;
        let c = &theme.colors;
        let wb = &c.workbench;
        let ms = &theme.markdown_style;
        let t = &ms.typography;
        let ms_blocks = &ms.blocks;
        let source = runtime.resolved_source.clone();
        let placeholder_theme = theme.clone();
        let loading_theme = theme.clone();
        let placeholder_strings = strings.clone();
        let loading_strings = strings.clone();
        let runtime_for_fallback = runtime.clone();
        let runtime_for_loading = runtime.clone();
        let retry_block = cx.entity().downgrade();

        let managed_local = matches!(source, ImageResolvedSource::Local(_));
        let mut frame_width: Option<Length> = explicit_width.then_some(max_width);
        let image = if managed_local {
            if let Some(asset) = runtime.asset_state.last_good()
                && let Some(render_image) = asset.render_image()
            {
                if let Some(natural_w) = natural_image_frame_width_px(
                    explicit_width,
                    asset.intrinsic_logical_size(),
                    f32::from(max_height),
                ) {
                    frame_width = Some(Length::Definite(px(natural_w).into()));
                }
                let image_el = img(render_image)
                    .when(frame_width.is_some(), |el| el.w_full())
                    .max_w(Length::Definite(relative(1.0)))
                    .max_h(max_height)
                    .object_fit(ObjectFit::Contain);
                if asset.has_transparency() {
                    // 仅对存在透明通道的本地 PNG/SVG 垫棋盘底纹，且按图片实际等比矩形绘制。
                    div()
                        .relative()
                        .when(frame_width.is_some(), |el| el.w_full())
                        .max_w(Length::Definite(relative(1.0)))
                        .max_h(max_height)
                        .child(gmark_ui::transparency_backdrop_canvas(
                            c.media_backdrop_light,
                            c.media_backdrop_dark,
                            c.media_backdrop_border,
                            asset.pixel_size(),
                        ))
                        .child(image_el)
                        .into_any_element()
                } else {
                    image_el.into_any_element()
                }
            } else if runtime.asset_state.error_message().is_some()
                && !runtime.asset_state.is_loading()
            {
                frame_width = Some(max_width);
                render_image_placeholder_with_retry(
                    &runtime,
                    Length::Definite(relative(1.0)),
                    placeholder_height,
                    &placeholder_theme,
                    &placeholder_strings,
                    retry_block,
                    retry_target,
                )
            } else {
                frame_width = Some(max_width);
                render_loading_placeholder(
                    &runtime,
                    Length::Definite(relative(1.0)),
                    placeholder_height,
                    &loading_theme,
                    &loading_strings,
                )
            }
        } else if let ImageResolvedSource::Remote(uri) = source {
            img(uri)
                .when(explicit_width, |el| el.w_full())
                .max_w(Length::Definite(relative(1.0)))
                .max_h(max_height)
                .object_fit(ObjectFit::Contain)
                .with_fallback(move || {
                    // 远端占位沿用既有 GPUI 加载回退，不绑定本地调度器重试，避免以空路径目标空转。
                    render_image_placeholder(
                        &runtime_for_fallback,
                        Length::Definite(relative(1.0)),
                        placeholder_height,
                        &placeholder_theme,
                        &placeholder_strings,
                    )
                    .into_any_element()
                })
                .with_loading(move || {
                    render_loading_placeholder(
                        &runtime_for_loading,
                        Length::Definite(relative(1.0)),
                        placeholder_height,
                        &loading_theme,
                        &loading_strings,
                    )
                })
                .into_any_element()
        } else {
            // 本地图片即便尚未绑定资产也禁止裸 `img(path)` 绕过尺寸/缓存/并发限制。
            render_loading_placeholder(
                &runtime,
                Length::Definite(relative(1.0)),
                placeholder_height,
                &loading_theme,
                &loading_strings,
            )
        };

        let selected = allow_resize && self.image_selected && !self.is_read_only();
        let resize_tooltip: SharedString = strings.image_resize.clone().into();
        let mut image_frame = div()
            .id("rendered-image-frame")
            .debug_selector(|| "rendered-image-frame".to_owned())
            .relative()
            .rounded(px(ms_blocks.image_radius))
            .overflow_hidden()
            .when_some(frame_width, |frame, width| frame.w(width))
            .max_w(Length::Definite(relative(1.0)))
            .child(image);
        if selected {
            image_frame = image_frame
                .border(px(1.0))
                .border_color(wb.focus_ring)
                .child(
                    div()
                        .id("image-resize-handle")
                        .debug_selector(|| "image-resize-handle".to_owned())
                        .absolute()
                        .right_0()
                        .bottom_0()
                        .w(px(14.0))
                        .h(px(14.0))
                        .rounded(px(3.0))
                        .border(px(2.0))
                        .border_color(wb.editor_surface)
                        .bg(wb.focus_ring)
                        .cursor(CursorStyle::PointingHand)
                        .tooltip(move |_window, cx| {
                            gmark_ui::ui_tooltip(resize_tooltip.clone(), cx)
                        })
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |block, event: &MouseDownEvent, _window, cx| {
                                block.start_image_resize(event.position.x, resize_basis_width, cx);
                                cx.stop_propagation();
                            }),
                        ),
                );
        }

        let mut container = div()
            .debug_selector(|| "rendered-image-content".to_owned())
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(ms_blocks.image_caption_gap))
            .child(image_frame);

        if let Some(title) = runtime
            .title
            .as_ref()
            .filter(|title| !title.trim().is_empty())
        {
            container = container.child(
                div()
                    .w_full()
                    .text_center()
                    .text_size(px(t.code_size))
                    .text_color(c.image_caption_text)
                    .child(SharedString::from(title.clone())),
            );
        }

        container.into_any_element()
    }

    pub(super) fn render_mermaid_content(
        &mut self,
        theme: &Theme,
        window: &Window,
        available_width: f32,
        content_height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let c = &theme.colors;
        let wb = &c.workbench;
        let d = &theme.dimensions;
        let t = &theme.markdown_style.typography;
        let raw = self
            .record
            .raw_fallback
            .as_deref()
            .unwrap_or_else(|| self.display_text())
            .to_string();

        let viewport_width = f32::from(window.viewport_size().width.max(px(1.0)));
        // 按 16px 量化可用宽度，避免窗口连续拖拽时逐像素重算并写出大量废弃 display 缓存。
        let quantized_width = quantize_mermaid_display_width(available_width.max(1.0));
        let palette = MermaidThemePalette::from_theme(theme);
        let key = preview_key(&raw, (quantized_width.to_bits(), palette));
        if self.mermaid_state().and_then(|state| state.preview_key) != Some(key) {
            let source = raw.clone();
            let task = cx.spawn(async move |this: WeakEntity<Block>, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let result = cx
                    .background_spawn(async move {
                        parse_mermaid_fence_source(&source)
                            .ok_or_else(|| "invalid Mermaid fence source".to_owned())
                            .and_then(|parsed| {
                                render_mermaid_svg_for_display_with_palette(
                                    &parsed,
                                    quantized_width,
                                    viewport_width,
                                    palette,
                                )
                                .map_err(|error| error.to_string())
                            })
                    })
                    .await;
                let _ = this.update(cx, |block, cx| {
                    let state = block.mermaid_state_mut();
                    if state.preview_key != Some(key) {
                        return;
                    }
                    state.preview_task = None;
                    match result {
                        Ok(rendered) => {
                            state.last_successful_render = Some(rendered);
                            state.successful_preview_key = Some(key);
                            state.render_error = None;
                        }
                        Err(error) => {
                            state.successful_preview_key = None;
                            state.render_error = Some(error);
                        }
                    }
                    cx.notify();
                });
            });
            let state = self.mermaid_state_mut();
            state.preview_key = Some(key);
            state.successful_preview_key = None;
            state.render_error = None;
            state.preview_task = Some(task);
        }
        match (
            self.mermaid_state()
                .and_then(|state| state.last_successful_render.as_ref()),
            self.mermaid_state()
                .and_then(|state| state.render_error.as_ref()),
        ) {
            (Some(rendered), None) => {
                render_mermaid_svg_content(rendered, d.block_padding_y, content_height)
            }
            (Some(rendered), Some(error)) => div()
                .id("mermaid-render-fallback")
                .debug_selector(|| "mermaid-render-fallback".to_owned())
                .w_full()
                .min_w(px(0.0))
                .max_w(Length::Definite(relative(1.0)))
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(render_mermaid_svg_content(
                    rendered,
                    d.block_padding_y,
                    // 渲染失败时必须为告警条预留空间，避免固定高度工作台把恢复入口
                    // 推到可视区域之外；成功 SVG 仍保持并继续作为可滚动预览显示。
                    (content_height - 26.0).max(1.0),
                ))
                .child(render_complex_warning(
                    format!("Mermaid render error: {error}"),
                    theme,
                    "mermaid-render-warning",
                ))
                .into_any_element(),
            (None, Some(error)) => div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .rounded_sm()
                .bg(wb.solid_surface)
                .px(px(d.block_padding_x))
                .py(px(d.block_padding_y))
                .text_size(px(t.text_size))
                .line_height(rems(t.text_line_height))
                .text_color(c.text_default)
                .child(SharedString::from(raw))
                .child(render_complex_warning(
                    format!("Mermaid render error: {error}"),
                    theme,
                    "mermaid-render-warning",
                ))
                .into_any_element(),
            (None, None) => div()
                .id("mermaid-render-pending")
                .debug_selector(|| "mermaid-render-pending".to_owned())
                .w_full()
                .h(px(content_height.max(1.0)))
                .rounded_sm()
                .bg(wb.editor_surface)
                .into_any_element(),
        }
    }
}
