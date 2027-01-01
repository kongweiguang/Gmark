// @author kongweiguang
//! Real production benchmark for `gmark-ui::i18n::I18nManager` catalog creation,
//! language switching, and Arc string lookup.

use criterion::{Criterion, criterion_group, criterion_main};
use gmark_ui::i18n::{I18nManager, language_id_for_locale_preferences};
use std::hint::black_box;

fn bench_i18n_catalog(c: &mut Criterion) {
    let mut group = c.benchmark_group("i18n_catalog");
    group.sample_size(20);

    group.bench_function("new_en_us", |b| {
        b.iter(|| {
            let mgr = I18nManager::new_with_language_id(black_box("en-US"));
            black_box(mgr.current_language_id().len());
        });
    });

    group.bench_function("new_zh_cn", |b| {
        b.iter(|| {
            let mgr = I18nManager::new_with_language_id(black_box("zh-CN"));
            black_box(mgr.current_language_id().len());
        });
    });

    let mgr = I18nManager::new_with_language_id("zh-CN");
    group.bench_function("strings_arc_borrow_and_locale_match", |b| {
        b.iter(|| {
            let strings = mgr.strings();
            let resolved = language_id_for_locale_preferences(black_box(["zh-Hans-CN", "en-US"]));
            black_box(strings.menu_file.len() + resolved.len());
        });
    });

    group.finish();
}

criterion_group!(benches, bench_i18n_catalog);
criterion_main!(benches);
