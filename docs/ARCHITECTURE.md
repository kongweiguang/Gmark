<!-- @author kongweiguang -->

# GMark architecture

This document is the architecture contract for the GMark workspace. It records
the bounded-context + vertical-plugin architecture (including the unified
UI-free `gmark-session` layer, the Layer 3.5 `gmark-plugin-sdk` boundary, and
the audited `gmark-file-platform` FFI crate), the `Rust 1.100.0` / `gpui 0.3.0`
/ `gpui-kit 1.2.0` / `resvg 0.49.0` desktop runtime baseline, all **25
workspace members** (23 crates under `crates/` + root `gmark` + `xtask`),
dependency directions, feature forwarding rules, and the quality gates enforced
by `xtask`. Changes that cross a boundary must update code, tests, and this
contract together.

## Runtime engine & UI kit baseline (Rust 1.100.0)

- **Toolchain & Cargo resolver**: Rust `1.100.0` (`rust-toolchain.toml`, `edition = "2024"`, `resolver = "3"`, `rust-version = "1.100"`).
- **Rendering engine (`gpui 0.3.0`)**: Workspace pins `gpui = "=0.3.0"` and `gpui_platform = "=0.3.0"` (with `font-kit`, `wayland`, `x11`, `runtime_shaders`), `resvg = "=0.49.0"`, `typst = "0.15.1"`, `pdfium-render = "0.9.4"`, `accesskit = "=0.24.1"`, and `velopack = "=1.2.0"`.
- **Vendored upstream patches (`UPSTREAM_PATCHES.md`)**: Root `[patch.crates-io]` patches five vendored crates (`vendor/gpui`, `vendor/gpui_platform_windows`, `vendor/gpui_renderer_wgpu`, `vendor/gpui_platform_macos`, and `vendor/accesskit_macos 0.26.3`) plus Zed's pinned `async-process` git fork for audited IME composition terminal protocol, zero-relayout recoloring, font fallback, trackpad pinch hit-testing, padded viewport geometry, uniform list non-culling, single-owner custom window accessibility, deferred draw `text_style_stack` restoration, Linux synthetic italic, and macOS detached-view safety.
- **Trimmed `gpui-kit 1.2.0` integration (`gmark-ui`, `gmark-plugin-settings`, and Linux workbench)**:
  - Root `[workspace.dependencies]` pins `gpui_kit = { package = "gpui-kit", version = "=1.2.0", default-features = false, features = ["gpui-pre", "component", "x11"] }` — disabling default `assets`, `tree-sitter`, and `syntect` bundles to avoid asset/grammar duplication and binary bloat, resolving against the single patched `gpui 0.3.0`.
  - **Unidirectional theme bridge (`crates/gmark-ui/src/theme/kit.rs`)**: `init_gpui_kit` and `sync_gpui_kit_theme` project GMark's **6 built-in palette families (12 light/dark themes, defaulting to `Gmark`)** and `WorkbenchThemeTokens::material` (`high_contrast`, `reduced_transparency`, `reduced_motion`) one-way into `gpui_kit::component::Theme` on startup and whenever appearance, theme, or accessibility preferences change.
  - **Strict control boundary**: `gmark-ui::controls` adopts `gpui-kit` primitives through thin adapters while keeping GMark's custom Windows Terminal concave-shoulder tabs, Windows IME text inputs, zero-relayout `SourceLine`, and single-authority `Workbench::OverlayStack` (never mounting `gpui_base::Root`).
  - **Linux client window decoration**: the workbench uses `window_border` for the shadow and client inset, capturing resize gestures at visible edges while leaving normal controls and prompts to their existing event routes.

## Cohesive bounded-context + vertical-plugin architecture

```text
Composition root: gmark (src/)
  Thin desktop composition root (`builtin_plugins.rs`, `composition*.rs`, `app/`,
  `platform/`, `net/`, `update_agent/`, `bin/`) wiring platform bridges and Layers 1–5.
  Re-exports `gmark_session::{io::document_io, perf, recovery}` and
  `gmark_ui::{actions, i18n, theme}` directly from `src/lib.rs`.
   ↓
Layer 5: Plugins (7 crates, depend on `gmark-plugin-sdk`, NEVER `gmark-workbench`)
  gmark-plugin-markdown   (Markdown Live/Source/Split/Preview + blocks + LaTeX/Mermaid + `spellcheck.rs` / optional `spellcheck-harper` + `assets/resource_io.rs`; -> gmark-plugin-source; zero `gmark-export`/`gmark-typst`/`reqwest`/`ed25519-dalek` deps)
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
  gmark-plugin-sdk        (PaneItemHandle/AnyPaneItem/PaneItemEvent, DocumentPluginFactory, PluginFactoryRegistry, contributions, SplitViewHost, `OpenPolicyGlobal`)
   ↓
Layer 3: UI foundation (1 crate, decoupled from `gmark-session`, `gmark-paged-document`, and `gmark-export`)
  gmark-ui                (Theme/WorkbenchThemeTokens::material, gpui-kit 1.2.0 bridge, i18n, actions, controls, TextInput/SourceLine, accessibility DTOs)
   ↓
Session layer (1 crate, strictly UI/platform-free)
  gmark-session           (Unified `gmark-document-runtime` + `gmark-application` + remaining `gmark-infrastructure` document IO/watch/recovery/`resource_io`; single `DocumentEncoding`/`OpenedMarkdown`/`FileWatchSignal`, direct `DocumentReaderPort` impl on `LocalDocumentIo` & `FileWatcherPort` impl on `LocalFileWatcherPort`)
   ↓
Pure domain & engine crates (10 crates, strictly UI/platform-free)
  gmark-config (incl. `export_contract`, `EditorSettingsState`/`StatusBarSettingsState`, v10-only workspace session codec),
  gmark-document (merged `gmark-document-core` + resident Rope; `DocumentSnapshot` trait vs `ResidentSnapshot`, `Transaction` vs `ResidentTransaction`, `recovery_codec`),
  gmark-paged-document, gmark-export (`ExportFormat` & `mermaid_palette_from_export_theme`),
  gmark-i18n, gmark-markdown (0 internal workspace deps; optional `mermaid` & `is_remote_image_source`),
  gmark-math-edit, gmark-source-tools, gmark-typst,
  gmark-updater (renamed from `gmark-update-core`; optional `transport` feature keeping core/default zero-`reqwest`)

Audited FFI layer: gmark-file-platform (1 crate, `unsafe_code = "deny"`, only `windows-sys` / `rustix`)
Tooling / Testing:
  xtask              (repository quality & architecture gate runner, zero workspace dependencies)
  gmark-fuzz-support (shared deterministic fuzzing harnesses; not linked by `gmark`)
```

## Workspace crate inventory (25 members)

Total workspace members: **25** (root `gmark` + 23 crates under `crates/` + `xtask`).

| Layer | Crate | Directory | Responsibility boundary |
| --- | --- | --- | --- |
| Root | `gmark` | `src/` | Thin desktop composition root, built-in plugin registration & validation, OS bridges (`platform/`, `net/http.rs`, `trash`), app lifecycle/menus/preferences/updater, and `gmark`/`gmark-update-helper`/`gmark-update-agent` binaries. |
| Layer 5 | `gmark-plugin-markdown` | `crates/gmark-plugin-markdown/src/` | Pure `MarkdownView` (`Live`/`Split`/`Source`/`Preview`), semantic `Block`s, title gutter, widened 520 px Live math editor, LaTeX/Mermaid rendering, `SharedMarkdownViewState`, `SharedRenderAssetManager`, `assets/resource_io.rs`, local offline `spellcheck.rs` (default zero-ML dictionary; optional `spellcheck-harper`), and `MarkdownPluginFactory`. Zero `gmark-export`, `gmark-typst`, `reqwest`, or `ed25519-dalek` dependencies. |
| Layer 5 | `gmark-plugin-source` | `crates/gmark-plugin-source/src/` | Reusable `SourceSurfaceView` on `gmark-ui::text::{SourceLine, TextInput}`, `FoldProjectionIndex`, resident + >16 MiB Paged editing, and `SourcePluginFactory`. |
| Layer 5 | `gmark-plugin-structured` | `crates/gmark-plugin-structured/src/` | JSON Graph (including folded pure `json_graph_model/`), JSONL, CSV/TSV `StructuredSurfaceView`, real `DerivedProjectionProvider` implementations, in-tab `Source`/`Structure`/`Split` over `SourceSurfaceView`, and `StructuredPluginFactory`. |
| Layer 5 | `gmark-plugin-media` | `crates/gmark-plugin-media/src/` | Read-only raster `ImagePreviewView`, resident `SvgPreviewView`/`SvgDocumentView` over `SourceSurfaceView`, `OpenFailureView`, and `MediaPluginFactory`. |
| Layer 5 | `gmark-plugin-pdf` | `crates/gmark-plugin-pdf/src/` | Read-only paginated PDF viewer powered by `pdfium-render` with zoom, fit-to-width/page, full-text search, bookmark outline, and text selection copy. |
| Layer 5 | `gmark-plugin-typst` | `crates/gmark-plugin-typst/src/` | Native Typst `Split`/`Source`/`Preview` editor over `SourceSurfaceView`, bidirectional sync, cross-tab `#include` shadowing, diagnostics bar, insert snippets, and offline export. |
| Layer 5 | `gmark-plugin-settings` | `crates/gmark-plugin-settings/src/` | Built-in singleton workbench Settings tab (`SettingsView`, `SettingsPaneItemHandle`) mounted strictly via `gmark-plugin-sdk` with live apply, search index, and debounced CAS auto-save. |
| Layer 4 | `gmark-workbench` | `crates/gmark-workbench/src/` | Window-scoped `Workbench`, single-track `PaneTree`, single `OverlayStack`, Windows Terminal concave-shoulder tab bar, `StandardChromeSlot`, `WorkspaceSidebarSlot`, and conflict/diff tabs consuming `gmark-plugin-sdk` contracts. |
| Layer 3.5 | `gmark-plugin-sdk` | `crates/gmark-plugin-sdk/src/` | Frozen contract boundary between `gmark-workbench` and all plugins: `PaneItemHandle`, `AnyPaneItem`, `PaneItemEvent`, `DocumentPluginFactory`, `PluginFactoryRegistry`, declarative contributions, workspace command codecs, `SplitViewHost`, and `OpenPolicyGlobal`. |
| Layer 3 | `gmark-ui` | `crates/gmark-ui/src/` | Semantic `ThemeColors`/`WorkbenchThemeTokens::material` (6 families / 12 themes), unidirectional `gpui-kit 1.2.0` theme bridge (`theme/kit.rs`), localization globals (`i18n/core/`), GPUI actions/keybindings, `gpui-kit`-backed shell controls plus custom tabs, `TextInput`/`SourceLine`, and accessibility DTOs. Decoupled from `gmark-session`, `gmark-paged-document`, and `gmark-export`. |
| Session | `gmark-session` | `crates/gmark-session/src/` | Unified UI-free document session layer merging former `gmark-document-runtime`, `gmark-application`, and remaining `gmark-infrastructure` document IO/watch/recovery/`resource_io`: `DocumentSession`, `DocumentController`, `DocumentService`, `OpenRouter`, `DocumentPluginRegistry`, close/persistence/auto-save workflows, `perf`, single `DocumentEncoding`/`OpenedMarkdown`/`FileWatchSignal`, direct `DocumentReaderPort` impl on `LocalDocumentIo`, direct `FileWatcherPort` impl on `LocalFileWatcherPort`, and multiplexed parent-directory debounced `file_watch`. |
| Domain | `gmark-config` | `crates/gmark-config/src/` | Configuration directories (`AppDirs`), preferences (default `Gmark` palette), recent files, pure `export_contract` (`ExportTheme`, `ExportTemplateRegistry`), `EditorSettingsState`/`StatusBarSettingsState`, and **v10-only** workspace session codec. |
| Domain | `gmark-document` | `crates/gmark-document/src/` | Unified source-first document core merging former `gmark-document-core` and resident Rope buffer: `FormatRegistry`, `FormatId`/`FormatDescriptor`, storage/view policies, `DocumentSnapshot` trait vs `ResidentSnapshot`, `Transaction` vs `ResidentTransaction`, undo/redo, source format helpers, atomic saves, and folded binary crash-recovery log codec (`recovery_codec`). |
| Domain | `gmark-paged-document` | `crates/gmark-paged-document/src/` | Disk-backed PieceTree/SumTree paged document, encoding detection, delimited tables, and atomic saves. |
| Domain | `gmark-export` | `crates/gmark-export/src/` | HTML, Typst PDF/PNG (default offline backend), and optional Chromium/Edge export pipeline, resources, math, `ExportFormat`, `mermaid_palette_from_export_theme`, and export theme re-exports from `gmark-config::export_contract`. Exposes only `default = ["html-native"]` and `html-native = ["gmark-markdown/html-native"]`. |
| Domain | `gmark-i18n` | `crates/gmark-i18n/src/` | Locale metadata, catalogs, JSONC packs, built-ins, and translation fallback. |
| Domain | `gmark-markdown` | `crates/gmark-markdown/src/` | Zero-internal-dependency Markdown blocks, inline content, parsing, serialization, resources, HTML safety IR, tables, TOC, `is_remote_image_source`, and optional `mermaid` renderer feature. |
| Domain | `gmark-math-edit` | `crates/gmark-math-edit/src/` | GPUI-independent lossless LaTeX structure model, cursor operations, geometry, and opaque fallback. |
| Domain | `gmark-source-tools` | `crates/gmark-source-tools/src/` | Folding, formatting, tree-sitter highlighting, language selection, incremental work, and ranges. |
| Domain | `gmark-typst` | `crates/gmark-typst/src/` | Pure-Rust offline Typst `0.15.1` compilation engine, sandboxed world, Markdown ↔ Typst conversion, PDF/PNG/SVG export, and OOM downsampling protection. |
| Domain | `gmark-updater` | `crates/gmark-updater/src/` | Thin adapter over `kong-updater`: update envelopes, manifests, Ed25519 verification, rollout policy, protocol, staging, and update errors. Default/core builds are zero-`reqwest`; optional `transport` feature enables `dep:gmark-config` and `kong-updater/transport-blocking` (per-chunk `IdleTimeoutReader`, HTTP 200/206/416 resume). |
| FFI | `gmark-file-platform` | `crates/gmark-file-platform/src/` | Audited minimal OS filesystem primitives (`unsafe_code = "deny"`, reparse-point / identity / oplock checks; only `windows-sys` on Windows and `rustix` on Unix). |
| Testing | `gmark-fuzz-support` | `crates/gmark-fuzz-support/src/` | Shared deterministic fuzzing harnesses over `gmark-document` and `gmark-markdown` (not linked by `gmark`). |
| Tooling | `xtask` | `xtask/src/` | Enforces `source-size`, `architecture`, `test-layout`, `authors`, and `ui-colors` gates plus updater E2E helpers. |

Shared third-party dependency versions and default feature sets are centralized
in root `[workspace.dependencies]`; member manifests inherit them via
`.workspace = true` to prevent version or feature drift.

## Key architectural decisions (bounded-context reorganization)

- **Workspace consolidation (28 → 25 workspace members; 26 → 23 crates under `crates/`)**:
  - **Wave 1** stripped `gmark-infrastructure` peripherals: moved `spellcheck.rs` (+ optional `spellcheck-harper`) and `assets/resource_io.rs` into `gmark-plugin-markdown`; moved `mermaid_palette_from_export_theme` and `ExportFormat` into `gmark-export`; moved `is_remote_image_source` into `gmark-markdown` alongside optional `mermaid`; renamed `gmark-update-core` → `gmark-updater` with optional `transport` feature (`dep:gmark-config`, `dep:reqwest`) so core/default stays zero-`reqwest`.
  - **Wave 2** merged `gmark-document-core` into `gmark-document` (clarifying `DocumentSnapshot` trait vs `ResidentSnapshot` and `Transaction` vs `ResidentTransaction`), moved `EditorSettingsState`/`StatusBarSettingsState` into `gmark-config`, moved `OpenPolicyGlobal` into `gmark-plugin-sdk`, and decoupled `gmark-ui` from `gmark-session`, `gmark-paged-document`, and `gmark-export`.
  - **Wave 3** unified `gmark-document-runtime`, `gmark-application`, and remaining `gmark-infrastructure` document IO/watch/recovery/`resource_io` into a single UI-free `gmark-session` crate.
- **Duplicate abstractions and indirection eliminated**:
  - Removed duplicate `auto_save.rs`, `DocumentEncoding`, `OpenedMarkdown`, and `FileWatchSignal` definitions — `gmark-session::io::ports` is the single definition site reused by `document_io` and `file_watch`.
  - `LocalDocumentIo` implements `DocumentReaderPort` and `LocalFileWatcherPort` implements `FileWatcherPort` directly inside `gmark-session`, without field-by-field adapter structs or root-level wrapper types.
  - Transitional root wrappers and forwarding aliases are eliminated: `src/app/document_service_types.rs` wrappers, `InfraFileWatcherPort`, `CompositionReaderPort`, and the `crate::net::update_v2` alias are gone, and root code calls `gmark_session` and `gmark_updater::transport` directly.
  - Eliminated the `export/` pass-through layer (`gmark-plugin-markdown` and `src/` call `gmark-export` directly or keep zero export edge for plugins).
  - Replaced per-file watcher relay threads with a single multiplexed parent-directory debouncer in `gmark-session::io::file_watch`.
- **Zero-ML default spellcheck**: `gmark-plugin-markdown::spellcheck` defaults to a lock-free curated English dictionary so normal builds omit the `harper-core` / `burn` ML stack. Optional feature `gmark-plugin-markdown/spellcheck-harper` re-enables Harper when explicitly requested.
- **Shared `gpui-kong` foundation reuse**: Root and domain crates import shared infrastructure from `gpui-kong` with `default-features = false` and opt-in features (`kong-core`, `kong-i18n`, `kong-updater`, `kong-updater-apply`, `kong-desktop-platform`, `kong-gpui-theme`, `kong-gpui-primitives`, `kong-gpui-workbench`). Outgoing update flows are 100% protocol v2/Velopack; `src/app/bootstrap/runtime/acknowledgement.rs` retains only a minimal read-only `LegacyIncomingApplyPlanV1` validator for non-external, capability-absent in-root legacy helpers during upgrade handoff. `gmark-updater::transport` explicitly configures `request_timeout` and per-chunk `idle_timeout` matching `kong_updater::BlockingUpdateTransport`'s `IdleTimeoutReader`.
- **Updater helpers retained**: `gmark-update-helper`, `gmark-update-agent`, and `acknowledgement` remain intact until a live Velopack `N -> N+1` in-app update verification completes on a published release.
- **Thin facades eliminated**: Former thin pass-through trees (`src/ui/`, `src/adapters/`, `src/app/config/`, `src/app/diagnostics/perf.rs`, `src/spellcheck.rs`) remain deleted. `src/lib.rs` re-exports `gmark_session::{io::document_io, perf, recovery}` and `gmark_ui::{actions, i18n, theme}` directly.
- **Inverted dependency severed**: Pure `ExportTheme` and `ExportTemplateRegistry` live in `gmark-config::export_contract` (re-exported by `gmark-export`), keeping `gmark-ui` free of `gmark-export` (and transitive `chromiumoxide`, `tokio`, `typst`, `wasmi`), `gmark-session`, and `gmark-paged-document`.
- **v10-only workspace session codec**: Legacy v1–v9 migration structs and transitional v9 Board markers are absent from `crates/gmark-config/src/workspace_codec.rs`.
- **Micro-crates previously folded**: `gmark-recovery-codec` folded into `gmark-document::recovery_codec`; `gmark-json-graph` folded into `gmark-plugin-structured::json_graph_model`.
- **`*_parts` banned**: Legacy `*_parts` directories and files across `src/` and `crates/` remain renamed to descriptive responsibility names and guarded by `xtask`.
- **Consolidated integration tests & Criterion benches**: Each crate under `crates/` ships a single integration test harness (`tests/integration.rs`, except `gmark-file-platform/tests/rename_noreplace.rs` and `gmark-fuzz-support/tests/corpus_replay.rs`), totaling **23 integration test files** across the 23 crates. Root `Cargo.toml` registers **20 Criterion benchmarks** (`harness = false`).

## Thin root package composition layout

```text
src/
├── builtin_plugins.rs             declares, registers, and validates built-in document plugin factories and settings plugin metadata
├── composition*.rs                DesktopComposition global assembling DocumentService, OpenRouter, Workbench, Chrome, export, extensions, update & AccessKit wiring
├── app/                           bootstrap (`runtime/`), diagnostics (`crash_report.rs`), document_service (`conflict_host`, `conflict_diff_port`), menu (`windows/`), preferences, update
├── platform/                      native window chrome, AF_UNIX single-instance IPC, macOS URLs, OS visual preferences, AccessKit bridge
├── net/                           HTTP transport & update-download helpers (`http.rs`, `mod.rs`); root calls `gmark_updater::transport` directly (no `update_v2` alias)
├── update_agent/                  standalone update feedback window & AccessKit bridge
├── lib.rs                         crate facade (`#![recursion_limit = "256"]`, direct re-exports to `gmark-session` and `gmark-ui`)
├── main.rs                        Velopack bootstrap + `gmark::run()`
└── bin/                           `gmark-update-helper` & `gmark-update-agent`
```

## Workspace dependency graph & enforced boundaries

Verified direct internal workspace dependencies (`Cargo.toml` manifests):

```text
gmark (composition root)
  -> gmark-plugin-{markdown,source,structured,media,pdf,typst,settings}
  -> gmark-workbench, gmark-plugin-sdk, gmark-ui, gmark-session
  -> gmark-config, gmark-document, gmark-paged-document, gmark-export,
     gmark-file-platform, gmark-markdown, gmark-source-tools,
     gmark-updater (features = ["transport"])

gmark-plugin-markdown   -> gmark-plugin-source, gmark-plugin-sdk, gmark-ui, gmark-session, gmark-config, gmark-document, gmark-paged-document, gmark-markdown (mermaid), gmark-math-edit, gmark-source-tools
gmark-plugin-source     -> gmark-plugin-sdk, gmark-ui, gmark-session, gmark-config, gmark-document, gmark-paged-document, gmark-source-tools
gmark-plugin-structured -> gmark-plugin-source, gmark-plugin-sdk, gmark-ui, gmark-session, gmark-config, gmark-document, gmark-paged-document
gmark-plugin-media      -> gmark-plugin-source, gmark-plugin-sdk, gmark-ui, gmark-session, gmark-config, gmark-document, gmark-paged-document
gmark-plugin-pdf        -> gmark-plugin-sdk, gmark-ui, gmark-session, gmark-config, gmark-document
gmark-plugin-typst      -> gmark-plugin-source, gmark-plugin-sdk, gmark-ui, gmark-session, gmark-config, gmark-document, gmark-typst
gmark-plugin-settings   -> gmark-plugin-sdk, gmark-ui, gmark-session, gmark-config, gmark-document, gmark-i18n
gmark-workbench         -> gmark-plugin-sdk, gmark-ui, gmark-session, gmark-config, gmark-document, gmark-file-platform, gmark-i18n, gmark-source-tools
gmark-plugin-sdk        -> gmark-ui, gmark-session, gmark-config, gmark-document, gmark-source-tools
gmark-ui                -> gmark-config, gmark-file-platform, gmark-i18n, gmark-source-tools (NO gmark-session, gmark-paged-document, gmark-export)
gmark-session           -> gmark-config, gmark-document, gmark-paged-document
gmark-config            -> gmark-document
gmark-paged-document    -> gmark-document, gmark-file-platform
gmark-export            -> gmark-config, gmark-markdown (mermaid), gmark-typst
gmark-typst             -> gmark-markdown
gmark-fuzz-support      -> gmark-document, gmark-markdown
gmark-updater           -> (optional) gmark-config (only under `transport` feature)
gmark-document          -> (zero internal workspace deps)
gmark-i18n              -> (zero internal workspace deps)
gmark-markdown          -> (zero internal workspace deps)
gmark-math-edit         -> (zero internal workspace deps)
gmark-source-tools      -> (zero internal workspace deps)
gmark-file-platform     -> (zero internal workspace deps)
xtask                   -> (zero internal workspace deps)
```

Directional boundaries matching Wave 1–3:

- **Pure domain & engine crates (10 crates + `gmark-fuzz-support`)**: `gmark-config`, `gmark-document`, `gmark-paged-document`, `gmark-export`, `gmark-i18n`, `gmark-markdown`, `gmark-math-edit`, `gmark-source-tools`, `gmark-typst`, `gmark-updater`, and `gmark-fuzz-support` must not depend on GPUI (`gpui`, `gpui-pre*` except pure-data `gpui_sum_tree` in `gmark-paged-document`), `gpui-kit*`, `gpui-component*`, `gpui-base`, AccessKit, window-platform crates/APIs, `std::os::windows::process`, `gmark`, or any higher-layer crate. `gmark-export` depends only on `gmark-config`, `gmark-markdown`, and `gmark-typst`. `gmark-markdown` has zero internal workspace dependencies.
- **Audited FFI (`gmark-file-platform`)**: must declare `unsafe_code = "deny"`, allow only `windows-sys` and `rustix`, and never reference UI/platform or workspace crates. Consumed by `gmark`, `gmark-paged-document`, `gmark-ui`, and `gmark-workbench`.
- **Session layer (`gmark-session`)**: must remain strictly UI/platform-free — no GPUI, AccessKit, window-platform crates, or higher layers (`gmark-ui`, `gmark-plugin-sdk`, `gmark-workbench`, `gmark-plugin-*`, `gmark`).
- **Layer 3 (`gmark-ui`)**: must not depend on `gmark-session`, `gmark-paged-document`, `gmark-export`, `gmark-plugin-sdk`, `gmark-workbench`, `gmark-plugin-*`, or `gmark`.
- **Layer 3.5 (`gmark-plugin-sdk`)**: must not depend on `gmark-workbench`, `gmark-plugin-*`, or `gmark`. Owns `OpenPolicyGlobal`.
- **Layer 4 (`gmark-workbench`)**: must not depend on `gmark-plugin-*` or `gmark` (allowed to depend on `gmark-plugin-sdk`).
- **Layer 5 (`gmark-plugin-*`, excluding `gmark-plugin-sdk`)**: must not depend on `gmark` or `gmark-workbench` (both normal `Cargo.toml` dependencies and production `src/` references to `gmark_workbench::` are forbidden). Sibling plugin edges are forbidden except `gmark-plugin-{markdown,structured,media,typst} -> gmark-plugin-source`. `gmark-plugin-markdown` carries zero `gmark-export`, `gmark-typst`, `reqwest`, or `ed25519-dalek` dependencies.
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

Root `Cargo.toml` defines seven named `[features]` plus `default`; opt-in
sub-crate features live directly on their owning crates (`gmark-infrastructure/*`
forwarding has been removed):

| Feature | Crate | Purpose & forwarding |
| --- | --- | --- |
| `updater-e2e` | `gmark` | Enables updater E2E test hooks (`gmark-updater/updater-e2e`). Not in `default`. |
| `code-highlight-core` | `gmark` | Core tree-sitter + highlight engine forwarded to `gmark-plugin-{markdown,media,source,structured}`, `gmark-source-tools`, and `gmark-ui`. |
| `code-highlight-official` | `gmark` | Enables `code-highlight-core` + 16 official grammars across highlight-aware crates. |
| `code-highlight-config` | `gmark` | Enables `code-highlight-core` + YAML/TOML grammars across highlight-aware crates. |
| `code-highlight-extra` | `gmark` | Enables `code-highlight-core` + extra grammars across highlight-aware crates. |
| `html-native` | `gmark` | Enables native HTML forwarding to `gmark-export`, `gmark-markdown`, and `gmark-plugin-markdown` (+ `native-html-render`). |
| `native-html-render` | `gmark` | Switches GPUI Markdown HTML blocks from raw-source fallback to native GPUI projection (`gmark-plugin-markdown/native-html-render`). |
| `mermaid` | `gmark-markdown` | Optional Mermaid renderer (`dep:anyhow`, `dep:mermaid-rs-renderer`), enabled by `gmark-export` and `gmark-plugin-markdown`. Not in `gmark-markdown` default features. |
| `spellcheck-harper` | `gmark-plugin-markdown` | Optional opt-in Harper backend (`dep:harper-core`); default builds use the zero-ML curated dictionary. |
| `transport` | `gmark-updater` | Optional HTTP transfer module (`dep:gmark-config`, `dep:reqwest`), enabled by root `gmark`. Keeps `gmark-updater` core/default builds zero-`reqwest`. |

Every crate depending on a feature-gated workspace crate declares
`default-features = false` and forwards features explicitly (except
`gmark-fuzz-support`, which keeps full Markdown/HTML parsing enabled for fuzzing).
`gmark-export` keeps only `default = ["html-native"]` and
`html-native = ["gmark-markdown/html-native"]`; former no-op `code-highlight-*`
compatibility features have been removed from both `gmark-export` and root
`Cargo.toml` forwarding.

## Quality contract & zero legacy raw-color allowlist

`cargo run -p xtask -- quality` enforces all five repository gates:

| Gate | Enforced rule |
| --- | --- |
| `source-size` | Manually maintained Rust files warn above 800 lines and fail above 1,200 lines (`xtask/src/quality.rs`). |
| `architecture` | Enforces pure-domain crates, audited `gmark-file-platform`, target layer + Layer 3.5 `gmark-plugin-sdk` directions, `gmark-export` workspace allowlist, forbids `gmark-ui -> gmark-export`, bans `*_parts` dirs/files under `src/` and `crates/`, enforces root-module boundaries, forbids root plugin view downcasts, forbids implementation `include!`, numbered source filenames, orphan Rust files, and unjustified lint-allow comments. |
| `test-layout` | Production `src/` paths cannot contain test fixtures, inline `mod tests { ... }`, inline `#[cfg(test)]` modules, or `#[test]` bodies. |
| `authors` | Manually maintained files must retain `@author kongweiguang` within the first 10 lines. |
| `ui-colors` | Runtime UI code under `src/`, `crates/gmark-ui/src/**`, `crates/gmark-workbench/src/**`, and `crates/gmark-plugin-*/src/**` must use semantic `ThemeColors` / `WorkbenchThemeTokens::material` tokens (excluding `theme/**` definitions and `*/evidence.rs`). |

## Verification matrix

| Check | Evidence it protects |
| --- | --- |
| `git diff --check` | Patch and whitespace integrity. |
| `cargo fmt --all -- --check` | Formatting consistency across all 25 workspace members. |
| `cargo run -p xtask -- quality` | Real-worktree `source-size`, `architecture`, `test-layout`, `authors`, and `ui-colors` gates (exit 0). |
| `cargo test -p xtask --locked` | Positive and negative fixtures for all five quality/architecture gates. |
| `cargo tree -p gmark-ui` | Confirms zero `gmark-session`, `gmark-paged-document`, `gmark-export`, `chromiumoxide`, `tokio`, `typst`, or `wasmi` edges in `gmark-ui` (only `typst-syntax` arrives via `gmark-source-tools`). |
| `cargo tree -p gmark-updater` | Confirms zero `reqwest` edges in `gmark-updater` default/core builds (enabled only by `--features transport`). |
| `cargo tree -p gmark-markdown` | Confirms zero internal workspace dependencies in `gmark-markdown`. |
| `cargo check -p gmark --locked --no-default-features` | Minimal feature-free build without transitive feature leakage. |
| `cargo check -p gmark --locked --no-default-features --features code-highlight-core,html-native` | Minimal highlight + native HTML subset forwarding. |
| `cargo check --workspace --all-targets --all-features --locked` | Full workspace compilation (libs, 3 bins, 23 crate integration test files, 20 benches) with lockfile unchanged. |
| `cargo clippy --workspace --all-targets --all-features --locked -- -D warnings` | Zero compiler or Clippy warnings across all targets. |
| `cargo test --workspace --all-features --locked -j 2 -- --test-threads=2` | Full workspace unit and consolidated integration test suites (matching `.github/workflows/quality.yml`). |
