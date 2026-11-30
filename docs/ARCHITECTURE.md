<!-- @author kongweiguang -->

# GMark architecture

This document is the architecture contract for the workspace. It records the
implemented ownership boundaries, the target five-layer clean architecture
contract, feature-forwarding rules, and the gates enforced by `xtask`. Changes
that cross a boundary must update code, tests, and this contract together.

## Current workspace directory layout

The workspace consists of the root `gmark` application package, 14 pure-domain
crates under `crates/`, and the `xtask` quality-gate runner.

| Crate | Directory | Responsibility boundary |
| --- | --- | --- |
| `gmark-config` | `crates/gmark-config/src/` | Configuration directories (`AppDirs`), preferences, recent files, and workspace-session v1–v10 codecs. |
| `gmark-document-core` | `crates/gmark-document-core/src/` | Format descriptors, storage/view policies, document IDs, and shared document contracts. |
| `gmark-document` | `crates/gmark-document/src/` | Resident Rope-backed document buffer, transactions, undo/redo, and source format helpers. |
| `gmark-document-runtime` | `crates/gmark-document-runtime/src/` | Document lifecycle controller, encoding/recovery orchestration, and resident/paged dispatch. |
| `gmark-export` | `crates/gmark-export/src/` | HTML, PDF, and PNG export pipeline, resources, Chromium integration, math, and export themes. |
| `gmark-fuzz-support` | `crates/gmark-fuzz-support/src/` | Shared deterministic fuzzing harnesses over document, Markdown, and recovery codecs (not linked by `gmark`). |
| `gmark-i18n` | `crates/gmark-i18n/src/` | Locale metadata, catalogs, JSONC packs, built-ins, and translation fallback. |
| `gmark-json-graph` | `crates/gmark-json-graph/src/` | GPUI-independent JSON graph model, layout, and query utilities. |
| `gmark-markdown` | `crates/gmark-markdown/src/` | Markdown blocks, inline content, parsing, serialization, resources, HTML safety IR, tables, and TOC. |
| `gmark-math-edit` | `crates/gmark-math-edit/src/` | GPUI-independent lossless LaTeX structure model, cursor operations, geometry, and opaque fallback. |
| `gmark-paged-document` | `crates/gmark-paged-document/src/` | Disk-backed PieceTree/SumTree paged document, encoding detection, delimited tables, and atomic saves. |
| `gmark-recovery-codec` | `crates/gmark-recovery-codec/src/` | Binary crash-recovery log encoding, CRC verification, replay, and compaction primitives. |
| `gmark-source-tools` | `crates/gmark-source-tools/src/` | Folding, formatting, tree-sitter highlighting, language selection, incremental work, and ranges. |
| `gmark-update-core` | `crates/gmark-update-core/src/` | Update envelopes, manifests, Ed25519 verification, rollout policy, protocol, staging, and update errors. |

Shared third-party dependency versions and default feature sets are centralized
in root `[workspace.dependencies]`; member manifests inherit them via
`.workspace = true` to prevent version or feature drift.

The root package remains at `src/`. It is currently the composition boundary
for the application shell, GPUI, accessibility, window/platform integration,
editor, document host, and app-level adapters. Domain crates expose reusable
functionality to that shell; they never import the shell back.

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

The cutover is intentionally one-way: current code does not inspect, migrate,
delete, or fall back to old state/cache locations. The only cross-root read is
the launch-scoped updater V2 acknowledgement described in the update protocol;
it authorizes one explicit transaction plan and capability, not an old-root
scan. Render caches may fall back to a process-owned temporary cache,
large-document indexes fall back to uncached computation, and updater
transactions never use a temporary fallback root.

## Markdown HTML boundary

`crates/gmark-markdown/src/html.rs` owns the HTML safety boundary. It parses
fragments with html5ever, sanitizes through Ammonia, and exposes a compact
`Send + Sync` render IR (`HtmlRenderTree`). The GPUI editor and HTML/PDF export
consume that same policy; neither layer maintains a second HTML tag or URL
allowlist. `native-html-render` enables the native GPUI projection, while
disabling it preserves the raw-source fallback for release rollback.

HTML images share the editor HTTP transport limits: HTTP(S)-only URLs without
credentials, no ambient request credentials, bounded redirect and timeout
policy, an incremental 20 MiB response cap, and six concurrent requests.

## Root package composition layout

The main package is currently organized around these modules:

```text
src/
├── app/            bootstrap, config glue, menus, preferences, diagnostics, update coordination
├── platform/       windows, single-instance handling, URLs, visual preferences, accessibility
├── ui/             actions, controls, localization Global, theme tokens, motion, text editing
├── adapters/       document, resource, recovery, and export IO
├── document_host/  GPUI host for resident, paged, and structured documents
├── editor/
│   ├── block/      block entities, editing commands, input, and projection runtime
│   ├── document/   Markdown value adapters and document-specific views
│   ├── commands/   editor command routing
│   ├── input/      keyboard, pointer, and text input state
│   ├── panes/      multi-pane layout tree and per-pane state
│   ├── workspace/  files, outline, search, and workspace navigation
│   ├── render/     editor rendering, LaTeX, and Mermaid
│   └── services/   auto-save, file watching, and spelling coordination
├── components/     lower-level shared registry consumed by Editor and DocumentHost
├── net/            HTTP transport and update-download adapter
├── source_tools/   shell adapter around the pure source-tools domain
├── update_agent/   update-agent accessibility and helper coordination
├── spellcheck.rs   local-only spelling service
├── lib.rs
├── main.rs
└── bin/
```

`components` is not an orchestration layer. It mounts the shared Block,
Markdown UI-adapter, LaTeX, and Mermaid sources once so `editor` and
`document_host` consume identical GPUI entity types without depending on each
other. Application actions and controls themselves are owned by `ui`.

Rendered Markdown search and rich clipboard use the source-ranged
`VisibleTextProjection` from `gmark-markdown`; a visible segment is replaceable
only when its bytes map one-to-one to a continuous source range. The root
application registers process-local shared `MarkdownViewStateManager` and
bounded `RenderAssetManager` globals; editor windows keep handles to those
stores and scope their asset keys per editor/document generation. Fold/column
state is never serialized into Markdown, and asynchronous asset completions
are accepted only for their current generation. The AccessKit bridge exposes
the active Source/Live/Preview/Split projection in both its document label and
mode node, and folds or view changes advance the accessibility revision so
assistive technology does not retain a stale source-only announcement.

## Current workspace dependency edges

Cargo metadata currently establishes these workspace-crate edges:

```text
gmark
  -> gmark-config, gmark-i18n, gmark-markdown, gmark-source-tools
  -> gmark-math-edit, gmark-export, gmark-update-core
  -> gmark-document-core, gmark-document, gmark-document-runtime
  -> gmark-json-graph, gmark-paged-document, gmark-recovery-codec

gmark-config           -> gmark-document-core
gmark-document         -> gmark-document-core
gmark-document-runtime -> gmark-document-core, gmark-document, gmark-paged-document, gmark-recovery-codec
gmark-export           -> gmark-markdown, gmark-source-tools
gmark-fuzz-support     -> gmark-document, gmark-markdown, gmark-recovery-codec
gmark-json-graph       -> gmark-document-core
gmark-paged-document   -> gmark-document-core, gmark-recovery-codec
```

`gmark-document-core`, `gmark-i18n`, `gmark-markdown`, `gmark-math-edit`,
`gmark-recovery-codec`, `gmark-source-tools`, and `gmark-update-core` have no
direct workspace-crate dependencies. `xtask` has no workspace-crate
dependencies. External library dependencies are omitted from the diagram.

## Target five-layer clean architecture contract

As `src/` is incrementally decomposed into workspace crates, `xtask architecture`
already enforces unidirectional dependency rules across all five target layers
as soon as each crate is added to the workspace:

```text
Layer 5: Document plugins   (gmark-plugin-*)
   ↓     (sibling plugins isolated; only gmark-plugin-structured -> gmark-plugin-source allowed)
Layer 4: Workbench shell    (gmark-workbench)
   ↓
Layer 3: UI foundation      (gmark-ui)
   ↓
Layer 2: Application / Infra (gmark-application, gmark-infrastructure)   [UI/platform-free]
   ↓
Layer 1: Pure domain crates (14 crates under crates/)                    [UI/platform-free]

Composition root: gmark (src/) wires platform bridges, layers 1–5, and binaries.
```

The enforced directional boundaries are:

- **Layer 1 (all 14 pure-domain crates)**: must not depend on GPUI, AccessKit,
  window-platform crates/APIs, `std::os::windows::process`, `gmark`, or any
  higher-layer crate (`gmark-application`, `gmark-infrastructure`, `gmark-ui`,
  `gmark-workbench`, `gmark-plugin-*`). `gmark-export` may depend on workspace
  crates only through `gmark-markdown` and `gmark-source-tools`.
- **Layer 2 (`gmark-application`, `gmark-infrastructure`)**: must not depend on
  GPUI, AccessKit, window-platform crates/APIs, `gmark-ui`, `gmark-workbench`,
  `gmark-plugin-*`, or `gmark`. `gmark-application` also forbids
  `std::os::windows::process`, while `gmark-infrastructure` may wrap OS process
  spawning for external formatters and updater handoff.
- **Layer 3 (`gmark-ui`)**: reusable GPUI primitives, themes, localization
  globals, controls, text/source primitives, and accessibility DTOs; must not
  depend on `gmark-workbench`, `gmark-plugin-*`, or `gmark`.
- **Layer 4 (`gmark-workbench`)**: workspace, pane tree, tab bar, status bar,
  and document-host chrome; must not depend on `gmark-plugin-*` or `gmark`.
- **Layer 5 (`gmark-plugin-*`)**: format-specific editors and viewers; must not
  depend on `gmark` or sibling `gmark-plugin-*` crates, except the single
  explicitly allowed `gmark-plugin-structured -> gmark-plugin-source` edge.
- **Root `src/` module boundaries**: lower-level root modules (`components`,
  `net`, `ui`, `platform`, `adapters`, `document_host`) must not reach back into
  root `editor` or `app` modules. The gate tokenizes Rust source and resolves
  `crate::`/`super::` root module paths while ignoring comments and strings.

## Cargo features and cross-crate forwarding contract

Root `Cargo.toml` defines seven named `[features]` plus `default`:

| Feature | Purpose & forwarding |
| --- | --- |
| `updater-e2e` | Enables updater E2E test hooks (`gmark-update-core/updater-e2e`). Not in `default`. |
| `code-highlight-core` | Core tree-sitter + highlight engine (`dep:tree-sitter`, `dep:tree-sitter-highlight`, `gmark-export/code-highlight-core`, `gmark-source-tools/code-highlight-core`). |
| `code-highlight-official` | Enables `code-highlight-core` + 16 official tree-sitter grammars, forwarded to `gmark-export` and `gmark-source-tools`. |
| `code-highlight-config` | Enables `code-highlight-core` + YAML/TOML grammars, forwarded to `gmark-export` and `gmark-source-tools`. |
| `code-highlight-extra` | Enables `code-highlight-core` + extra grammars (SQL, Lua, Swift, PowerShell, Containerfile), forwarded to `gmark-export` and `gmark-source-tools`. |
| `html-native` | Enables tree-sitter HTML + `native-html-render`, forwarded to `gmark-export/html-native` and `gmark-markdown/html-native`. |
| `native-html-render` | Switches GPUI Markdown HTML blocks from raw-source fallback to native GPUI projection. |

`default` enables the six non-test features (`code-highlight-core`,
`code-highlight-official`, `code-highlight-config`, `code-highlight-extra`,
`html-native`, `native-html-render`).

Cross-crate forwarding rule:

- Every crate depending on a feature-gated workspace crate (`gmark-export`,
  `gmark-markdown`, `gmark-source-tools`, and any future `gmark-ui` /
  `gmark-plugin-*` crate that wraps them) **must** declare that dependency with
  `default-features = false` and forward each feature explicitly
  (`<crate>/<feature>`).
- Without `default-features = false`, Cargo feature unification silently
  re-enables disabled tree-sitter grammars or native HTML parsing during
  `--no-default-features` or minimal feature builds.
- The sole intentional exception is `gmark-fuzz-support`, which keeps
  `gmark-markdown` default features enabled so fuzz targets cover the full HTML
  and Markdown parser surface.

## Compatibility invariants

The refactor must preserve these observable contracts:

- Configuration and preferences behavior, including workspace-session schemas
  v1–v10 (`CURRENT_REGISTRY_VERSION = 10`, pre-v10 backup path, and safe
  normalization).
- Internationalization catalogs, selectable language metadata, and fallback.
- Markdown model, parsing, serialization, resources, HTML safety IR, table, and
  TOC behavior.
- Source folding, formatting, and highlighting behavior.
- Resident and paged document recovery bytes, replay, source format, and
  compaction behavior.
- Update manifest, signature, rollout, download, helper handshake, and
  application/restart behavior.
- HTML, PDF, and PNG export behavior.

Moving code or tests is allowed only when the public assertions and fixture
bytes that evidence these contracts remain intact.

## Quality contract

`cargo run -p xtask -- quality` enforces all five repository gates:

| Gate | Enforced rule |
| --- | --- |
| `source-size` | Every manually maintained Rust file (`src/`, `crates/`, `tests/`, `benches/`, `examples/`, `fuzz/`, `xtask/`, `build.rs`) warns above 500 lines and fails above 800 lines. Generated sources, `vendor/`, and `target/` are excluded. |
| `architecture` | Cargo-metadata dependency boundaries for all 14 domain crates and all 5 target layers, `gmark-export` workspace allowlist, tokenized root-module boundaries, no implementation `include!`, no numbered source filenames, no unreachable Rust modules, and adjacent lint-allow justification/removal conditions. |
| `test-layout` | Production `src/` paths cannot contain test fixtures, inline `mod tests { ... }`, inline `#[cfg(test)]` modules, or `#[test]` bodies (explicit `#[cfg(test)] mod test_support;` directories are permitted). |
| `authors` | Manually maintained Rust, documentation, scripts, workflows, and manifests must retain `@author kongweiguang` within the first 10 lines. |
| `ui-colors` | Runtime UI code under `src/`, `crates/gmark-ui/src/**`, `crates/gmark-workbench/src/**`, and `crates/gmark-plugin-*/src/**` must consume semantic `ThemeColors.workbench/material` tokens rather than raw `rgba(0x...)`, `hsla(...)`, `gpui::black()`, or `gpui::white()` literals (excluding transparent hit geometry, `theme/**` definitions, `*/evidence.rs`, and the explicit content-render allowlist). |

Lint `allow` attributes require the immediately preceding `//` comment to state
both a reason and a concrete removal condition. The gate intentionally does not
make existing violations pass by widening exceptions.

## Verification matrix

| Check | Evidence it protects |
| --- | --- |
| `cargo test -p xtask --locked` | Positive and negative fixtures for all five quality/architecture gates (including 14 domain crates, 5-layer boundaries, `ui-colors` crate coverage, and updater E2E helpers). |
| `cargo run -p xtask -- quality` | Real-worktree `source-size`, `architecture`, `test-layout`, `authors`, and `ui-colors` gates. Must be green before integration. |
| `cargo check --workspace --all-features --locked` | Full workspace compilation with all features enabled and lockfile unchanged. |
| `cargo check -p gmark --locked --no-default-features` | Clean minimal build without default highlight/HTML features leaking through transitive crates. |
| `cargo check -p gmark --locked --no-default-features --features code-highlight-core,html-native` | Minimal highlight + native HTML feature subset forwarding across `gmark`, `gmark-export`, `gmark-markdown`, and `gmark-source-tools`. |
| `cargo fmt --all -- --check` | Formatting consistency across the workspace. |
| `git diff --check` | Whitespace and patch integrity. |
