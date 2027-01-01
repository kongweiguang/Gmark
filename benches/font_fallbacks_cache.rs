// @author kongweiguang
//! Real production benchmark for `gmark-source-tools::highlight_fenced_code` across
//! multiple languages plus `gmark-markdown` standard media link parsing.

use criterion::{Criterion, criterion_group, criterion_main};
use gmark_markdown::parse_standard_media_link;
use gmark_source_tools::highlight_fenced_code;
use std::hint::black_box;

fn bench_fenced_highlight_and_media_links(c: &mut Criterion) {
    let fences = [
        (
            Some("rust"),
            "pub fn add(a: usize, b: usize) -> usize { a + b }\n",
        ),
        (
            Some("json"),
            "{\"name\":\"gmark\",\"version\":\"2.0\",\"items\":[1,2,3]}\n",
        ),
        (
            Some("python"),
            "def greet(name: str) -> str:\n    return f'hello {name}'\n",
        ),
        (Some("bash"), "cargo test --workspace --locked\n"),
    ];
    let links = [
        "![Diagram](./assets/arch.png \"Architecture\")",
        "![Demo clip](./media/walkthrough.mp4)",
        "![Audio sample](./audio/voice.ogg)",
        "[Guide](./docs/guide.md)",
    ];

    let mut group = c.benchmark_group("fenced_highlight_and_media");
    group.sample_size(20);

    group.bench_function("highlight_fenced_code_4_langs", |b| {
        b.iter(|| {
            let mut spans = 0usize;
            for (lang, code) in fences {
                spans = spans.wrapping_add(
                    highlight_fenced_code(black_box(lang), black_box(code))
                        .spans
                        .len(),
                );
            }
            black_box(spans);
        });
    });

    group.bench_function("parse_standard_media_links", |b| {
        b.iter(|| {
            let mut hits = 0usize;
            for link in links {
                hits = hits.wrapping_add(usize::from(
                    parse_standard_media_link(black_box(link), None).is_some(),
                ));
            }
            black_box(hits);
        });
    });

    group.finish();
}

criterion_group!(benches, bench_fenced_highlight_and_media_links);
criterion_main!(benches);
