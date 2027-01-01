// @author kongweiguang
//! Real production benchmark for `gmark-ui::theme` theme lookup, palette resolution,
//! and swatch derivation across built-in themes.

use criterion::{Criterion, criterion_group, criterion_main};
use gmark_config::{ThemeAppearance, ThemePalette};
use gmark_ui::theme::{Theme, ThemePackRegistry, resolve_theme_swatch, resolved_theme_id};
use gpui::WindowAppearance;
use std::hint::black_box;

fn bench_theme_resolution(c: &mut Criterion) {
    let palettes = [
        ThemePalette::GMark,
        ThemePalette::Paper,
        ThemePalette::Xcode,
        ThemePalette::Fleet,
        ThemePalette::Obsidian,
        ThemePalette::Claude,
    ];
    let appearances = [
        ThemeAppearance::Light,
        ThemeAppearance::Dark,
        ThemeAppearance::System,
    ];
    let registry = ThemePackRegistry::default();
    let summaries = registry.summaries();

    let mut group = c.benchmark_group("ui_theme");
    group.sample_size(20);
    group.bench_function("resolve_id_and_swatch_matrix", |b| {
        b.iter(|| {
            let mut count = 0usize;
            for palette in palettes {
                for appearance in appearances {
                    let id = resolved_theme_id(
                        black_box(appearance),
                        black_box(palette),
                        WindowAppearance::Dark,
                    );
                    count = count.wrapping_add(id.len());
                }
            }
            for summary in &summaries {
                let swatch = resolve_theme_swatch(&registry, black_box(summary));
                count = count.wrapping_add(usize::from(swatch.background.a > 0.0));
            }
            black_box(count);
        });
    });

    group.bench_function("build_builtin_light_dark", |b| {
        b.iter(|| {
            let light = Theme::gmark_light();
            let dark = Theme::gmark_dark();
            black_box(light.name.len() + dark.name.len());
        });
    });
    group.finish();
}

criterion_group!(benches, bench_theme_resolution);
criterion_main!(benches);
