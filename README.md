<!-- @author kongweiguang -->

<div align="center">
  <img src="assets/icon/gmark-icon-256.png" width="80" alt="Gmark icon" />
  <h1>Gmark</h1>
  <p><strong>Markdown writing, native Typst typesetting, fast code viewing, and structured data viewing in one local-first desktop workbench.</strong></p>
  <p>Edit directly in Live view, read and navigate code with zero-LSP symbol jump in Source view, typeset offline Typst documents with live preview, and inspect JSON Graph, CSV/TSV tables, and PDF documents locally.</p>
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

Gmark is built with Rust and GPUI. Documents remain plain files on disk: no account is required, nothing is uploaded for editing, and Markdown or Typst files are never converted into a proprietary format. See [GitHub Releases](https://github.com/kongweiguang/gmark/releases/latest) for the latest stable release and installers.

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

- Headings, paragraphs, bold, italic, strikethrough, underline, highlight (`==...==`), superscript, subscript, inline code, links, GFM bare URL autolinks (`https://`, `www.`, `localhost`), inline images, and linked badges.
- Ordered, unordered, and task lists, blockquotes, GFM callouts, footnotes, definition lists, horizontal rules, YAML frontmatter (automatically stripped on export), and comments.
- Native tables (with wide-table wrapping and sticky table headers on scroll), syntax-highlighted code blocks, inline and block math formulas, theme-unified Mermaid diagrams with a zoomable full-diagram overlay, a safe HTML subset, and local asset cards.
- In-app local relative link routing and heading anchor navigation (`./doc.md#section`), selection formatting toolbar, block actions gutter, context menu, slash menu, command palette, in-place format/language switching for untitled documents, and copy as Markdown.
- Find and replace, go to line, syntax-aware spell checking, marker and bracket auto-pairing, lossless escaped inline trigger roundtrip, heading and callout folding, configurable default soft wrap, focus mode, and typewriter mode.

## Native Typst Editing & Offline Export

Saved `.typ` files in **Workspace Folder** mode use locally installed packages first, then the standard Typst cache. To fetch missing `@preview` packages such as `@preview/shadowed:0.4.0` from Typst Universe, enable **Settings → Typst → Download Missing Packages**. Downloads are off by default. Cached versions remain available offline for preview and PDF, PNG, and SVG export. Untitled files and **Current File Only** mode cannot load external packages.

Gmark bundles pure-Rust **Typst 0.15.1** directly inside the desktop app with zero external CLI required. The screenshot below shows the offline bilingual [Typst showcase](gmark-docs/typst/showcase.typ) in Split view (automatically adapting to GitHub's light and dark theme):

<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/gmark-typst-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/gmark-typst-light.png" />
    <img
      src="assets/screenshots/gmark-typst-light.png"
      width="1040"
      alt="Gmark Typst Split view showing syntax-highlighted Typst source on the left and live compiled vector preview with floating toolbar on the right"
    />
  </picture>
</div>

Try saving a minimal `.typ` file (or open [gmark-docs/typst/showcase.typ](gmark-docs/typst/showcase.typ)) directly in Gmark:

```typst
#set page(paper: "a4", margin: 20mm)
#set heading(numbering: "1.1")

= Release Notes & Math

Inline math $E = m c^2$ and display equations compile incrementally offline:

$ integral_(-infinity)^infinity e^(-x^2) dif x = sqrt(pi) $

#table(
  columns: (auto, 1fr),
  [*Export*], [*Built-in Offline Output*],
  [PDF / PNG / SVG], [Vector PDF with `/Outlines`, long PNG, multi-page SVG],
  [Markdown], [Clean GFM `.md` via CST conversion],
)
```

- **Three Views (`Split` default, `Source`, `Preview`)**: Edit `.typ` source alongside incremental vector preview while retaining the last valid frame on syntax errors.
- **Theme-Following Eye-Care Preview**: Preview automatically adapts to dark themes (`Follow Theme`) with zero recompilation, or stays crisp white (`Always Paper`) for print proofing — exported PDF, PNG, and SVG always preserve the document's true colors.
- **Bidirectional Sync & Live Multi-File Shadowing**: Click the preview or outline to jump straight back to the matching source span; press `Ctrl+Alt+J` (`Cmd+Alt+J` on macOS) or click the preview toolbar jump button to locate the editor cursor in the preview with a highlight band (accurately disambiguating body headings from `#outline()` entries). Unsaved sibling `.typ` tabs referenced via `#include` / `#import` update both live preview and exports immediately inside the workspace sandbox, with automatic `<workspace>/fonts` local font discovery.
- **Dedicated Typst Menu, Diagnostics & Bidirectional Conversion**: Top-bar **Typst** menu with 10 insert snippets, collapsible diagnostics bar with clickable jump-to-error, and offline export to **PDF** (with `/Outlines` bookmarks), **PNG** (long-image stitching with automatic downsampling protection), **SVG** (multi-page sequence), and clean editable **Markdown (`.md`)**.
- **Built-in Offline PDF Engine for Markdown**: Markdown export now uses the built-in Typst engine by default for fast offline PDF/PNG output (with Paper-Light default print styling and `.typ` source export), while keeping Chromium / Edge as an optional browser engine for complex raw HTML documents.

## Fast Code Viewing & Zero-LSP Navigation

No heavy language server required: Source view delivers fast local code reading, symbol navigation, and everyday editing aids out of the box.

<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/gmark-code-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/gmark-code-light.png" />
    <img
      src="assets/screenshots/gmark-code-light.png"
      width="1040"
      alt="Gmark Source view showing Rust code with syntax highlighting, folding, occurrence highlights, and an anchored syntax-highlighted Definition Picker with RS and TS language badges alongside a virtualized sidebar with compact folders, dimmed .gitignore folders, visible dotfiles, and a 5-button root toolbar"
    />
  </picture>
</div>

- **Zero-LSP Symbol Jump & Definition Picker**: Hold `Ctrl`/`Cmd` and hover an identifier to underline it with a pointer cursor, then `Ctrl`/`Cmd`+Click or press `F12` to jump to its definition. When multiple definitions exist, a content-sized, syntax-highlighted Definition Picker opens beside the symbol; when none is found, an anchored hint bubble appears. Jump targets scroll into view automatically and briefly highlight the destination line.
- **Cross-File & Cross-Mode History Navigation**: Use mouse Back/Forward buttons or `Alt+Left` / `Alt+Right` to move precisely backward and forward along click and jump trails, covering both source and Markdown views while automatically staying protected from popovers and overlays.
- **High-Density Code Reading Aids**: Built-in syntax highlighting for 20+ languages, fold-aware semantic Sticky Scroll scope headers, code folding, bracket matching and same-identifier occurrence highlighting, indent guides, persistent default soft wrap with per-tab overrides, in-place document type and language switching for untitled tabs, and a 500ms blinking caret.
- **Modern Workspace File Tree**: The virtualized file tree merges single-child folder chains into compact rows (such as `crates / app / src`) with per-segment navigation, dims `.gitignore` matches by default with lazy expansion for ignored folders, and shows dot-prefixed hidden files and folders by default consistently across both the tree and search (always excluding `.git`). Drop external files or folders directly onto the tree to copy them in, or use the five quick-action buttons on the project root row (New File, New Folder, Refresh, Collapse All, Reveal Active File).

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

Settings are organized into ten sections across three groups, with a search box at the top:

- **Basics & Appearance**: General, Appearance & Themes, Workbench & Status Bar
- **Documents & Formats**: Editor, Files & Opening Modes, Markdown, Typst
- **System & Extensions**: Shortcuts, Plugins & Extensions, About & Updates

In **Files & Opening Modes**, you can choose default views independently for Markdown, Typst (`Split` / `Source` / `Preview`), JSON, JSONL, and CSV / TSV, and adjust the large-file threshold so pageable text files above the limit open in Paged Source automatically. SVG opens in Preview by default, with Source and Split also available; images and PDFs always open in read-only Preview, and plain text always opens in Source. In **Editor**, you can configure a VS Code-style comma-separated **Editor Font Family** fallback chain via a searchable installed-font picker with Primary/Fallback tags, alias resolution, and live Latin + CJK preview, along with **Default Soft Wrap** and **Sticky Table Headers**. In **Workbench & Status Bar**, you can toggle **Compact single-child folders** and dot-prefixed hidden file visibility. In **Typst**, you can configure paper size (`A4` / `Letter` / `A5`), default preview fit, preview paper appearance (`Follow Theme` / `Always Paper`), compile cadence (`Realtime` / `Balanced` / `On Save`), sandbox mode (`Workspace` / `Current File Only`), and opt-in `@preview` package downloads.

<p align="center">
  <img
    src="assets/screenshots/gmark-settings.png"
    width="1040"
    alt="Gmark v0.3.1 Settings page with ten sections in three groups on the left and default opening modes per format on the right"
  />
</p>

## Capabilities

| Area | Implemented Features |
| --- | --- |
| **Markdown Editing** | Live / Source / Split / Preview, extended Markdown, bare URL autolinks, first-class inline images & linked badges, local link/anchor routing, wide-table wrapping & sticky table headers, callouts, tasks, footnotes, safe HTML, and local asset cards. |
| **Typst Typesetting** | Built-in offline Typst 0.15.1, Source / Split / Preview, dark-theme paper tone, bidirectional sync (`Ctrl+Alt+J` / `Cmd+Alt+J` + click-to-source), cross-tab `#include` shadow preview, local `<workspace>/fonts`, diagnostics bar, insert snippets, and `.typ` ↔ `.md` conversion. |
| **Code & Source** | Line numbers, language-aware syntax highlighting, structural folding, semantic Sticky Scroll scopes, persistent default soft wrap, blinking caret, find and replace, line ending conversion, in-place type/language switching for untitled documents, and built-in formatting for strict JSON / JSONL. `Ctrl`/`Cmd`+Hover underlines symbols; `Ctrl`/`Cmd`+Click or `F12` provides zero-LSP Go to Definition with an anchored syntax-highlighted picker, not-found bubble, and jump destination highlight. Mouse Back/Forward or `Alt+Left`/`Alt+Right` walks cross-mode navigation history. |
| **Math & Diagrams** | LaTeX source input, 2D formula editing, symbol and structure palette, theme-unified Mermaid Source / Preview / Split, and zoomable full-diagram overlay with atomic SVG export. |
| **Structured Data** | JSON Graph (with pinch-to-zoom), JSON/JSONL structure navigation, and virtualized CSV/TSV tables (column resizing, frozen first column, continuous horizontal scrolling, filtering, sorting, atomic row/column edits, and source jump). |
| **Workspace** | Virtualized file tree with compact single-child folders & segment navigation, dimmed `.gitignore` entries and lazy ignored-directory expansion, dot-prefixed hidden files shown by default (consistent across tree and search, excluding `.git`), drag-and-drop external file/folder copy, project root toolbar (New File, New Folder, Refresh, Collapse All, Reveal Active File), document outline, cross-file regex search and replace (respecting `.gitignore` and path filters with per-file atomic writes), quick open, command palette, tabs, split panes, multiple windows, and session restore. |
| **Large Files** | Pageable text files (including Markdown and Typst) larger than 16 MiB (default threshold) open in Paged Source, reading only visible regions while supporting search, editing, and saving. |
| **Media & Previews** | Bitmap zoom preview, SVG source and live preview, native PDF reading, trackpad pinch-to-zoom & `Ctrl`/`Cmd`+wheel zoom across views, drag-and-drop, and asset insertion. |
| **Export** | Markdown exports to HTML, offline Typst PDF/PNG (default, Paper-Light theme with optional editor-theme follow and optional Chromium/Edge engine), or `.typ` source; Typst exports offline to PDF, PNG, SVG, or Markdown (`.md`). |
| **Save & Recovery** | Optional delayed auto-save, external change detection, atomic writes, crash recovery, and conflict protection. |
| **Customization** | Six built-in theme families — Gmark (default), Paper, Xcode, Fleet, Obsidian, and Claude — in Light, Dark, or System mode. Custom comma-separated font fallback chains with a searchable system font picker and live Latin + CJK preview, declarative theme packs, Markdown style packs, language packs, snippets, export templates, live pack reload, built-in plugin toggles, and visual accessibility options. |

PDF and PNG export work completely offline out of the box via the built-in Typst engine. When switching to the optional Browser engine in Settings for documents with complex raw HTML, Chrome, Chromium, or Edge is used locally (with automatic fallback across installed Chromium-based browsers on Windows).

## Supported Files

| File Type | Available Views & Actions |
| --- | --- |
| Markdown | Live / Source / Split / Preview, full writing, rendering, and export (HTML / PDF / PNG / Typst) |
| Typst (`.typ`) | Source / Split / Preview, offline incremental preview, bidirectional sync, and export (PDF / PNG / SVG / Markdown) |
| JSON | Interactive Graph, structural editing, Source, and Split |
| JSONL / NDJSON | Source, per-record structure, search, and navigation |
| CSV / TSV / TAB | Editable table, filtering, column navigation, Source, and structure view |
| SVG | Editable source, live preview, and Split |
| PNG / JPEG / GIF / WebP / BMP / ICO | Image preview, zoom, and fit-to-width |
| PDF | Native paginated reading, bookmark outline, text selection copy, and full-text search |
| Plain Text & Code | Source, line numbers, syntax highlighting, folding, and find/replace |
| Text Above Resident Threshold | Paged Source, reading only visible regions |

Built-in Source language recognition covers Rust, JavaScript/TypeScript, JSON/JSONL, Markdown, Typst, Bash, C/C++, C#, CSS, Go, HTML, Java, PHP, Python, Ruby, YAML, TOML, SQL, Lua, Swift, PowerShell, Dockerfile/Containerfile, Mermaid, and other common text formats.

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
- [Typst Showcase](gmark-docs/typst/showcase.typ): offline bilingual Typst 0.15.1 multi-page layout, math, tables, code, and PDF/PNG/SVG/Markdown export.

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
| Jump to Typst Preview | `Ctrl+Alt+J` | `Cmd+Alt+J` |
| Previous / Next Tab | `Alt+Left` / `Alt+Right` *(outside Source view)* | `Cmd+Shift+[` / `Cmd+Shift+]` |
| Go to Definition | `F12` / `Ctrl+Click` | `F12` / `Cmd+Click` |
| Navigate Back / Forward *(in Source view)* | `Alt+Left` / `Alt+Right` or Mouse Back / Forward | `Alt+Left` / `Alt+Right` or Mouse Back / Forward |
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

Install Rust 1.100.0 (pinned in `rust-toolchain.toml`) and the GPUI build dependencies for your platform, then run:

```text
cargo build --release --locked
```

Common verification commands:

```text
cargo run -p xtask -- quality
cargo check --workspace --all-targets --all-features --locked
cargo test --workspace --all-features --locked -j 2 -- --test-threads=2
```

By default, local English spell checking uses a built-in zero-ML curated dictionary (no `harper-core` or `burn` ML stack compiled). To opt back into Harper, enable the `spellcheck-harper` feature on `gmark-plugin-markdown` (`-p gmark-plugin-markdown --features spellcheck-harper`).

Shared desktop primitives (atomic IO, i18n, update envelope verification/resumable streaming with per-chunk idle timeouts, recycle bin, theme tokens, and workbench UI primitives) are reused from the [`gpui-kong`](../../../gpui-kong/README.md) workspace via opt-in Cargo features (`default-features = false`).

The release binary is placed in `target/release`. The CLI accepts one or more file or folder paths and supports `--help`, `--version`, and `--detach`. When running the PDF reader from source, you can point `GMARK_PDFIUM_PATH` to the PDFium shared library. See the [release workflow](.github/workflows/build-release.yml) for platform dependencies and packaging steps.

## Feedback & License

Please report bugs or suggestions via [GitHub Issues](https://github.com/kongweiguang/gmark/issues), including your operating system, Gmark version, reproduction steps, and a shareable sample file. Do not upload files containing private or confidential data.

Gmark is licensed under the GNU General Public License v3.0 or later (`GPL-3.0-or-later`).

Parts of this project take inspiration from Velotype.
