//! @author kongweiguang
//! Shared deterministic fixture generators for GMark's real production benchmarks.
//!
//! Every `*.rs` directly under `benches/` is auto-discovered as its own Criterion
//! binary; subdirectories like `common/` are shared helper modules. All fixtures
//! below feed real `gmark_*` crate APIs — zero mock types live in this module.

#![allow(dead_code)]

use std::fmt::Write as _;
use std::io::Write as _;

/// Generates rich Markdown (headings, inline emphasis, links, footnotes, code
/// fences, blockquotes, lists, callouts, and small tables) up to roughly
/// `target_bytes`. Deterministic so baseline runs across commits stay comparable.
pub fn markdown_document(target_bytes: usize) -> String {
    const SECTION: &str = "\
## Section Heading With **Bold**, *Italic*, and `inline_code`\n\
\n\
Paragraph explaining [GMark documentation](https://example.com/docs \"Title\") with a footnote[^note1], ~~deleted~~ text, ==highlighted== phrases, and UTF-8 中文内容用于测试边界。\n\
\n\
> Quoted insight referencing `PieceTree` and incremental syntax indexing.\n\
\n\
- First list item with **nested *emphasis***\n\
- [x] Completed task item referencing [guide](./guide.md)\n\
- [ ] Pending task item for benchmark coverage\n\
\n\
```rust\n\
pub fn compute_index(items: &[u64]) -> u64 {\n\
    items.iter().copied().fold(0, u64::saturating_add)\n\
}\n\
```\n\
\n\
| Key | Value | Unit | Notes |\n\
| --- | ---: | :---: | --- |\n\
| latency | 12.4 | ms | p95 target |\n\
| memory | 48.0 | MiB | resident |\n\
\n\
[^note1]: Reference footnote body describing benchmark repeatability.\n\
\n";

    let mut out = String::with_capacity(target_bytes + SECTION.len());
    out.push_str("# GMark Real Benchmark Document\n\n");
    let mut index = 0usize;
    while out.len() < target_bytes {
        let _ = writeln!(out, "<!-- block:{index} -->");
        out.push_str(SECTION);
        index += 1;
    }
    out
}

/// Generates a deterministic GFM pipe table with `rows` data rows and `cols` columns.
pub fn markdown_table(rows: usize, cols: usize) -> String {
    let mut out = String::with_capacity(rows * cols * 16 + 256);
    out.push('|');
    for c in 0..cols {
        let _ = write!(out, " Col {c} |");
    }
    out.push('\n');
    out.push('|');
    for c in 0..cols {
        let sep = match c % 3 {
            0 => " --- |",
            1 => " ---: |",
            _ => " :---: |",
        };
        out.push_str(sep);
    }
    out.push('\n');
    for r in 0..rows {
        out.push('|');
        for c in 0..cols {
            let _ = write!(out, " r{r}c{c} value_{} |", (r * 31 + c * 17) % 997);
        }
        out.push('\n');
    }
    out
}

/// Generates realistic Rust source text with roughly `target_lines` lines for
/// tree-sitter highlighting, folding, symbol extraction, and scope scanning.
pub fn rust_source(target_lines: usize) -> String {
    let mut out = String::with_capacity(target_lines * 42);
    out.push_str("// @author benchmark-fixture\nuse std::collections::HashMap;\n\n");
    let mut line_count = 3usize;
    let mut idx = 0usize;
    while line_count < target_lines {
        let _ = writeln!(
            out,
            "/// Documentation for entry processor {idx}.\npub struct Processor{idx} {{\n    pub id: u64,\n    pub name: String,\n    pub cache: HashMap<String, usize>,\n}}\n\nimpl Processor{idx} {{\n    pub fn run(&mut self, input: &str) -> Result<usize, &'static str> {{\n        if input.is_empty() {{\n            return Err(\"empty input\");\n        }}\n        let key = format!(\"item-{idx}-{{}}\", input.len());\n        let score = self.id.wrapping_add(input.len() as u64) as usize;\n        self.cache.insert(key, score);\n        match score % 3 {{\n            0 => Ok(score),\n            1 => Ok(score + 1),\n            _ => Ok(score.saturating_sub(1)),\n        }}\n    }}\n}}\n"
        );
        line_count += 22;
        idx += 1;
    }
    out
}

/// Generates deterministic CSV bytes with `rows` data rows and `cols` columns.
pub fn csv_document(rows: usize, cols: usize) -> String {
    let mut out = String::with_capacity(rows * cols * 12 + 256);
    for c in 0..cols {
        if c > 0 {
            out.push(',');
        }
        let _ = write!(out, "col_{c}");
    }
    out.push('\n');
    for r in 0..rows {
        for c in 0..cols {
            if c > 0 {
                out.push(',');
            }
            match c % 4 {
                0 => {
                    let _ = write!(out, "{}", (r * 7919) % 100_000);
                }
                1 => {
                    let _ = write!(out, "\"item-{:06}, group-{}\"", r, r % 19);
                }
                2 => {
                    let _ = write!(out, "{}.{:02}", (r * 13) % 9_999, r % 100);
                }
                _ => {
                    let _ = write!(out, "tag_{}", (r + c * 3) % 37);
                }
            }
        }
        out.push('\n');
    }
    out
}

/// Generates a valid JSON document with `node_count` nested entries for
/// `gmark_plugin_structured::json_graph_model` parsing and layout benchmarks.
pub fn json_document(node_count: usize) -> String {
    let mut out = String::with_capacity(node_count * 120 + 64);
    out.push_str("{\"root\":{\"items\":[");
    for i in 0..node_count {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"id\":{i},\"name\":\"node-{i}\",\"active\":{},\"score\":{}.5,\"meta\":{{\"group\":\"g{}\",\"tags\":[\"a\",\"b{i}\"]}}}}",
            i % 2 == 0,
            i * 3,
            i % 16
        );
    }
    out.push_str("]}}");
    out
}

/// Generates a realistic HTML fragment containing safe formatting, attributes,
/// links, tables, and unsafe tags to exercise sanitization and conversion.
pub fn html_fragment(sections: usize) -> String {
    let mut out = String::with_capacity(sections * 320);
    out.push_str("<article class=\"doc-body\">");
    for i in 0..sections {
        let _ = write!(
            out,
            "<section id=\"s-{i}\" data-idx=\"{i}\"><h2>Heading {i}</h2><p class=\"lead\" style=\"color:#333\">Text with <strong>bold</strong>, <em>italic</em>, and <a href=\"https://example.com/{i}\" title=\"Link {i}\">link {i}</a>.</p><table><tr><th>K</th><th>V</th></tr><tr><td>k{i}</td><td>{i}</td></tr></table><script>window.x={i}</script></section>"
        );
    }
    out.push_str("</article>");
    out
}

/// Writes `bytes` to a flushed temporary file so disk-backed paged benchmarks
/// measure genuine filesystem I/O and cache behavior.
pub fn write_temp_file(bytes: &[u8]) -> tempfile::NamedTempFile {
    let mut file = tempfile::NamedTempFile::new().expect("create benchmark tempfile");
    file.write_all(bytes).expect("write benchmark tempfile");
    file.flush().expect("flush benchmark tempfile");
    file
}

/// Prefixes UTF-8 bytes with a standard BOM (`EF BB BF`).
pub fn utf8_with_bom(body: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(3 + body.len());
    bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    bytes.extend_from_slice(body.as_bytes());
    bytes
}
