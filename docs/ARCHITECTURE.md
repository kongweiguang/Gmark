<!-- @author kongweiguang -->

# GMark architecture

This document is the architecture contract for the workspace. It records the
landed five-layer pluginized clean architecture (including the Layer 3.5 plugin
SDK contract boundary), the Rust `1.98` / `gpui-pre 0.3.14` / `gpui-kit 0.11.0`
desktop runtime baseline, all 26 workspace crates, dependency directions,
feature-forwarding rules, and the quality gates enforced by `xtask`. Changes
that cross a boundary must update code, tests, and this contract together.

## Runtime engine & UI kit baseline (Rust 1.98)

- **Toolchain & Cargo resolver**: Rust `1.98` (`edition = "2024"`, `resolver = "3"`).
- **Rendering engine (`gpui-pre 0.3.14`)**: Workspace aliases `gpui = { package = "gpui-pre", version = "=0.3.14" }` and `gpui_platform = { package = "gpui-pre-platform", version = "=0.3.14", ... }`, while `gmark-paged-document` aligns on `gpui-pre-sum-tree = "=0.3.14"` (zero dual-version engine crates).
- **Minimal upstream vendor patches (`UPSTREAM_PATCHES.md`)**: Root `[patch.crates-io]` patches `vendor/gpui-pre`, `vendor/gpui-pre-windows`, and `vendor/gpui-pre-wgpu` for audited GMark requirements documented in `UPSTREAM_PATCHES.md`:
  1. Windows IME composition terminal protocol (`CompositionEnd::{Committed, Cancelled}` + `finish_ime_composition`);
  2. Zero-relayout syntax recoloring (`WrappedLine::with_decoration_runs`) and fractional long-line glyph precision;
  3. Minimal Linux font environment fallback (`Liberation Sans` + `all_font_names()` scan) preserving requested text style;
  4. Linux synthetic italic for upright-only fonts, including per-glyph font fallback and isolated raster cache identities.
- **Trimmed `gpui-kit 0.11.0` integration (`gmark-ui`, `gmark-plugin-settings` and Linux workbench)**:
  - Root `[workspace.dependencies]` pins `gpui_kit = { package = "gpui-kit", version = "=0.11.0", default-features = false, features = ["component", "x11"] }` — strictly disabling `assets`, `tree-sitter`, and `syntect` to prevent asset/grammar duplication or binary bloat, and resolving against the single patched `gpui-pre 0.3.14`.
  - **Unidirectional theme bridge (`crates/gmark-ui/src/theme/kit.rs`)**: `init_gpui_kit` and `sync_gpui_kit_theme` project GMark's 5 built-in palettes (10 light/dark themes) and `WorkbenchThemeTokens::material` (`high_contrast`, `reduced_transparency`, `reduced_motion`) one-way into `gpui_kit::component::Theme` on startup and whenever appearance/theme/accessibility preferences change.
  - **Strict control boundary**: `gmark-ui::controls` adopts `gpui-kit` primitives through thin adapters (`Button`, `Switch`, `Tooltip`, `PopupMenuSeparator`) while keeping GMark's custom Windows Terminal `controls/tabs.rs`, Windows IME `text/input*.rs`, zero-relayout `text/source_line*.rs`, and single-authority `Workbench::OverlayStack` (never mounting `gpui_base::Root`).
  - **Linux client window decoration**: the workbench uses `window_border` for the shadow and client inset, and captures resize gestures at visible edges while leaving normal controls and prompts to their existing event routes.

## Landed five-layer pluginized architecture

```text
Composition root: gmark (src/)
  Thin desktop composition root (`builtin_plugins.rs`, `composition.rs`, `app/`,
  `platform/`, `update_agent/`, `bin/`) wiring platform bridges and Layers 1–5.
   ↓
Layer 5: Plugins (5 crates, depend on `gmark-plugin-sdk`, NEVER `gmark-workbench`)
  gmark-plugin-markdown   (Markdown Live/Split/Source + semantic blocks + LaTeX/Mermaid; -> gmark-plugin-source)
  gmark-plugin-source     (Plain-text & >16 MiB Paged SourceSurfaceView)
  gmark-plugin-structured (JSON Graph, JSONL, CSV/TSV tables; -> gmark-plugin-source)
  gmark-plugin-media      (Raster ImagePreviewView, resident SvgPreviewView, OpenFailureView; -> gmark-plugin-source)
  gmark-plugin-settings   (Built-in singleton workbench Settings tab with live apply & debounced auto-save)
   ↓
Layer 4: Workbench shell (1 crate, depends on `gmark-plugin-sdk`, NEVER `gmark-plugin-*`)
  gmark-workbench         (Workbench, single-track PaneTree, OverlayStack, Windows Terminal tabs, Chrome & Workspace slots)
   ↓
Layer 3.5: Plugin SDK contract boundary (1 crate)
  gmark-plugin-sdk        (PaneItemHandle/AnyPaneItem/PaneItemEvent, DocumentPluginFactory, PluginFactoryRegistry, contributions, SplitViewHost)
   ↓
Layer 3: UI foundation (1 crate)
  gmark-ui                (Theme/WorkbenchThemeTokens::material, gpui-kit 0.11.0 bridge, i18n, actions, controls, TextInput/SourceLine, accessibility DTOs)
   ↓
Layer 2: Application & Infrastructure (2 crates, strictly UI/platform-free)
  gmark-application       (DocumentService, OpenRouter, DocumentPluginRegistry, Ports, Close/Persistence/AutoSave workflows)
  gmark-infrastructure    (LocalDocumentIo, debounced file_watch, recovery, export, net/updater transport, Harper spellcheck)
   ↓
Layer 1: Pure domain crates (14 crates, strictly UI/platform-free)
  gmark-config, gmark-document-core, gmark-document, gmark-document-runtime,
  gmark-export, gmark-fuzz-support, gmark-i18n, gmark-json-graph,
  gmark-markdown, gmark-math-edit, gmark-paged-document, gmark-recovery-codec,
  gmark-source-tools, gmark-update-core

Tooling: xtask (repository quality & architecture gate runner, zero workspace dependencies)
```

## Workspace crate inventory (26 members)

| Layer | Crate | Directory | Responsibility boundary |
| --- | --- | --- | --- |
| Root | `gmark` | `src/` | Thin desktop composition root, built-in plugin registration & validation, OS bridges (`platform/`, `trash`), app lifecycle/menus/preferences/updater, and `gmark`/`gmark-update-helper`/`gmark-update-agent` binaries. |
| Layer 5 | `gmark-plugin-markdown` | `crates/gmark-plugin-markdown/src/` | Pure `MarkdownView` (`Live`/`Split`/`Source`), semantic `Block`s, title gutter, dual Live math editor, LaTeX/Mermaid rendering, `SharedMarkdownViewState`, `SharedRenderAssetManager`, and `MarkdownPluginFactory`. |
| Layer 5 | `gmark-plugin-source` | `crates/gmark-plugin-source/src/` | Reusable `SourceSurfaceView` on `gmark-ui::text::{SourceLine, TextInput}`, `FoldProjectionIndex`, resident + >16 MiB Paged editing, and `SourcePluginFactory`. |
| Layer 5 | `gmark-plugin-structured` | `crates/gmark-plugin-structured/src/` | JSON Graph, JSONL, CSV/TSV `StructuredSurfaceView`, real `DerivedProjectionProvider` implementations, in-tab `Source`/`Structure`/`Split` over `SourceSurfaceView`, and `StructuredPluginFactory`. |
| Layer 5 | `gmark-plugin-media` | `crates/gmark-plugin-media/src/` | Read-only raster `ImagePreviewView`, resident `SvgPreviewView`/`SvgDocumentView` over `SourceSurfaceView`, `OpenFailureView`, and `MediaPluginFactory`. |
| Layer 5 | `gmark-plugin-settings` | `crates/gmark-plugin-settings/src/` | Built-in singleton workbench Settings tab (`SettingsView`, `SettingsPaneItemHandle`) mounted strictly via `gmark-plugin-sdk` with live apply, search index, and debounced CAS auto-save. |
| Layer 4 | `gmark-workbench` | `crates/gmark-workbench/src/` | Window-scoped `Workbench`, single-track `PaneTree`, single `OverlayStack`, Windows Terminal tab bar, `StandardChromeSlot`, and `WorkspaceSidebarSlot` consuming `gmark-plugin-sdk` contracts. |
| Layer 3.5 | `gmark-plugin-sdk` | `crates/gmark-plugin-sdk/src/` | Frozen contract boundary between `gmark-workbench` and all plugins: `PaneItemHandle`, `AnyPaneItem`, `PaneItemEvent`, `DocumentPluginFactory`, `PluginFactoryRegistry`, declarative contributions, workspace command codecs, and `SplitViewHost`. |
| Layer 3 | `gmark-ui` | `crates/gmark-ui/src/` | Semantic `ThemeColors`/`WorkbenchThemeTokens::material`, unidirectional `gpui-kit 0.11.0` theme bridge (`theme/kit.rs`), localization globals, GPUI actions/keybindings, `gpui-kit`-backed shell controls (`Button`, `Switch`, `Tooltip`, `PopupMenuSeparator`) plus custom Windows Terminal tabs, `TextInput`/`SourceLine` text primitives, and platform-free accessibility DTOs. |
| Layer 2 | `gmark-application` | `crates/gmark-application/src/` | Process-wide `DocumentService`, unified `OpenRouter`, declarative `DocumentPluginRegistry`, inverted IO/watcher/spellcheck ports, and close/persistence/auto-save workflow state machines. |
| Layer 2 | `gmark-infrastructure` | `crates/gmark-infrastructure/src/` | Pure-Rust filesystem IO, debounced file watching, crash-recovery persistence, export adapters, HTTP/updater transport, and local Harper spellchecking. |
| Layer 1 | `gmark-config` | `crates/gmark-config/src/` | Configuration directories (`AppDirs`), preferences, recent files, and workspace-session v1–v10 codecs. |
| Layer 1 | `gmark-document-core` | `crates/gmark-document-core/src/` | Open `FormatRegistry`, `FormatId`/`FormatDescriptor`, storage/view policies, document IDs, and derived projection contracts. |
| Layer 1 | `gmark-document` | `crates/gmark-document/src/` | Resident Rope-backed document buffer, transactions, undo/redo, and source format helpers. |
| Layer 1 | `gmark-document-runtime` | `crates/gmark-document-runtime/src/` | Document lifecycle controller, shared leases, encoding/recovery orchestration, and resident/paged dispatch. |
| Layer 1 | `gmark-export` | `crates/gmark-export/src/` | HTML, PDF, and PNG export pipeline, resources, Chromium integration, math, and export themes. |
| Layer 1 | `gmark-fuzz-support` | `crates/gmark-fuzz-support/src/` | Shared deterministic fuzzing harnesses over document, Markdown, and recovery codecs (not linked by `gmark`). |
| Layer 1 | `gmark-i18n` | `crates/gmark-i18n/src/` | Locale metadata, catalogs, JSONC packs, built-ins, and translation fallback. |
| Layer 1 | `gmark-json-graph` | `crates/gmark-json-graph/src/` | GPUI-independent JSON graph model, layout, and query utilities. |
| Layer 1 | `gmark-markdown` | `crates/gmark-markdown/src/` | Markdown blocks, inline content, parsing, serialization, resources, HTML safety IR, tables, and TOC. |
| Layer 1 | `gmark-math-edit` | `crates/gmark-math-edit/src/` | GPUI-independent lossless LaTeX structure model, cursor operations, geometry, and opaque fallback. |
| Layer 1 | `gmark-paged-document` | `crates/gmark-paged-document/src/` | Disk-backed PieceTree/SumTree paged document, encoding detection, delimited tables, and atomic saves. |
| Layer 1 | `gmark-recovery-codec` | `crates/gmark-recovery-codec/src/` | Binary crash-recovery log encoding, CRC verification, replay, and compaction primitives. |
| Layer 1 | `gmark-source-tools` | `crates/gmark-source-tools/src/` | Folding, formatting, tree-sitter highlighting, language selection, incremental work, and ranges. |
| Layer 1 | `gmark-update-core` | `crates/gmark-update-core/src/` | Update envelopes, manifests, Ed25519 verification, rollout policy, protocol, staging, and update errors. |
| Tooling | `xtask` | `xtask/src/` | Enforces `source-size`, `architecture`, `test-layout`, `authors`, and `ui-colors` gates plus updater E2E helpers. |

Shared third-party dependency versions and default feature sets are centralized
in root `[workspace.dependencies]`; member manifests inherit them via
`.workspace = true` to prevent version or feature drift.

## Thin root package composition layout

Legacy monoliths (`src/editor/**`, `src/document_host/**`, `src/components/**`,
and `src/source_tools/**`) have been completely removed. The root crate `src/`
now contains only the thin desktop composition root, platform bridges, and
application lifecycle glue:

```text
src/
├── builtin_plugins.rs             declares, registers, and validates built-in document plugin factories and settings plugin metadata
├── composition.rs                 DesktopComposition global assembling DocumentService, OpenRouter, Workbench, Chrome & Workspace slots
├── composition_ports.rs           native SystemTrashPort (`trash`), probe/reader ports, DesktopChromeSlot wrapper
├── composition_accessibility.rs   Entity<Workbench> <-> native AccessKit AccessibilityBridge wiring
├── app/                           bootstrap, config glue, menus/QuitCoordinator, preferences window, diagnostics, update coordinator
├── platform/                      native window chrome, cross-platform AF_UNIX single-instance IPC, macOS URLs, OS visual preferences, AccessKit bridge
├── ui/                            thin facades over gmark-ui (actions, controls, i18n, theme, motion, text_editing, visual_preferences)
├── adapters/                      thin facades over gmark-infrastructure (document_io, resource_io, recovery, export)
├── net/                           HTTP transport & update-download facade over gmark-infrastructure
├── update_agent/                  standalone update feedback window & AccessKit bridge
├── spellcheck.rs                  thin facade over gmark-infrastructure::spellcheck
├── lib.rs                         crate facade (zero top-level `#![allow(...)]`, keeps `#![recursion_limit = "256"]`)
├── main.rs                        Velopack bootstrap + `gmark::run()`
└── bin/                           `gmark-update-helper` & `gmark-update-agent`
```

## Workspace dependency graph & enforced boundaries

```text
gmark (composition root)
  -> gmark-plugin-markdown, gmark-plugin-source, gmark-plugin-structured, gmark-plugin-media, gmark-plugin-settings
  -> gmark-workbench, gmark-ui, gmark-application, gmark-infrastructure
  -> Layer 1 domain crates (excluding gmark-fuzz-support)

gmark-plugin-markdown   -> gmark-plugin-source, gmark-plugin-sdk, gmark-ui, gmark-application, gmark-infrastructure, Layer 1
gmark-plugin-source     -> gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-plugin-structured -> gmark-plugin-source, gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-plugin-media      -> gmark-plugin-source, gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-plugin-settings   -> gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-workbench         -> gmark-plugin-sdk, gmark-ui, gmark-application, Layer 1
gmark-plugin-sdk        -> gmark-ui, gmark-application, Layer 1
gmark-ui                -> gmark-application, Layer 1
gmark-infrastructure    -> gmark-application, Layer 1
gmark-application       -> Layer 1
```

The directional boundaries enforced by `xtask architecture` are:

- **Layer 1 (all 14 pure-domain crates)**: must not depend on GPUI (`gpui`,
  `gpui-pre*` except pure-data `gpui-pre-sum-tree`, `gpui-kit*`,
  `gpui-component*`, `gpui-base`), AccessKit, window-platform crates/APIs,
  `std::os::windows::process`, `gmark`, or any higher-layer crate.
  `gmark-export` may depend on workspace crates only through `gmark-markdown`
  and `gmark-source-tools`.
- **Layer 2 (`gmark-application`, `gmark-infrastructure`)**: must not depend on
  GPUI (`gpui*` / `gpui-kit*` / `gpui-component*` / `gpui-base`), AccessKit,
  window-platform crates/APIs, `gmark-ui`, `gmark-plugin-sdk`, `gmark-workbench`,
  `gmark-plugin-*`, or `gmark`. `gmark-application` also forbids
  `std::os::windows::process`.
- **Layer 3 (`gmark-ui`)**: must not depend on `gmark-plugin-sdk`,
  `gmark-workbench`, `gmark-plugin-*`, or `gmark`.
- **Layer 3.5 (`gmark-plugin-sdk`)**: must not depend on `gmark-workbench`,
  `gmark-plugin-*`, or `gmark`.
- **Layer 4 (`gmark-workbench`)**: must not depend on `gmark-plugin-*` or
  `gmark` (allowed to depend on `gmark-plugin-sdk`).
- **Layer 5 (`gmark-plugin-*`, excluding `gmark-plugin-sdk`)**: must not depend
  on `gmark` or `gmark-workbench` (both normal `Cargo.toml` dependencies and
  production `src/` references to `gmark_workbench::` are forbidden — plugins
  depend on `gmark-plugin-sdk` instead). Sibling `gmark-plugin-*` edges are
  forbidden except `gmark-plugin-markdown`, `gmark-plugin-structured`, and
  `gmark-plugin-media` reusing `gmark-plugin-source`.
- **Root `src/` module boundaries**: lower-level root modules (`net`, `ui`,
  `platform`, `adapters`) must not reach back into `app`; root `src/` must not
  downcast concrete plugin views (`MarkdownView`, `SourceSurfaceView`,
  `StructuredSurfaceView`, `SvgDocumentView`, `SvgPreviewView`,
  `ImagePreviewView`, `OpenFailureView`, `SettingsView`) and must interact
  through `PaneItemHandle`.

## User data directory boundary

`gmark_config::AppDirs` is the only production authority for platform user
data paths. It resolves paths without creating them; the subsystem performing
the first write validates and creates its owned root on demand.

| Root | Owned data |
| --- | --- |
| `config_root` | `config.toml`, `languages/` |
| `state_root` | `.history`, workspace sessions (`workspace-session.json`), installation ID, recovery, crash reports |
| `cache_root` | updater transactions, large-document indexes, LaTeX and Mermaid SVGs |
| `runtime_root` | `instance.lock` |

Production resolves one `~/.gmark` application root from `BaseDirs::home_dir()`
and derives `config/`, `state/`, `cache/`, and `runtime/` below it. UI checks
use one absolute `GMARK_UI_CHECK_ROOT` sandbox and derive the same four child
roots. Business modules must not resolve platform directories directly.

## Markdown HTML & process-scoped render state boundaries

- `crates/gmark-markdown/src/html.rs` owns the HTML safety boundary (html5ever +
  Ammonia -> `Send + Sync` `HtmlRenderTree`), shared by both GPUI rendering and
  HTML/PDF export.
- `gmark_plugin_markdown::{SharedMarkdownViewState, SharedRenderAssetManager}`
  are registered as GPUI globals in the composition root so duplicate views
  share fold/column state (never written back into Markdown bytes) and one
  bounded render-asset budget.
- `DesktopComposition` mounts `AccessibilityBridge` (`src/platform/accessibility.rs`)
  directly over `Workbench::accessibility_snapshot(cx)` using shared
  `gmark_ui::accessibility` DTOs, and forwards `ActionRequest`s back into
  `Workbench` and `UpdateCoordinator`.

## Cargo features and cross-crate forwarding contract

Root `Cargo.toml` defines seven named `[features]` plus `default`:

| Feature | Purpose & forwarding |
| --- | --- |
| `updater-e2e` | Enables updater E2E test hooks (`gmark-infrastructure/updater-e2e`, `gmark-update-core/updater-e2e`). Not in `default`. |
| `code-highlight-core` | Core tree-sitter + highlight engine forwarded to `gmark-export`, `gmark-infrastructure`, `gmark-plugin-markdown`, `gmark-plugin-media`, `gmark-plugin-source`, `gmark-plugin-structured`, `gmark-source-tools`, and `gmark-ui`. |
| `code-highlight-official` | Enables `code-highlight-core` + 16 official grammars across all highlight-aware workspace crates. |
| `code-highlight-config` | Enables `code-highlight-core` + YAML/TOML grammars across all highlight-aware workspace crates. |
| `code-highlight-extra` | Enables `code-highlight-core` + extra grammars across all highlight-aware workspace crates. |
| `html-native` | Enables tree-sitter HTML + `native-html-render`, forwarded to `gmark-export`, `gmark-infrastructure`, `gmark-markdown`, and `gmark-plugin-markdown`. |
| `native-html-render` | Switches GPUI Markdown HTML blocks from raw-source fallback to native GPUI projection (`gmark-plugin-markdown/native-html-render`). |

Every crate depending on a feature-gated workspace crate declares
`default-features = false` and forwards features explicitly (except
`gmark-fuzz-support`, which keeps full Markdown/HTML parsing enabled for fuzzing).

## Quality contract & zero legacy raw-color allowlist

`cargo run -p xtask -- quality` enforces all five repository gates with **zero
errors and zero legacy raw-color allowlist entries**:

| Gate | Enforced rule |
| --- | --- |
| `source-size` | Manually maintained Rust files warn above 500 lines and fail above 800 lines. All historical >800-line violations from legacy `src/editor/` and `src/document_host/` have been eliminated. |
| `architecture` | Enforces 14 domain crates, all 5 target layers + Layer 3.5 `gmark-plugin-sdk`, `gmark-export` workspace allowlist, root-module boundaries, forbidden root plugin view downcasts, no implementation `include!`, no numbered source filenames, no orphan Rust files, and justified lint-allow comments. |
| `test-layout` | Production `src/` paths cannot contain test fixtures, inline `mod tests { ... }`, inline `#[cfg(test)]` modules, or `#[test]` bodies. |
| `authors` | Manually maintained files must retain `@author kongweiguang` within the first 10 lines. |
| `ui-colors` | Runtime UI code under `src/`, `crates/gmark-ui/src/**`, `crates/gmark-workbench/src/**`, and `crates/gmark-plugin-*/src/**` must use semantic `ThemeColors` / `WorkbenchThemeTokens::material` tokens. Both `LEGACY_UI_COLOR_LINES` and `CONTENT_COLOR_PATHS` in `xtask/src/ui_colors.rs` are empty (`&[]`). |

## Verification matrix

| Check | Evidence it protects |
| --- | --- |
| `git diff --check` | Patch and whitespace integrity. |
| `cargo fmt --all -- --check` | Formatting consistency across all 26 workspace crates. |
| `cargo run -p xtask -- quality` | Real-worktree `source-size`, `architecture`, `test-layout`, `authors`, and `ui-colors` gates (exit 0). |
| `cargo test -p xtask --locked` | Positive and negative fixtures for all five quality/architecture gates. |
| `cargo check -p gmark --locked --no-default-features` | Minimal feature-free build without transitive feature leakage. |
| `cargo check -p gmark --locked --no-default-features --features code-highlight-core,html-native` | Minimal highlight + native HTML subset forwarding. |
| `cargo check -p gmark --locked` | Default root package compilation. |
| `cargo check --workspace --all-targets --all-features --locked` | Full workspace compilation (libs, bins, tests, 20 benches) with lockfile unchanged. |
| `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | Zero compiler or Clippy warnings across all targets (with zero root `#![allow(...)]`). |
| `cargo test --lib -p gmark --locked quit_application -- --nocapture` | Release CI gate validating multi-window `Entity<Workbench>` quit coordination (`>= 2` tests). |
| `cargo test -p gmark --bin gmark-update-helper --locked && cargo test -p gmark --bin gmark-update-agent --locked` | Update helper and update agent binary suites. |
| `cargo test --workspace --all-features --locked -j 1` | Full workspace unit and integration test suite. |
