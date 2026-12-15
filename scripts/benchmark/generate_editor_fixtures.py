# @author kongweiguang

"""Generate deterministic, repeatable GMark editor benchmark fixtures.

The mixed fixtures deliberately stay outside gmark-docs and the repository so
large files never pollute user-authored samples. Every size target is exact in
bytes (or exact in physical lines for the 100k-line fixture); a manifest records
the SHA-256, line count, and generation parameters needed to reproduce a run.
Two small ordinary-prose fixtures (short/long alternating paragraphs) mirror
the internal probe model for exact head/mid/end line checks.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from pathlib import Path

AUTHOR = "kongweiguang"
GENERATOR_VERSION = 2

ASSET_SVG = """<svg xmlns="http://www.w3.org/2000/svg" width="320" height="120" viewBox="0 0 320 120">
  <rect width="320" height="120" rx="8" fill="#f4f1ea"/>
  <path d="M24 84 L96 36 L160 72 L232 28 L296 60" fill="none" stroke="#2563eb" stroke-width="4"/>
  <circle cx="96" cy="36" r="6" fill="#b23a1c"/>
  <circle cx="232" cy="28" r="6" fill="#b23a1c"/>
</svg>
"""


def build_cycle(cycle: int) -> list[str]:
    """Build one mixed-Markdown block that exercises every required construct.

    Using a complete block keeps fenced code, formulas, tables, and footnotes
    syntactically valid whenever the byte-sized fixtures stop between blocks.
    """
    long_sentence = (
        "这是一段用于测量长行折行与局部重排的基准文字，包含中文、English words、"
        "数字 0123456789 与标点符号；"
    )
    long_line = long_sentence * 8
    return [
        f"# 章节 {cycle}",
        "",
        f"## 小节 {cycle}",
        "",
        f"这是第 {cycle} 组基准正文，用于评估普通段落编辑、解析与渲染性能。Unicode：中文、日本語、emoji 😀。",
        "",
        long_line,
        "",
        f"- 一级列表项 {cycle}",
        f"  - 二级嵌套项 {cycle}-a",
        f"    - 三级嵌套项 {cycle}-b",
        f"- 同级续项 {cycle}",
        "",
        f"> 引用块 {cycle}：用于评估引用与段落布局。",
        "",
        "| 列 A | 列 B | 列 C |",
        "| --- | --- | --- |",
        f"| row-{cycle} | value-{cycle} | 说明 {cycle} |",
        f"| row-{cycle}-b | value-{cycle}-b | 补充 {cycle} |",
        "",
        f"行内公式 $E = mc^2 + a_{{{cycle}}}^2$ 与独立公式：",
        "",
        "$$",
        f"\\int_0^1 x^{{{cycle}}} \\, dx = \\frac{{1}}{{{cycle} + 1}}",
        "$$",
        "",
        "```mermaid",
        "graph TD",
        f"    A{cycle}[开始] --> B{cycle}[解析]",
        f"    B{cycle} --> C{cycle}[渲染]",
        "```",
        "",
        "![基准图](assets/bench.svg)",
        "",
        f"- [x] 已完成任务 {cycle}",
        f"- [ ] 待办任务 {cycle}",
        "",
        f"脚注引用[^fn-{cycle}]。",
        "",
        f"[^fn-{cycle}]: 脚注内容 {cycle}。",
        "",
    ]


def build_chunk(start_cycle: int, cycles: int) -> list[str]:
    """Build a reusable multi-cycle chunk so 100 MB/1 GB fixtures finish quickly.

    Chunk reuse preserves deterministic bytes while avoiding Python-level string
    formatting on every cycle for the largest paged-source fixtures.
    """
    lines: list[str] = []
    for offset in range(cycles):
        lines.extend(build_cycle(start_cycle + offset))
    return lines


def sha256_file(path: Path) -> str:
    """Hash large fixtures in chunks to avoid holding whole files in memory."""
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        while chunk := handle.read(1024 * 1024):
            digest.update(chunk)
    return digest.hexdigest()


def write_exact_bytes(path: Path, target_bytes: int) -> dict[str, object]:
    """Stream a rich Markdown fixture to an exact UTF-8 byte size.

    The final bytes are padded with ASCII comment/fill lines and spaces so file
    length is exact without splitting multi-byte UTF-8 sequences.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    cycle = 1
    total = 0
    lines = 0
    chunk_lines = build_chunk(1, 64)
    # Join with real newlines: Markdown constructs must be one physical line each,
    # otherwise tables, headings, and fenced blocks collapse into one giant line.
    chunk_bytes = ("\n".join(chunk_lines) + "\n").encode("utf-8")
    repeats = 0
    with path.open("wb") as handle:
        # Reusing the first chunk keeps 1 GB generation fast; cycle markers stay
        # valid because duplicate headings are legal Markdown.
        while total + len(chunk_bytes) <= target_bytes:
            handle.write(chunk_bytes)
            total += len(chunk_bytes)
            lines += len(chunk_lines)
            repeats += 1
        while True:
            unit_lines = build_cycle(cycle)
            data = ("\n".join(unit_lines) + "\n").encode("utf-8")
            if total + len(data) > target_bytes:
                break
            handle.write(data)
            total += len(data)
            lines += len(unit_lines)
            cycle += 1
        fill_index = 1
        while target_bytes - total > 0:
            remaining = target_bytes - total
            fill = f"<!-- bench-fill-{fill_index} -->\n".encode("ascii")
            if len(fill) > remaining:
                pad = b" " * remaining
                handle.write(pad)
                total += len(pad)
                lines += 0 if remaining == 0 else 1
                break
            handle.write(fill)
            total += len(fill)
            lines += 1
            fill_index += 1
    assert total == target_bytes
    return {
        "size_bytes": target_bytes,
        "lines": lines,
        "chunk_repeats": repeats,
        "sha256": sha256_file(path),
    }


def write_exact_lines(path: Path, target_lines: int) -> dict[str, object]:
    """Stream a mixed Markdown fixture with an exact physical line count.

    Each line is newline-terminated so line-oriented editors and paged backends
    agree on the 100,000-line scale. Remaining lines use valid heading paragraphs
    rather than truncating fenced or table blocks mid-construct.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    cycle = 1
    written_lines = 0
    size = 0
    with path.open("wb") as handle:
        while written_lines < target_lines:
            unit_lines = build_cycle(cycle)
            if written_lines + len(unit_lines) > target_lines:
                break
            data = ("\n".join(unit_lines) + "\n").encode("utf-8")
            handle.write(data)
            size += len(data)
            written_lines += len(unit_lines)
            cycle += 1
        fill_index = 1
        while written_lines < target_lines:
            data = f"## 基准填充行 {fill_index}\n".encode("utf-8")
            handle.write(data)
            size += len(data)
            written_lines += 1
            fill_index += 1
    assert written_lines == target_lines
    return {
        "size_bytes": size,
        "lines": written_lines,
        "cycle_blocks": cycle - 1,
        "sha256": sha256_file(path),
    }


def build_plain_paragraph_fixture(paragraph_count: int) -> str:
    """Build ordinary alternating short/long paragraphs without rich Markdown.

    Short paragraphs use even indices and long paragraphs odd indices; each is
    one physical line, separated by one blank line, with a trailing newline.
    This matches internal_performance_probe_tests.rs build_mixed_paragraph_fixture
    so typing_plain/proof_plain can target real prose lines (1/501/999 and
    1/50001/99999) instead of headings or tables from the mixed fixture.
    """
    parts: list[str] = []
    for index in range(paragraph_count):
        if index > 0:
            parts.append("\n\n")
        if index % 2 == 0:
            parts.append(f"Paragraph {index} short line.")
        else:
            parts.append(f"Paragraph {index} long line")
            parts.append(
                " with ordinary words and phrases for local typing checks; "
                "repeated mixed short and long paragraph text."
            )
    parts.append("\n")
    return "".join(parts)


def write_plain_paragraph_fixture(path: Path, paragraph_count: int) -> dict[str, object]:
    """Write the exact UTF-8 LF plain fixture and verify probe-identical bytes."""
    path.parent.mkdir(parents=True, exist_ok=True)
    data = build_plain_paragraph_fixture(paragraph_count).encode("utf-8")
    expected_size = 38639 if paragraph_count == 500 else 3963889
    if len(data) != expected_size:
        raise SystemExit(f"Unexpected plain fixture size for {path}: {len(data)} != {expected_size}")
    path.write_bytes(data)
    return {
        "size_bytes": len(data),
        "lines": len(data.decode("utf-8").split("\n")),
        "paragraphs": paragraph_count,
        "sha256": hashlib.sha256(data).hexdigest(),
    }


def main() -> int:
    """Create the complete fixture matrix plus a reproducible manifest."""
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", required=True, help="Isolated fixture directory")
    parser.add_argument(
        "--skip-gigabyte",
        action="store_true",
        help="Skip the 1 GB paged-source fixture for quick smoke runs",
    )
    parser.add_argument("--verify-only", action="store_true")
    args = parser.parse_args()

    out = Path(args.out).resolve()
    out.mkdir(parents=True, exist_ok=True)
    assets = out / "assets"
    assets.mkdir(parents=True, exist_ok=True)
    svg_path = assets / "bench.svg"
    svg_bytes = ASSET_SVG.encode("utf-8")
    if not args.verify_only:
        svg_path.write_bytes(svg_bytes)

    targets = [
        ("mixed-10kb.md", 10_000, "10 KB"),
        ("mixed-100kb.md", 100_000, "100 KB"),
        ("mixed-1mb.md", 1_000_000, "1 MB"),
        ("mixed-5mb.md", 5_000_000, "5 MB"),
        ("mixed-10mb.md", 10_000_000, "10 MB"),
        ("mixed-100mb.md", 100_000_000, "100 MB"),
    ]
    if not args.skip_gigabyte:
        targets.append(("mixed-1gb.md", 1_000_000_000, "1 GB"))

    manifest: dict[str, object] = {
        "author": AUTHOR,
        "generator_version": GENERATOR_VERSION,
        "generated_by": "scripts/benchmark/generate_editor_fixtures.py",
        "fixture_root": str(out),
        "asset": {
            "path": str(svg_path),
            "size_bytes": len(svg_bytes),
            "sha256": hashlib.sha256(svg_bytes).hexdigest(),
        },
        "fixtures": [],
    }

    for name, target_bytes, label in targets:
        path = out / name
        if args.verify_only:
            if not path.is_file():
                raise SystemExit(f"Missing fixture: {path}")
            info = {
                "size_bytes": path.stat().st_size,
                "lines": sum(1 for _ in path.open("rb")),
                "sha256": sha256_file(path),
            }
            if path.stat().st_size != target_bytes:
                raise SystemExit(f"Unexpected size for {path}: {info['size_bytes']}")
        else:
            print(f"generating {name} ({label})...", flush=True)
            info = write_exact_bytes(path, target_bytes)
        manifest["fixtures"].append(
            {
                "name": name,
                "label": label,
                "path": str(path),
                "target_bytes": target_bytes,
                **info,
            }
        )

    for name, target_lines, label in [
        ("mixed-1k-lines.md", 1_000, "1k lines"),
        ("mixed-100k-lines.md", 100_000, "100k lines"),
    ]:
        lines_path = out / name
        if args.verify_only:
            if not lines_path.is_file():
                raise SystemExit(f"Missing fixture: {lines_path}")
            info = {
                "size_bytes": lines_path.stat().st_size,
                "lines": sum(1 for _ in lines_path.open("rb")),
                "sha256": sha256_file(lines_path),
            }
            if info["lines"] != target_lines:
                raise SystemExit(f"Unexpected line count for {name}: {info['lines']}")
        else:
            print(f"generating {name} ({label})...", flush=True)
            info = write_exact_lines(lines_path, target_lines)
        manifest["fixtures"].append(
            {
                "name": name,
                "label": label,
                "path": str(lines_path),
                "target_lines": target_lines,
                **info,
            }
        )

    for name, paragraph_count, label, target_zero, target_one in [
        ("plain-1k-lines.md", 500, "1k ordinary paragraphs", [0, 500, 998], [1, 501, 999]),
        ("plain-100k-lines.md", 50000, "100k ordinary paragraphs", [0, 50000, 99998], [1, 50001, 99999]),
    ]:
        plain_path = out / name
        expected_data = build_plain_paragraph_fixture(paragraph_count).encode("utf-8")
        if args.verify_only:
            if not plain_path.is_file():
                raise SystemExit(f"Missing fixture: {plain_path}")
            actual_data = plain_path.read_bytes()
            if actual_data != expected_data:
                raise SystemExit(f"Plain fixture content mismatch: {plain_path}")
            info = {
                "size_bytes": len(actual_data),
                "lines": len(actual_data.decode("utf-8").split("\n")),
                "paragraphs": paragraph_count,
                "sha256": hashlib.sha256(actual_data).hexdigest(),
            }
        else:
            print(f"generating {name} ({label})...", flush=True)
            info = write_plain_paragraph_fixture(plain_path, paragraph_count)
        manifest["fixtures"].append(
            {
                "name": name,
                "label": label,
                "path": str(plain_path),
                "fixture_kind": "ordinary_alternating_paragraphs",
                "target_source_lines_zero_based": target_zero,
                "target_lines_one_based": target_one,
                "rich_markdown_constructs": False,
                **info,
            }
        )

    manifest_path = out / "manifest.json"
    manifest_path.write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )
    print(f"manifest: {manifest_path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
