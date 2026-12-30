// @author kongweiguang

use gpui::{FontRun, PlatformTextSystem, RenderGlyphParams, font, point, px};
use gpui_renderer_wgpu::CosmicTextSystem;
use std::borrow::Cow;
use std::sync::Arc;

/// 使用实际光栅及其边界比较，确保斜体状态进入图集缓存键与绘制链路。
fn glyph_image(
    system: &CosmicTextSystem,
    font_id: gpui::FontId,
    glyph_id: gpui::GlyphId,
) -> anyhow::Result<(gpui::Bounds<gpui::DevicePixels>, Vec<u8>)> {
    let params = RenderGlyphParams {
        font_id,
        glyph_id,
        font_size: px(32.0),
        subpixel_variant: point(0, 0),
        scale_factor: 1.0,
        is_emoji: false,
        subpixel_rendering: false,
        dilation: 0,
    };
    let bounds = system.glyph_raster_bounds(&params)?;
    let (_, image) = system.rasterize_glyph(&params, bounds)?;
    Ok((bounds, image))
}

/// 只有直立字面的家族应保留斜体请求，合成结果不能复用常规字形缓存。
#[test]
fn synthetic_italic_survives_shaping_and_rasterization() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts("Fira Mono");
    system.add_fonts(vec![Cow::Borrowed(include_bytes!(
        "fixtures/FiraMono-Medium.ttf"
    ))])?;
    let normal = system.font_id(&font("Fira Mono"))?;
    let italic = system.font_id(&font("Fira Mono").italic())?;
    assert_ne!(
        normal, italic,
        "synthetic style requires a distinct cache key"
    );

    let layout = |id| {
        system.layout_line(
            "A",
            px(32.0),
            &[FontRun {
                len: 1,
                font_id: id,
            }],
        )
    };
    let upright = layout(normal);
    let slanted = layout(italic);
    assert_eq!(
        upright.width, slanted.width,
        "slant should not move the caret"
    );
    let upright_run = &upright.runs[0];
    let slanted_run = &slanted.runs[0];
    assert_eq!(upright_run.font_id, normal);
    assert_eq!(slanted_run.font_id, italic);
    let upright_image = glyph_image(&system, normal, upright_run.glyphs[0].id)?;
    let slanted_image = glyph_image(&system, italic, slanted_run.glyphs[0].id)?;
    assert_ne!(upright_image, slanted_image);
    assert_eq!(
        upright_image,
        glyph_image(&system, normal, upright_run.glyphs[0].id)?
    );

    let mut oblique_font = font("Fira Mono");
    oblique_font.style = gpui::FontStyle::Oblique;
    let oblique = system.font_id(&oblique_font)?;
    assert_eq!(oblique, italic);
    assert_eq!(layout(oblique).runs[0].font_id, italic);
    Ok(())
}

/// 系统后备字体也必须按字形携带合成标记，并且不能污染后续常规字形。
#[test]
fn fallback_glyph_keeps_synthesis_without_poisoning_upright_cache() -> anyhow::Result<()> {
    let system = CosmicTextSystem::new_without_system_fonts("Fira Mono");
    system.add_fonts(vec![
        Cow::Borrowed(include_bytes!("fixtures/FiraMono-Medium.ttf")),
        Cow::Borrowed(include_bytes!("fixtures/NotoSansHebrew.ttf")),
    ])?;
    let normal = system.font_id(&font("Fira Mono"))?;
    let italic = system.font_id(&font("Fira Mono").italic())?;
    let text = "Aא";
    let layout = |id| {
        system.layout_line(
            text,
            px(32.0),
            &[FontRun {
                len: text.len(),
                font_id: id,
            }],
        )
    };
    let slanted = layout(italic);
    let upright = layout(normal);
    assert_eq!(upright.width, slanted.width);
    let hebrew = |layout: &gpui::LineLayout| {
        layout
            .runs
            .iter()
            .find_map(|run| {
                run.glyphs
                    .iter()
                    .find(|glyph| glyph.index == 1)
                    .map(|glyph| (run.font_id, glyph.id))
            })
            .expect("Hebrew glyph should be shaped")
    };
    let (italic_fallback, italic_glyph) = hebrew(&slanted);
    let (normal_fallback, normal_glyph) = hebrew(&upright);
    assert_ne!(italic_fallback, normal_fallback);
    assert_ne!(
        glyph_image(&system, italic_fallback, italic_glyph)?,
        glyph_image(&system, normal_fallback, normal_glyph)?
    );
    assert_eq!(hebrew(&layout(normal)), (normal_fallback, normal_glyph));
    Ok(())
}

/// 安装真实斜体后应选择真实字面，旧合成 ID 仍可用于已缓存的排版。
#[test]
fn newly_installed_italic_face_is_not_slanted_twice() -> anyhow::Result<()> {
    let system = Arc::new(CosmicTextSystem::new_without_system_fonts("Fira Mono"));
    system.add_fonts(vec![Cow::Borrowed(include_bytes!(
        "fixtures/FiraMono-Medium.ttf"
    ))])?;
    let text_system = gpui::TextSystem::new(system.clone());
    let requested = font("Inter Variable").italic();
    let synthetic = text_system.resolve_font(&requested);
    text_system.add_fonts(vec![Cow::Borrowed(include_bytes!(
        "fixtures/InterVariable-Italic.ttf"
    ))])?;
    let actual = text_system.resolve_font(&requested);
    assert_ne!(synthetic, actual);
    assert_eq!(
        system.font_weight_and_style(actual)?.1,
        gpui::FontStyle::Italic
    );
    let other = CosmicTextSystem::new_without_system_fonts("Inter Variable");
    other.add_fonts(vec![Cow::Borrowed(include_bytes!(
        "fixtures/InterVariable-Italic.ttf"
    ))])?;
    let plain_face = other.font_id(&font("Inter Variable"))?;
    let glyph = system.glyph_for_char(actual, 'A').expect("Inter A glyph");
    let other_glyph = other
        .glyph_for_char(plain_face, 'A')
        .expect("Inter A glyph");
    assert_eq!(
        glyph_image(&system, actual, glyph)?,
        glyph_image(&other, plain_face, other_glyph)?
    );
    assert_ne!(
        glyph_image(
            &system,
            synthetic,
            system
                .glyph_for_char(synthetic, 'A')
                .expect("regular A glyph")
        )?,
        glyph_image(&system, actual, glyph)?
    );
    Ok(())
}

/// 缓存中的合成 ID 在用户指定的备用家族后来安装时，也必须使用最新备用链。
#[test]
fn synthetic_font_refreshes_user_fallback_chain_after_install() -> anyhow::Result<()> {
    let system = Arc::new(CosmicTextSystem::new_without_system_fonts("Fira Mono"));
    system.add_fonts(vec![
        Cow::Borrowed(include_bytes!("fixtures/FiraMono-Medium.ttf")),
        Cow::Borrowed(include_bytes!("fixtures/InterVariable-Italic.ttf")),
    ])?;
    let text_system = gpui::TextSystem::new(system.clone());
    let mut request = font("Fira Mono").italic();
    request.fallbacks = Some(gpui::FontFallbacks::from_fonts(vec!["KaTeX_Main".into()]));
    let old_id = text_system.resolve_font(&request);
    text_system.add_fonts(vec![Cow::Borrowed(include_bytes!(
        "fixtures/KaTeX_Main-Regular.ttf"
    ))])?;
    let refreshed = text_system.resolve_font(&request);
    assert_eq!(old_id, refreshed, "existing glyph caches retain stable ids");
    // Inter 与 KaTeX 都覆盖 ∅，但 Fira 不覆盖；因此只有用户备用链能决定选择。
    let text = "A∅";
    let layout = system.layout_line(
        text,
        px(32.0),
        &[FontRun {
            len: text.len(),
            font_id: refreshed,
        }],
    );
    let fallback = layout
        .runs
        .iter()
        .find(|run| run.glyphs.iter().any(|glyph| glyph.index == 1))
        .expect("fallback glyph");
    let desired = system.font_id(&font("KaTeX_Main").italic())?;
    assert_eq!(
        fallback.font_id, desired,
        "configured fallback must precede the system fallback"
    );
    Ok(())
}
