<!-- @author kongweiguang -->

# GMark architecture

This document is the architecture contract for the GMark workspace. It records
the post-audit five-layer pluginized clean architecture (including the Layer 3.5
plugin SDK boundary and the audited `gmark-file-platform` FFI crate), the
`Rust 1.100.0` / `gpui 0.3.0` / `gpui-kit 1.2.0` / `resvg 0.49.0` desktop
runtime baseline, all 28 workspace members (after folding `gmark-recovery-codec`
into `gmark-document-core::recovery_codec` and `gmark-json-graph` into
`gmark-plugin-structured::json_graph_model`), dependency directions, feature
forwarding rules, and the quality gates enforced by `xtask`. Changes that cross
a boundary must update code, tests, and this contract together.

## Runtime engine & UI kit baseline (Rust 1.100.0)

- **Toolchain & Cargo resolver**: Rust `1.100.0` (`rust-toolchain.toml`, `edition = "2024"`, `resolver = "3"`, `rust-version = "1.100"`).
- **Rendering engine (`gpui 0.3.0`)**: Workspace pins `gpui = "=0.3.0"` and `gpui_platform = "=0.3.0"` (with `font-kit`, `wayland`, `x11`, `runtime_shaders`), `resvg = "=0.49.0"`, `typst = "0.15.1"`, `pdfium-render = "0.9.4"`, `accesskit = "=0.24.1"`, and `velopack = "=1.2.0"`.
- **Vendored upstream patches (`UPSTREAM_PATCHES.md`)**: Root `[patch.crates-io]` patches five vendored crates (`vendor/gpui`, `vendor/gpui_platform_windows`, `vendor/gpui_renderer_wgpu`, `vendor/gpui_platform_macos`, and `vendor/accesskit_macos 0.26.3`) plus Zed's pinned `async-process` git fork for audited IME composition terminal protocol, zero-relayout recoloring, font fallback, trackpad pinch hit-testing, padded viewport geometry, uniform list non-culling, single-owner custom window accessibility, deferred draw `text_style_stack` restoration, Linux synthetic italic, and macOS detached-view safety.
- **Trimmed `gpui-kit 1.2.0` integration (`gmark-ui`, `gmark-plugin-settings`, and Linux workbench)**:
  - Root `[workspace.dependencies]` pins `gpui_kit = { package = "gpui-kit", version = "=1.2.0", default-features = false, features = ["gpui-pre", "component", "x11"] }` — disabling default `assets`, `tree-sitter`, and `syntect` bundles to avoid asset/grammar duplication and binary bloat, resolving against the single patched `gpui 0.3.0`.
  - **Unidirectional theme bridge (`crates/gmark-ui/src/theme/kit.rs`)**: `init_gpui_kit` and `sync_gpui_kit_theme` project GMark's **6 built-in palette families (12 light/dark themes, defaulting to `Gmark`)** and `WorkbenchThemeTokens::material` (`high_contrast`, `reduced_transparency`, `reduced_motion`) one-way into `gpui_kit::component::Theme` on startup and whenever appearance, theme, or accessibility preferences change.
  - **Strict control boundary**: `gmark-ui::controls` adopts `gpui-kit` primitives through thin adapters while keeping GMark's custom Windows Terminal concave-shoulder tabs, Windows IME text inputs, zero-relayout `SourceLine`, and single-authority `Workbench::OverlayStack` (never mounting `gpui_base::Root`).
  - **Linux client window decoration**: the workbench uses `window_border` for the shadow and client inset, capturing resize gestures at visible edges while leaving normal controls and prompts to their existing event routes.

## Five-layer pluginized architecture

```text
Composition root: gmark (src/)
  Thin desktop composition root (`builtin_plugins.rs`, `composition*.rs`, `app/`,
  `platform/`, `net/`, `update_agent/`, `bin/`) wiring platform bridges and Layers 1–5.
  Re-exports `gmark_application::perf`, `gmark_infrastructure::{document_io, recovery}`,
  and `gmark_ui::{actions, i18n, theme}` directly from `src/lib.rs`.
   ↓
Layer 5: Plugins (7 crates, depend on `gmark-plugin-sdk`, NEVER `gmark-workbench`)
  gmark-plugin-markdown   (Markdown Live/Source/Split/Preview + blocks + LaTeX/Mermaid; -> gmark-plugin-source)
  gmark-plugin-source     (Plain-text & >16 MiB Paged SourceSurfaceView)
  gmark-plugin-structured (JSON Graph w/ folded `json_graph_model`, JSONL, CSV/TSV; -> gmark-plugin-source)
  gmark-plugin-media      (Raster ImagePreviewView, resident SvgPreviewView, OpenFailureView; -> gmark-plugin-source)
  gmark-plugin-pdf        (Native PDFium paginated viewer, outline, search, text selection copy)
  gmark-plugin-typst      (Native Typst Split/Source/Preview editor, sync, diagnostics; -> gmark-plugin-source)
  gmark-plugin-settings   (Built-in singleton workbench Settings tab with live apply & debounced auto-save)
   ↓
Layer 4: Workbench shell (1 crate, depends on `gmark-plugin-sdk`, NEVER `gmark-plugin-*`)
  gmark-workbench         (Workbench, single-track PaneTree, OverlayStack, Windows Terminal tabs, Chrome & Workspace slots)
   ↓
Layer 3.5: Plugin SDK contract boundary (1 crate)
  gmark-plugin-sdk        (PaneItemHandle/AnyPaneItem/PaneItemEvent, DocumentPluginFactory, PluginFactoryRegistry, contributions, SplitViewHost)
   ↓
Layer 3: UI foundation (1 crate, decoupled from `gmark-export`)
  gmark-ui                (Theme/WorkbenchThemeTokens::material, gpui-kit 1.2.0 bridge, i18n, actions, controls, TextInput/SourceLine, accessibility DTOs)
   ↓
Layer 2: Application & Infrastructure (2 crates, strictly UI/platform-free)
  gmark-application       (DocumentService, OpenRouter, DocumentPluginRegistry, Ports, Close/Persistence/AutoSave workflows, perf)
  gmark-infrastructure    (LocalDocumentIo, debounced file_watch, recovery, export, net/updater transport, default zero-ML spellcheck / optional `spellcheck-harper`)
   ↓
Layer 1: Pure domain crates (13 crates, strictly UI/platform-free)
  gmark-config (incl. `export_contract` & v10-only workspace session codec),
  gmark-document-core (incl. folded `recovery_codec`), gmark-document,
  gmark-document-runtime, gmark-export, gmark-fuzz-support, gmark-i18n,
  gmark-markdown, gmark-math-edit, gmark-paged-document, gmark-source-tools,
  gmark-typst, gmark-update-core

Audited FFI layer: gmark-file-platform (1 crate, `unsafe_code = "deny"`, only `windows-sys` / `rustix`)
Tooling: xtask (repository quality & architecture gate runner, zero workspace dependencies)
```

## Workspace crate inventory (28 members)

| Layer | Crate | Directory | Responsibility boundary |
| --- | --- | --- | --- |
| Root | `gmark` | `src/` | Thin desktop composition root, built-in plugin registration & validation, OS bridges (`platform/`, `trash`), app lifecycle/menus/preferences/updater, and `gmark`/`gmark-update-helper`/`gmark-update-agent` binaries. |
| Layer 5 | `gmark-plugin-markdown` | `crates/gmark-plugin-markdown/src/` | Pure `MarkdownView` (`Live`/`Split`/`Source`/`Preview`), semantic `Block`s, title gutter, widened 520 px Live math editor, LaTeX/Mermaid rendering, `SharedMarkdownViewState`, `SharedRenderAssetManager`, and `MarkdownPluginFactory`. |
| Layer 5 | `gmark-plugin-source` | `crates/gmark-plugin-source/src/` | Reusable `SourceSurfaceView` on `gmark-ui::text::{SourceLine, TextInput}`, `FoldProjectionIndex`, resident + >16 MiB Paged editing, and `SourcePluginFactory`. |
| Layer 5 | `gmark-plugin-structured` | `crates/gmark-plugin-structured/src/` | JSON Graph (including folded pure `json_graph_model/`), JSONL, CSV/TSV `StructuredSurfaceView`, real `DerivedProjectionProvider` implementations, in-tab `Source`/`Structure`/`Split` over `SourceSurfaceView`, and `StructuredPluginFactory`. |
| Layer 5 | `gmark-plugin-media` | `crates/gmark-plugin-media/src/` | Read-only raster `ImagePreviewView`, resident `SvgPreviewView`/`SvgDocumentView` over `SourceSurfaceView`, `OpenFailureView`, and `MediaPluginFactory`. |
| Layer 5 | `gmark-plugin-pdf` | `crates/gmark-plugin-pdf/src/` | Read-only paginated PDF viewer powered by `pdfium-render` with zoom, fit-to-width/page, full-text search, bookmark outline, and text selection copy. |
| Layer 5 | `gmark-plugin-typst` | `crates/gmark-plugin-typst/src/` | Native Typst `Split`/`Source`/`Preview` editor over `SourceSurfaceView`, bidirectional sync, cross-tab `#include` shadowing, diagnostics bar, insert snippets, and offline export. |
| Layer 5 | `gmark-plugin-settings` | `crates/gmark-plugin-settings/src/` | Built-in singleton workbench Settings tab (`SettingsView`, `SettingsPaneItemHandle`) mounted strictly via `gmark-plugin-sdk` with live apply, search index, and debounced CAS auto-save. |
| Layer 4 | `gmark-workbench` | `crates/gmark-workbench/src/` | Window-scoped `Workbench`, single-track `PaneTree`, single `OverlayStack`, Windows Terminal concave-shoulder tab bar, `StandardChromeSlot`, `WorkspaceSidebarSlot`, and conflict/diff tabs consuming `gmark-plugin-sdk` contracts. |
| Layer 3.5 | `gmark-plugin-sdk` | `crates/gmark-plugin-sdk/src/` | Frozen contract boundary between `gmark-workbench` and all plugins: `PaneItemHandle`, `AnyPaneItem`, `PaneItemEvent`, `DocumentPluginFactory`, `PluginFactoryRegistry`, declarative contributions, workspace command codecs, and `SplitViewHost`. |
| Layer 3 | `gmark-ui` | `crates/gmark-ui/src/` | Semantic `ThemeColors`/`WorkbenchThemeTokens::material` (6 families / 12 themes), unidirectional `gpui-kit 1.2.0` theme bridge (`theme/kit.rs`), localization globals (`i18n/core/`), GPUI actions/keybindings, `gpui-kit`-backed shell controls plus custom tabs, `TextInput`/`SourceLine`, and accessibility DTOs. Decoupled from `gmark-export` via `gmark-config::export_contract`. |
| Layer 2 | `gmark-application` | `crates/gmark-application/src/` | Process-wide `DocumentService`, unified `OpenRouter`, declarative `DocumentPluginRegistry`, inverted IO/watcher/spellcheck ports, close/persistence/auto-save workflows, and perf telemetry. |
| Layer 2 | `gmark-infrastructure` | `crates/gmark-infrastructure/src/` | Pure-Rust filesystem IO, debounced file watching, crash-recovery persistence, export adapters, HTTP/updater transport, and default zero-ML curated English spellchecker (optional `spellcheck-harper` re-enables Harper). |
| Layer 1 | `gmark-config` | `crates/gmark-config/src/` | Configuration directories (`AppDirs`), preferences (default `Gmark` palette), recent files, pure `export_contract` (`ExportTheme`, `ExportTemplateRegistry`), and **v10-only** workspace session codec. |
| Layer 1 | `gmark-document-core` | `crates/gmark-document-core/src/` | Open `FormatRegistry`, `FormatId`/`FormatDescriptor`, storage/view policies, document IDs, derived projection contracts, and folded binary crash-recovery log codec (`recovery_codec`). |
| Layer 1 | `gmark-document` | `crates/gmark-document/src/` | Resident Rope-backed document buffer, transactions, undo/redo, and source format helpers. |
| Layer 1 | `gmark-document-runtime` | `crates/gmark-document-runtime/src/` | Document lifecycle controller, shared leases, encoding/recovery orchestration, external sync, and resident/paged dispatch. |
| Layer 1 | `gmark-export` | `crates/gmark-export/src/` | HTML, Typst PDF/PNG (default offline backend), and optional Chromium/Edge export pipeline, resources, math, and export theme re-exports from `gmark-config::export_contract`. |
| Layer 1 | `gmark-fuzz-support` | `crates/gmark-fuzz-support/src/` | Shared deterministic fuzzing harnesses over document, Markdown, and recovery codecs (not linked by `gmark`). |
| Layer 1 | `gmark-i18n` | `crates/gmark-i18n/src/` | Locale metadata, catalogs, JSONC packs, built-ins, and translation fallback. |
| Layer 1 | `gmark-markdown` | `crates/gmark-markdown/src/` | Markdown blocks, inline content, parsing, serialization, resources, HTML safety IR, tables, and TOC. |
| Layer 1 | `gmark-math-edit` | `crates/gmark-math-edit/src/` | GPUI-independent lossless LaTeX structure model, cursor operations, geometry, and opaque fallback. |
| Layer 1 | `gmark-paged-document` | `crates/gmark-paged-document/src/` | Disk-backed PieceTree/SumTree paged document, encoding detection, delimited tables, and atomic saves. |
| Layer 1 | `gmark-source-tools` | `crates/gmark-source-tools/src/` | Folding, formatting, tree-sitter highlighting, language selection, incremental work, and ranges. |
| Layer 1 | `gmark-typst` | `crates/gmark-typst/src/` | Pure-Rust offline Typst `0.15.1` compilation engine, sandboxed world, Markdown ↔ Typst conversion, PDF/PNG/SVG export, and OOM downsampling protection. |
| Layer 1 | `gmark-update-core` | `crates/gmark-update-core/src/` | Update envelopes, manifests, Ed25519 verification, rollout policy, protocol, staging, and update errors. |
| FFI | `gmark-file-platform` | `crates/gmark-file-platform/src/` | Audited minimal OS filesystem primitives (`unsafe_code = "deny"`, reparse-point / identity / oplock checks; only `windows-sys` on Windows and `rustix` on Unix). |
| Tooling | `xtask` | `xtask/src/` | Enforces `source-size`, `architecture`, `test-layout`, `authors`, and `ui-colors` gates plus updater E2E helpers. |

Shared third-party dependency versions and default feature sets are centralized
in root `[workspace.dependencies]`; member manifests inherit them via
`.workspace = true` to prevent version or feature drift.

## Key architectural decisions (post-audit v2)

- **D1 — Zero-ML default spellcheck**: `gmark-infrastructure` defaults to a lock-free, immutable `OnceLock` curated English dictionary (5,135 words with morphological inflection and false-pass typo guards) so normal builds omit the `harper-core` / `burn` ML stack. Optional feature `spellcheck-harper` re-enables Harper when explicitly requested.
- **D2 — Updater helpers retained**: `gmark-update-helper`, `gmark-update-agent`, and `acknowledgement` remain intact until a live Velopack `N -> N+1` in-app update verification completes on a published release.
- **Thin facades eliminated**: Former thin pass-through trees (`src/ui/`, `src/adapters/`, `src/app/config/`, `src/app/diagnostics/perf.rs`, `src/spellcheck.rs`) have been deleted. `src/lib.rs` re-exports `gmark_application::perf`, `gmark_infrastructure::{document_io, recovery}`, and `gmark_ui::{actions, i18n, theme}` directly.
- **Inverted dependency severed**: Pure `ExportTheme` and `ExportTemplateRegistry` live in `gmark-config::export_contract` (re-exported by `gmark-export`), removing `gmark-export` (and transitive `chromiumoxide`, `tokio`, `typst`, `wasmi`) from `gmark-ui`.
- **v10-only workspace session codec**: Legacy v1–v9 migration structs and transitional v9 Board markers have been removed from `crates/gmark-config/src/workspace_codec.rs`.
- **Micro-crates folded**: `gmark-recovery-codec` folded into `gmark-document-core::recovery_codec`; `gmark-json-graph` folded into `gmark-plugin-structured::json_graph_model`.
- **`*_parts` banned**: Legacy `*_parts` directories and files across `src/` and `crates/` have been renamed to descriptive responsibility names (e.g., `theme/defs/`, `i18n/core/`, `controller/`, `runtime/`, `windows/`, `open_flow.rs`) and guarded by `xtask`.
- **Consolidated integration tests & real Criterion benches**: Integration test binaries across the 26 crates under `crates/` were consolidated from **285 → 26** (`tests/integration.rs` + `tests/suites/*.rs`, 1 binary per crate, zero deleted assertions; `gmark-fuzz-support` retains `corpus_replay.rs`). Root `Cargo.toml` registers **20 Criterion benchmarks** (`harness = false`).

| Group | Before → After | Per-crate breakdown |
| --- | --- | --- |
| Core & runtime (`rel-core`) | `40 → 7` | `gmark-document-core` `3→1` (folded `gmark-recovery-codec` `0`), `gmark-document` `3→1`, `gmark-paged-document` `7→1`, `gmark-document-runtime` `9→1`, `gmark-application` `8→1`, `gmark-infrastructure` `9→1`, `gmark-fuzz-support` `1→1` |
| UI, config, export & i18n (`rel-ui-export`) | `41 → 4` | `gmark-config` `5→1`, `gmark-export` `9→1`, `gmark-ui` `23→1`, `gmark-i18n` `4→1` |
| Plugins & domain engines (`rel-plugins`) | `142 → 11` | `gmark-plugin-markdown` `41→1`, `gmark-plugin-source` `29→1`, `gmark-plugin-structured` `14→1` (folded `gmark-json-graph` `1→0`), `gmark-plugin-media` `12→1`, `gmark-plugin-pdf` `3→1`, `gmark-plugin-typst` `7→1`, `gmark-plugin-settings` `13→1`, `gmark-markdown` `3→1`, `gmark-math-edit` `1→1`, `gmark-source-tools` `11→1`, `gmark-typst` `7→1` |
| Shell, SDK & update core (`rel-shell`) | `61 → 3` | `gmark-workbench` `55→1`, `gmark-plugin-sdk` `3→1`, `gmark-update-core` `3→1` |
| Audited FFI (`gmark-file-platform`) | `1 → 1` | `gmark-file-platform` `1→1` |

## Thin root package composition layout

```text
src/
├── builtin_plugins.rs             declares, registers, and validates built-in document plugin factories and settings plugin metadata
├── composition*.rs                DesktopComposition global assembling DocumentService, OpenRouter, Workbench, Chrome, export, extensions, update & AccessKit wiring
├── app/                           bootstrap (`runtime/`), diagnostics (`crash_report.rs`), document_service (`conflict_host`, `conflict_diff_port`), menu (`windows/`), preferences, update
├── platform/                      native window chrome, AF_UNIX single-instance IPC, macOS URLs, OS visual preferences, AccessKit bridge
├── net/                           HTTP transport & update-download facade over gmark-infrastructure
├── update_agent/                  standalone update feedback window & AccessKit bridge
├── lib.rs                         crate facade (`#![recursion_limit = "256"]`, direct re-exports to `gmark-application`, `gmark-infrastructure`, `gmark-ui`)
├── main.rs                        Velopack bootstrap + `gmark::run()`
└── bin/                           `gmark-update-helper` & `gmark-update-agent`
```

## Workspace dependency graph & enforced boundaries

```text
gmark (composition root)
  -> gmark-plugin-{markdown,source,structured,media,pdf,typst,settings}
  -> gmark-workbench, gmark-ui, gmark-application, gmark-infrastructure
  -> Layer 1 domain crates (excluding gmark-fuzz-support)

gmark-plugin-markdown   -> gmark-plugin-source, gmark-plugin-sdk, gmark-ui, gmark-application, gmark-infrastructure, Layer 1
gmark-plugin-source     -> gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-plugin-structured -> gmark-plugin-source, gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-plugin-media      -> gmark-plugin-source, gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-plugin-pdf        -> gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-plugin-typst      -> gmark-plugin-source, gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-plugin-settings   -> gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-workbench         -> gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-plugin-sdk        -> gmark-ui, gmark-application, Layer 1
gmark-ui                -> gmark-application, gmark-config, gmark-file-platform, gmark-i18n, gmark-source-tools (NO gmark-export)
gmark-export            -> gmark-config, gmark-markdown, gmark-source-tools, gmark-typst
gmark-infrastructure    -> gmark-application, Layer 1
gmark-application       -> Layer 1
```

Directional boundaries enforced by `xtask architecture`:

- **Layer 1 (13 pure-domain crates)**: must not depend on GPUI (`gpui`, `gpui-pre*` except pure-data sum-tree, `gpui-kit*`, `gpui-component*`, `gpui-base`), AccessKit, window-platform crates/APIs, `std::os::windows::process`, `gmark`, or any higher-layer crate. `gmark-export` may depend on workspace crates only via the allowlist (`gmark-config`, `gmark-markdown`, `gmark-source-tools`, `gmark-typst`).
- **Audited FFI (`gmark-file-platform`)**: must declare `unsafe_code = "deny"`, allow only `windows-sys` and `rustix`, and never reference UI/platform or workspace crates. Consumed by `gmark`, `gmark-ui`, and `gmark-workbench` via `is_symlink_or_junction` (replacing raw `0x0400` reparse-point checks).
- **Layer 2 (`gmark-application`, `gmark-infrastructure`)**: must not depend on GPUI/AccessKit/window-platform crates or higher layers (`gmark-ui`, `gmark-plugin-sdk`, `gmark-workbench`, `gmark-plugin-*`, `gmark`). `gmark-application` also forbids `std::os::windows::process`.
- **Layer 3 (`gmark-ui`)**: must not depend on `gmark-export`, `gmark-plugin-sdk`, `gmark-workbench`, `gmark-plugin-*`, or `gmark`.
- **Layer 3.5 (`gmark-plugin-sdk`)**: must not depend on `gmark-workbench`, `gmark-plugin-*`, or `gmark`.
- **Layer 4 (`gmark-workbench`)**: must not depend on `gmark-plugin-*` or `gmark` (allowed to depend on `gmark-plugin-sdk`).
- **Layer 5 (`gmark-plugin-*`, excluding `gmark-plugin-sdk`)**: must not depend on `gmark` or `gmark-workbench` (both normal `Cargo.toml` dependencies and production `src/` references to `gmark_workbench::` are forbidden). Sibling plugin edges are forbidden except `gmark-plugin-{markdown,structured,media,typst} -> gmark-plugin-source`.
- **Root `src/` boundaries**: lower-level root modules (`net`, `platform`) must not reach back into `app`; root `src/` must not downcast concrete plugin views (`MarkdownView`, `SourceSurfaceView`, `StructuredSurfaceView`, `SvgDocumentView`, `SvgPreviewView`, `ImagePreviewView`, `PdfViewerView`, `TypstDocumentView`, `OpenFailureView`, `SettingsView`) and must interact through `PaneItemHandle`.

## User data directory boundary

`gmark_config::AppDirs` is the only production authority for platform user
data paths. It resolves paths without creating them; the subsystem performing
the first write validates and creates its owned root on demand.

| Root | Owned data |
| --- | --- |
| `config_root` | `config.toml`, `languages/`, `themes/`, `styles/` |
| `state_root` | `.history`, workspace sessions (`workspace-session.json`), installation ID, recovery, crash reports |
| `cache_root` | updater transactions, large-document indexes, LaTeX and Mermaid SVGs |
| `runtime_root` | `instance.lock` |

Production resolves one `~/.gmark` application root from `BaseDirs::home_dir()`
and derives `config/`, `state/`, `cache/`, and `runtime/` below it. UI checks
use one absolute `GMARK_UI_CHECK_ROOT` sandbox and derive the same four child
roots. Business modules must not resolve platform directories directly.

## Cargo features and cross-crate forwarding contract

Root `Cargo.toml` defines seven named `[features]` plus `default`, and `gmark-infrastructure` defines one additional opt-in feature:

| Feature | Crate | Purpose & forwarding |
| --- | --- | --- |
| `updater-e2e` | `gmark` | Enables updater E2E test hooks (`gmark-infrastructure/updater-e2e`, `gmark-update-core/updater-e2e`). Not in `default`. |
| `code-highlight-core` | `gmark` | Core tree-sitter + highlight engine forwarded to `gmark-export`, `gmark-infrastructure`, `gmark-plugin-{markdown,media,source,structured}`, `gmark-source-tools`, and `gmark-ui`. |
| `code-highlight-official` | `gmark` | Enables `code-highlight-core` + 16 official grammars across highlight-aware crates. |
| `code-highlight-config` | `gmark` | Enables `code-highlight-core` + YAML/TOML grammars across highlight-aware crates. |
| `code-highlight-extra` | `gmark` | Enables `code-highlight-core` + extra grammars across highlight-aware crates. |
| `html-native` | `gmark` | Enables native HTML forwarding to `gmark-export`, `gmark-infrastructure`, `gmark-markdown`, and `gmark-plugin-markdown` (+ `native-html-render`). |
| `native-html-render` | `gmark` | Switches GPUI Markdown HTML blocks from raw-source fallback to native GPUI projection (`gmark-plugin-markdown/native-html-render`). |
| `spellcheck-harper` | `gmark-infrastructure` | Optional opt-in Harper backend (`dep:harper-core`); default builds use the zero-ML curated dictionary. |

Every crate depending on a feature-gated workspace crate declares
`default-features = false` and forwards features explicitly (except
`gmark-fuzz-support`, which keeps full Markdown/HTML parsing enabled for fuzzing).

## Quality contract & zero legacy raw-color allowlist

`cargo run -p xtask -- quality` enforces all five repository gates:

| Gate | Enforced rule |
| --- | --- |
| `source-size` | Manually maintained Rust files warn above 800 lines and fail above 1,200 lines (`xtask/src/quality.rs`). |
| `architecture` | Enforces 13 pure-domain crates, audited `gmark-file-platform`, all 5 target layers + Layer 3.5 `gmark-plugin-sdk`, `gmark-export` workspace allowlist (incl. `gmark-config`), forbids `gmark-ui -> gmark-export`, bans `*_parts` dirs/files under `src/` and `crates/`, enforces root-module boundaries, forbids root plugin view downcasts, forbids implementation `include!`, numbered source filenames, orphan Rust files, and unjustified lint-allow comments. |
| `test-layout` | Production `src/` paths cannot contain test fixtures, inline `mod tests { ... }`, inline `#[cfg(test)]` modules, or `#[test]` bodies. |
| `authors` | Manually maintained files must retain `@author kongweiguang` within the first 10 lines. |
| `ui-colors` | Runtime UI code under `src/`, `crates/gmark-ui/src/**`, `crates/gmark-workbench/src/**`, and `crates/gmark-plugin-*/src/**` must use semantic `ThemeColors` / `WorkbenchThemeTokens::material` tokens (excluding `theme/**` definitions and `*/evidence.rs`). |

## Verification matrix

| Check | Evidence it protects |
| --- | --- |
| `git diff --check` | Patch and whitespace integrity. |
| `cargo fmt --all -- --check` | Formatting consistency across all 28 workspace members. |
| `cargo run -p xtask -- quality` | Real-worktree `source-size`, `architecture`, `test-layout`, `authors`, and `ui-colors` gates (exit 0). |
| `cargo test -p xtask --locked` | Positive and negative fixtures for all five quality/architecture gates. |
| `cargo tree -p gmark-ui` | Confirms zero exact `gmark-export`, `chromiumoxide`, `tokio`, `typst`, or `wasmi` edges in `gmark-ui` (only `typst-syntax` arrives via `gmark-source-tools`). |
| `cargo check -p gmark --locked --no-default-features` | Minimal feature-free build without transitive feature leakage. |
| `cargo check -p gmark --locked --no-default-features --features code-highlight-core,html-native` | Minimal highlight + native HTML subset forwarding. |
| `cargo check --workspace --all-targets --all-features --locked` | Full workspace compilation (libs, 3 bins, consolidated tests, 20 benches) with lockfile unchanged. |
| `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | Zero compiler or Clippy warnings across all targets. |
| `cargo test --workspace --all-features --locked -j 2 -- --test-threads=2` | Full workspace unit and consolidated integration test suites (matching `.github/workflows/quality.yml`). |
