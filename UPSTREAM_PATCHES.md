<!-- @author kongweiguang -->

# Vendored upstream patches

## `gpui-pre` 0.3.14

- Upstream source revision: <https://github.com/zed-industries/zed/tree/f126950f9d3b62666f97437ae5d4ccac2272c4db/crates/gpui> (recorded in `vendor/gpui-pre/Cargo.toml` `[package.metadata.gpui-pre]`).
- Crate: `gpui-pre` 0.3.14, Apache-2.0; upstream license files are kept in `vendor/gpui-pre/`.
- Local changes are strictly limited to three GMark requirements not yet present in upstream `gpui-pre 0.3.14`:
  1. **Windows IME composition terminal protocol** (`src/input.rs`, `src/platform.rs`, `src/window.rs`):
     - Adds `CompositionEnd::{Committed, Cancelled}` and default lifecycle hooks `composition_started`, `composition_ended`, and `composition_finish_failed` on `EntityInputHandler`, `ElementInputHandler`, `InputHandler`, and `PlatformInputHandler`.
     - Adds `PlatformInputHandler::replace_text_in_range_delivered` (returning whether the target window was still alive) while leaving `replace_text_in_range` unchanged for non-Windows platform crates.
     - Adds `PlatformWindow::finish_ime_composition` (default `Ok(false)`) and `Window::finish_ime_composition`.
  2. **Zero-relayout recoloring & fractional long-line glyph precision** (`src/text_system/line.rs`, `src/text_system/line_tests.rs`):
     - Derives `Clone` on `WrappedLine` and adds `WrappedLine::with_decoration_runs` so syntax highlighting updates decoration runs without invalidating shaped layout or wrap boundaries.
     - Projects glyph and background x-coordinates directly from each visual line origin (`visual_line_origin_x + (glyph.position.x - visual_line_start_x)`) so horizontally scrolled long lines do not drift from shaped caret positions.
  3. **Minimal Linux font environment fallback** (`src/text_system.rs`):
     - Adds `Liberation Sans` to `TextSystem::fallback_font_stack` and falls back to scanning `platform_text_system.all_font_names()` in `resolve_font_uncached` before panicking on minimal Linux desktops.
- Regression command: `cargo test --locked -p gpui-pre --test line_precision`.

## `gpui-pre-windows` 0.3.14

- Upstream source revision: <https://github.com/zed-industries/zed/tree/f126950f9d3b62666f97437ae5d4ccac2272c4db/crates/gpui_windows> (recorded in `vendor/gpui-pre-windows/Cargo.toml` `[package.metadata.gpui-pre]`).
- Crate: `gpui-pre-windows` 0.3.14, Apache-2.0; upstream license files are kept in `vendor/gpui-pre-windows/`.
- Local changes implement the Windows side of GMark's IME composition lifecycle protocol (`src/ime_composition.rs`, `src/gpui_windows.rs`, `src/window.rs`, `src/events.rs`):
  - Pins the `PlatformInputHandler` captured at `WM_IME_STARTCOMPOSITION` inside `WindowsImeComposition`, routing composition updates, caret queries, and terminal `CompositionEnd::{Committed, Cancelled}` notifications exclusively to the pinned owner.
  - Handles `WM_GPUI_FINISH_IME_COMPOSITION` asynchronously via `PostMessageW` + `ImmNotifyIME(..., CPS_COMPLETE, 0)` so shortcut-triggered completion never re-enters an active GPUI update, reporting IMM rejection through `composition_finish_failed`.
  - Tracks provisional `CS_INSERTCHAR` preedit with UTF-16 surrogate buffering, suppresses duplicate trailing `WM_CHAR`/`WM_IME_CHAR` units emitted after `GCS_RESULTSTR`, and keeps unmodified keydowns routed to the native IME while letting modifier shortcuts pass through.
- Regression command: `cargo test --locked -p gpui-pre-windows --lib ime_`.
