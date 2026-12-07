<!-- @author kongweiguang -->

<div align="center">
  <img src="assets/icon/gmark-icon-256.png" width="80" alt="Gmark icon" />
  <h1>Gmark</h1>
  <p><strong>Markdown writing, raw source editing, and structured data viewing in one local-first desktop workbench.</strong></p>
  <p>Edit directly in Live view, keep exact control in Source view, and inspect JSON Graph, CSV/TSV tables, and PDF documents locally.</p>
  <p>
    <strong>English</strong>
    ·
    <a href="README.zh-CN.md">简体中文</a>
  </p>
  <p>
    <a href="https://github.com/kongweiguang/gmark/releases">Download</a>
    ·
    <a href="#quick-start">Quick Start</a>
    ·
    <a href="gmark-docs/README.md">Examples</a>
    ·
    <a href="https://github.com/kongweiguang/gmark/issues">Issues</a>
  </p>
</div>

<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/gmark-hero-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/gmark-hero-light.png" />
    <img
      src="assets/screenshots/gmark-hero-light.png"
      width="1040"
      alt="Full Gmark window with the workspace tree on the left and a Markdown document in Live view showing headings, inline formatting, and math formulas"
    />
  </picture>
</div>

Gmark is built with Rust and GPUI. Documents remain plain files on disk: no account is required, nothing is uploaded for editing, and Markdown is never converted into a proprietary format. This document describes **v0.2.16**; see [GitHub Releases](https://github.com/kongweiguang/gmark/releases/latest) for the latest stable release and installers.

## One Markdown File, Four Views

| View | Purpose |
| --- | --- |
| **Live** | Edit rendered headings, lists, tasks, tables, callouts, math formulas, and other content blocks directly. |
| **Source** | Edit raw text precisely with line numbers, syntax highlighting, and structural folding. |
| **Split** | View source and rendered output side by side when proofing syntax or complex documents. |
| **Preview** | Hide editing chrome for focused reading, review, and presentation. |

All four views share the same underlying Markdown file. Below is the Split view of the [Markdown basics sample](gmark-docs/markdown/01-markdown-basics.md).

<p align="center">
  <img
    src="assets/screenshots/gmark-markdown-split.png"
    width="1040"
    alt="Gmark Split view showing Markdown source on the left alongside rendered headings, blockquotes, and nested lists on the right"
  />
</p>

Markdown currently supports:

- Headings, paragraphs, bold, italic, strikethrough, underline, superscript, subscript, inline code, links, and images.
- Ordered, unordered, and task lists, blockquotes, GFM callouts, footnotes, definition lists, horizontal rules, and comments.
- Native tables, syntax-highlighted code blocks, inline and block math formulas, Mermaid diagrams, a safe HTML subset, and local asset cards.
- Selection formatting toolbar, block actions gutter, context menu, slash menu, command palette, and copy as Markdown.
- Find and replace, go to line, spell checking, marker and bracket auto-pairing, heading and callout folding, focus mode, and typewriter mode.

## Structured Data, Made Readable

### JSON Graph

Standard JSON files open in an interactive graph by default. You can search nodes, zoom the canvas, collapse branches, focus a subtree, inspect JSONPath, and jump to the corresponding source location. Validated edits made in the graph write back to the same JSON text.

<p align="center">
  <img
    src="assets/screenshots/gmark-json-graph.png"
    width="1040"
    alt="Gmark JSON Graph in dark mode showing the root object and features, workspace, and checks nodes with zoom controls"
  />
</p>

The graph displays up to 1,500 items per view, and in-graph edits support target source slices up to 256 KiB. JSONL / NDJSON files can be inspected record by record and switched to Source view at any time.

### CSV and TSV

CSV, TSV, and TAB files open in an editable table by default. You can edit cells, insert or delete rows and columns, filter and sort, drag or double-click to resize columns, freeze the first column, or switch to Source view. The screenshot below shows the [CSV sample](gmark-docs/data/table/sample.csv).

<p align="center">
  <img
    src="assets/screenshots/gmark-csv-table.png"
    width="1040"
    alt="Gmark light-mode table showing 12 rows and 6 columns of CSV data with filter, freeze first column, and add row controls"
  />
</p>

## Native PDF Reading

PDF files render page by page in read-only mode with zoom, fit-to-width or fit-to-page, full-text search, and text selection for copying. From the PDF menu, choose **Outline** to navigate by bookmarks in the sidebar, or **Document Info** to view the file format and path. Below is the first page of the [PDF sample](gmark-docs/data/pdf/sample.pdf).

<p align="center">
  <img
    src="assets/screenshots/gmark-pdf-viewer.png"
    width="1040"
    alt="Gmark PDF reader showing the first page of the sample document with page number, zoom, fit-to-width, and search controls"
  />
</p>

## Settings & Default Opening Modes

Settings are organized into nine sections across three groups, with a search box at the top:

- **Basics & Appearance**: General, Appearance & Themes, Workbench & Status Bar
- **Documents & Formats**: Editor, Files & Opening Modes, Markdown
- **System & Extensions**: Shortcuts, Plugins, About & Updates

In **Files & Opening Modes**, you can choose Live, Source, Split, or Preview independently for Markdown, JSON, JSONL, and CSV / TSV. SVG opens in Preview by default, with Source and Split also available. Images and PDFs always open in read-only Preview, and plain text always opens in Source. The same page lets you adjust the large-file threshold so pageable text files above the limit open in Paged Source automatically.

<p align="center">
  <img
    src="assets/screenshots/gmark-settings.png"
    width="1040"
    alt="Gmark v0.2.16 Settings page with nine sections in three groups on the left and default opening modes per format on the right"
  />
</p>

## Capabilities

| Area | Implemented Features |
| --- | --- |
| **Markdown Editing** | Live / Source / Split / Preview, extended Markdown, tables, callouts, tasks, footnotes, safe HTML, and local asset cards. |
| **Code & Source** | Line numbers, language-aware syntax highlighting, structural folding, find and replace, line ending conversion, and built-in formatting for strict JSON / JSONL. |
| **Math & Diagrams** | LaTeX source input, 2D formula editing, symbol and structure palette, and Mermaid Source / Preview / Split. |
| **Structured Data** | JSON Graph, JSON/JSONL structure navigation, and virtualized CSV/TSV tables (column resizing, frozen first column, continuous horizontal scrolling, filtering, sorting, atomic row/column edits, and source jump). |
| **Workspace** | File tree, document outline, cross-file regex search and replace (respecting `.gitignore` and path filters with per-file atomic writes), quick open, command palette, tabs, split panes, multiple windows, and session restore. |
| **Large Files** | Pageable text files larger than 16 MiB (default threshold) open in Paged Source, reading only visible regions while supporting search, editing, and saving. |
| **Media & Previews** | Bitmap zoom preview, SVG source and live preview, native PDF reading, drag-and-drop, and asset insertion. |
| **Export** | Export Markdown to standalone HTML, PNG, or PDF with math, Mermaid diagrams, and available local assets. |
| **Save & Recovery** | Optional delayed auto-save, external change detection, atomic writes, crash recovery, and conflict protection. |
| **Customization** | Six built-in theme families — Gmark (default), Paper, Xcode, Fleet, Obsidian, and Claude — in Light, Dark, or System mode. Supports importing theme packs, Markdown style packs, and language packs, plus visual accessibility options. |

PDF and PNG export require Chrome, Chromium, or Edge installed locally. On Windows, if the preferred browser fails to launch, Gmark automatically tries other installed Chromium-based browsers.

## Supported Files

| File Type | Available Views & Actions |
| --- | --- |
| Markdown | Live / Source / Split / Preview, full writing, rendering, and export |
| JSON | Interactive Graph, structural editing, Source, and Split |
| JSONL / NDJSON | Source, per-record structure, search, and navigation |
| CSV / TSV / TAB | Editable table, filtering, column navigation, Source, and structure view |
| SVG | Editable source, live preview, and Split |
| PNG / JPEG / GIF / WebP / BMP / ICO | Image preview, zoom, and fit-to-width |
| PDF | Native paginated reading, bookmark outline, text selection copy, and full-text search |
| Plain Text & Code | Source, line numbers, syntax highlighting, folding, and find/replace |
| Text Above Resident Threshold | Paged Source, reading only visible regions |

Built-in Source language recognition covers Rust, JavaScript/TypeScript, JSON/JSONL, Markdown, Bash, C/C++, C#, CSS, Go, HTML, Java, PHP, Python, Ruby, YAML, TOML, SQL, Lua, Swift, PowerShell, Dockerfile/Containerfile, Mermaid, and other common text formats.

## Examples

Screenshots in this README use the sample documents in [`gmark-docs/`](gmark-docs/README.md):

- [Rendering Showcase](gmark-docs/markdown/00-rendering-showcase.md): inline formatting, block structures, assets, math, Mermaid, and safe HTML.
- [Markdown Basics](gmark-docs/markdown/01-markdown-basics.md): paragraphs, lists, tasks, tables, and links.
- [Code Samples](gmark-docs/markdown/02-code.md): multi-language code blocks and syntax highlighting.
- [Math Formulas](gmark-docs/markdown/03-math.md): inline math, block math, matrices, and structured editing.
- [Mermaid Diagrams](gmark-docs/markdown/04-mermaid.md): flowcharts, sequence, state, and class diagrams.
- [Interactive Rendering](gmark-docs/markdown/05-interactive-rendering.md): search, folding, and wide tables.
- [Structured Data](gmark-docs/data/README.md): JSON, JSONL, CSV, TSV, and SVG samples.
- [PDF Sample](gmark-docs/data/pdf/sample.pdf): paginated reading, zoom, and search.

## Quick Start

Download the installer for your platform from [GitHub Releases](https://github.com/kongweiguang/gmark/releases).

| Platform | Package |
| --- | --- |
| Windows x64 | Setup EXE |
| Linux x64 | AppImage, Deb |
| macOS Apple Silicon | DMG |
| macOS Intel | DMG |

1. Launch Gmark and create a new document, or open a file or folder from the **File** menu.
2. When a folder is open, browse files in the left workspace tree and inspect document structure in the right navigator.
3. With a Markdown document open, switch between Live, Source, Split, and Preview from the bottom-right corner of the window.
4. Saved files remain standard plain files on disk. To share a Markdown document, export it as HTML, PNG, or PDF.

Common keyboard shortcuts:

| Action | Windows / Linux | macOS |
| --- | --- | --- |
| Save | `Ctrl+S` | `Cmd+S` |
| Open File | `Ctrl+O` | `Cmd+O` |
| Open Folder | `Ctrl+Shift+O` | `Cmd+Shift+O` |
| Quick Open | `Ctrl+P` | `Cmd+P` |
| Find Action | `Ctrl+Shift+A` | `Cmd+Shift+A` |
| Preferences | `Ctrl+,` / `Ctrl+Alt+S` | `Cmd+,` |
| Find | `Ctrl+F` | `Cmd+F` |
| Replace | `Ctrl+R` | `Cmd+R` |
| Find Next / Previous | `F3` / `Shift+F3` | `Cmd+G` / `Cmd+Shift+G` |
| Start / End of Visual Line | `Home` / `End` | `Cmd+Left` / `Cmd+Right` |
| Move Caret Up / Down by Visual Line | `↑` / `↓` | `↑` / `↓` |
| Extend Selection Up / Down by Visual Line | `Shift+↑` / `Shift+↓` | `Shift+↑` / `Shift+↓` |
| Move to Document Start / End | `Ctrl+Home` / `Ctrl+End` | `Cmd+↑` / `Cmd+↓` |
| Extend Selection to Document Start / End | `Ctrl+Shift+Home` / `Ctrl+Shift+End` | `Cmd+Shift+↑` / `Cmd+Shift+↓` |
| Page Up / Page Down (Move Caret) | `PageUp` / `PageDown` | `PageUp` / `PageDown` |
| Page Up / Page Down (Extend Selection) | `Shift+PageUp` / `Shift+PageDown` | `Shift+PageUp` / `Shift+PageDown` |
| Select All | `Ctrl+A` | `Cmd+A` |
| Duplicate Current Line or Selection | `Ctrl+D` | `Cmd+D` |
| Delete Current Line or Selection | `Ctrl+Y` | `Cmd+Y` |
| Move Line or Selection Up / Down | `Alt+Shift+↑` / `Alt+Shift+↓` | `Alt+Shift+↑` / `Alt+Shift+↓` |
| Format Document | `Ctrl+Alt+L` | `Cmd+Alt+L` |
| Paragraph / Heading 1–6 | `Ctrl+0` / `Ctrl+1..6` | `Cmd+0` / `Cmd+1..6` |
| Cycle Markdown View (Live → Source → Split → Preview) | `Ctrl+/` | `Cmd+/` |
| Previous / Next Tab | `Alt+Left` / `Alt+Right` | `Cmd+Shift+[` / `Cmd+Shift+]` |
| Focus Mode / Typewriter Mode | `F8` / `F9` | `F8` / `F9` |

Text selection supports click to place the caret, drag to select, double-click to select a word, triple-click to select a paragraph or logical source line, and Shift+click to extend the selection. Links can be opened from the context menu or with `Ctrl+Click` (`Cmd+Click` on macOS), while a plain click stays focused on caret placement and text selection.

Windows IME preedit candidates never enter the document body, auto-save, or recovery logs until committed, and committed text can be undone together with its prior selection. Live editing preserves untouched Markdown syntax and original line endings. The status bar tracks cursor position, encoding, and line endings for the active document; explicit line-ending conversions are undoable and keep focus in the editor. If saving fails, Gmark reports the error in the status bar without discarding edits so you can fix the issue and press `Ctrl+S` to retry.

The **Shortcuts** section in Settings provides a read-only reference where you can switch between Windows, macOS, and Linux layouts and filter by command or key combination. Custom keybindings can be configured under `[keybindings]` in `~/.gmark/config/config.toml`.

<details>
<summary>macOS Gatekeeper Note</summary>

Current release builds are not yet signed or notarized with an Apple Developer ID. If you verified that the installer came from this repository's GitHub Releases and Gatekeeper blocks the app after dragging it to Applications, run:

```bash
sudo xattr -rd com.apple.quarantine /Applications/gmark.app
```

This removes the quarantine flag for Gmark only and does not disable Gatekeeper globally.

</details>

## Data & Privacy

- Documents, settings, workspace state, and recovery data are stored locally by default (application data lives in `~/.gmark/`).
- No account is required, and documents are never uploaded to the cloud.
- HTTP(S) images referenced inside a document are fetched during rendering without cookies, `Authorization`, or `Referer` headers, with timeout, redirect, concurrency, and 20 MiB response-size limits.
- Other external links are only opened on explicit user action; unsafe URL schemes stay as raw source and are marked unsupported. Update checks run according to your preference setting.
- Crash recovery protects against unexpected exits and does not replace version control or long-term backups.

## Building from Source

Install Rust 1.98.0 and the GPUI build dependencies for your platform, then run:

```text
cargo build --release --locked
```

The release binary is placed in `target/release`. The CLI accepts one or more file or folder paths and supports `--help`, `--version`, and `--detach`. When running the PDF reader from source, you can point `GMARK_PDFIUM_PATH` to the PDFium shared library. See the [release workflow](.github/workflows/build-release.yml) for platform dependencies and packaging steps.

## Feedback & License

Please report bugs or suggestions via [GitHub Issues](https://github.com/kongweiguang/gmark/issues), including your operating system, Gmark version, reproduction steps, and a shareable sample file. Do not upload files containing private or confidential data.

Gmark is licensed under the GNU General Public License v3.0 or later (`GPL-3.0-or-later`).

Parts of this project take inspiration from Velotype.
