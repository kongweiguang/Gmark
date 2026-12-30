<!-- @author kongweiguang -->

# Vendored upstream patches

## `gpui` 0.3.0

- Upstream source: crates.io `gpui` `0.3.0` (<https://github.com/zed-industries/gpui>), Apache-2.0; upstream license files are kept in `vendor/gpui/`.
- `[dev-dependencies]` are omitted from `vendor/gpui/Cargo.toml` (matching prior `gpui-pre` packaging) so the excluded package's targeted regression tests run directly against the root workspace lockfile with `--locked`.
- Local changes are strictly limited to eight GMark requirements not yet present in upstream `gpui 0.3.0`:
  1. **Windows IME composition terminal protocol** (`src/input.rs`, `src/platform.rs`, `src/window.rs`):
     - Adds `CompositionEnd::{Committed, Cancelled}` and default lifecycle hooks `composition_started`, `composition_ended`, and `composition_finish_failed` on `EntityInputHandler`, `ElementInputHandler`, `InputHandler`, and `PlatformInputHandler`.
     - Adds `PlatformInputHandler::replace_text_in_range_delivered` (returning whether the target window was still alive) while leaving `replace_text_in_range` unchanged for non-Windows platform crates.
     - Adds `PlatformWindow::finish_ime_composition` (default `Ok(false)`) and `Window::finish_ime_composition`, plus frame-coalesced `character_coordinates_dirty` / `flush_character_coordinates` in `Window::invalidate_character_coordinates`.
  2. **Zero-relayout recoloring & wrapped tail alignment** (`src/text_system/line.rs`, `src/text_system/line_tests.rs`):
     - Upstream `gpui 0.3.0` absorbed per-glyph `anchor_x` projection for long-line fractional precision; our remaining `line.rs` patch derives `Clone` on `WrappedLine`, adds `WrappedLine::with_decoration_runs` so syntax highlighting updates decoration runs without invalidating shaped layout or wrap boundaries, and computes `last_line_end_x` from `anchor_x + (layout.width - anchor_position)` so wrapped center/right-aligned tail underlines and backgrounds align with the final visual line.
  3. **Font fallback API & minimal Linux font environment fallback** (`src/styled.rs`, `src/text_system.rs`):
     - Adds `Styled::font_fallbacks` so elements can configure per-element fallback chains alongside `font_family` and `font_features`.
     - Adds `TextSystem::has_font_family` to cache direct platform resolution checks (returning `false` for `CachedFont::Missing` and `CachedFont::Fallback` entries).
     - Promotes user-configured `font.fallbacks[0]` ahead of `TextSystem::fallback_font_stack` in `resolve_font_uncached` while preserving the remaining `font.fallbacks[1..]` chain.
     - Adds `Liberation Sans` to `TextSystem::fallback_font_stack` and falls back to scanning `platform_text_system.all_font_names()` in `resolve_font_uncached` before panicking on minimal Linux desktops. Both paths retain the requested weight, style, features and user fallback list when changing family.
  4. **Trackpad pinch hit-testing after keyboard modality** (`src/elements/div.rs`):
     - Uses `hitbox.should_handle_scroll(window)` in `Interactivity::on_pinch` (matching `on_scroll`) so trackpad pinch gestures are not silently dropped while `last_input_modality == InputModality::Keyboard` (e.g. pinching immediately after opening/navigating with shortcuts without moving the cursor), while still respecting `HitboxBehavior::BlockMouse` (`.occlude()`).
  5. **Padded viewport geometry & offscreen focus isolation** (`src/elements/list.rs`):
     - Normalizes end-anchored layouts (`!preserve_anchor`) in `StateInner::layout_items` and end-sentinel offsets in `ListState::scroll_to` so `scroll_to_end()`, `ListAlignment::Bottom`, `is_scrolled_to_end()`, and `scroll_px_offset_for_scrollbar()` agree on exact `scroll_max` even when `padding.top + padding.bottom >= viewport_height`.
     - Backfills visible items before `scroll_top.item_ix` when `padding.top` shifts rows downward, uses `bounds_for_item` first in `item_is_above_viewport`/`item_is_below_viewport`, accounts for vertical padding in `scroll_to_reveal_item`, `visible_range`, and `prepaint_items` autoscroll-down (`(height - padding.top).max(0)` on short viewports), and renders visible rows whenever `bounds.size.height > 0`.
     - Pre-paints and paints offscreen focused items outside the viewport under a zero-area `ContentMask` so focus/keyboard/IME remain active without painting into bottom padding, intercepting pointer hits, or breaking vertical bound monotonicity.
     - Captures `style.text_style().cloned()` on `ListPrepaintState` and re-pushes it via `window.with_text_style` around both `List::prepaint`'s `prepaint_items` loop and `List::paint`'s visible/offscreen item painting so list children inherit `font_family`/`font_fallbacks` across all three phases.
  6. **Bottom-padding non-culling & measurement text-style propagation for uniform lists** (`src/elements/uniform_list.rs`):
     - Computes `last_visible_element_ix` from `(bounds.size.height - padding.top).max(0)` instead of `padded_bounds.size.height` so `padding.bottom` only adds EOF scroll clearance without culling visible rows mid-file, and explicitly clamps `first_visible_element_ix` at `0.0`.
     - Pushes the computed `style.text_style()` via `window.with_text_style` around `measure_item` in both `UniformList::request_layout` (computed before `interactivity.request_layout` when `item_count > 0`) and `UniformList::prepaint` so measurement probes inherit `font_family`/`font_fallbacks`.
  7. **Single-owner custom window accessibility** (`src/platform.rs`, `src/app.rs`, `src/window.rs`, `src/window/a11y.rs`):
     - Adds `WindowAccessibility::{Default, Disabled, Custom(A11yCallbacks)}` so a caller can own semantic tree generation while GPUI exclusively owns the native adapter lifecycle.
     - Adds `App::open_window_with_accessibility` and `Window::update_custom_a11y_tree`; custom mode suppresses GPUI's competing element-tree publisher and callback tasks.
     - Wires `a11y_update_window_bounds()` on initialization, `bounds_changed`, and `set_client_inset`, gated by `!is_force_disabled()` so disabled windows never touch platform accessibility.
  8. **Deferred draw `text_style_stack` restoration during paint** (`src/window.rs`):
     - Mirrors `Window::prepaint_deferred_draws` in `Window::paint_deferred_draws` by cloning `deferred_draw.text_style_stack` before painting each deferred element and clearing `self.text_style_stack` after the loop so popovers, overlays, and other deferred subtrees keep their parent `font_family`/`font_fallbacks` during paint.
- Regression command: `cargo test --locked -p gpui --test line_precision`.
- Custom accessibility regression: `cargo test --locked -p gpui --test custom_a11y`.
- Font fallback regression: `cargo test --locked -p gpui --test font_fallback`.

## `gpui_renderer_wgpu` 0.3.0

- Upstream source: crates.io `gpui_renderer_wgpu` `0.3.0` (<https://github.com/zed-industries/gpui>), Apache-2.0; upstream license files are retained in `vendor/gpui_renderer_wgpu/`.
- The local text system preserves requested italic when the chosen face is upright: synthetic font IDs isolate glyph caches, cosmic-text's per-glyph fallback flags decide which faces need synthesis, and Swash applies cosmic-text's 14-degree slant to both raster bounds and rendering. Real italic and color/emoji (`has_color_glyphs`) glyphs remain unslanted by this patch. The physical face remains the source of reported font properties.
- The upstream crate's external font test assets are supplied as standalone fixtures (`tests/fixtures/`). `IBMPlexSans-Regular.ttf` and its license come from Zed (`f126950f9d3b62666f97437ae5d4ccac2272c4db`, SHA-256 `975dcda37d80f038dcd143c22e33ca2d97a0cc5a929aace1c749153b0fe1afa5`). `FiraMono-Medium.ttf`, `InterVariable-Italic.ttf`, and `NotoSansHebrew.ttf` and their accompanying licenses come from `cosmic-text` 0.19.0; `KaTeX_Main-Regular.ttf`, `OFL.txt`, and `FONT_NOTICE.txt` come from `ratex-katex-fonts` 0.1.13. All five fonts are distributed under their included SIL Open Font License terms.
- On Linux, run the vendored package's standalone tests with its `Cargo.toml` and an explicit `[patch.crates-io]` pointing `gpui` to `vendor/gpui`; the excluded package's dev-dependencies are resolved in the standalone test lock, not the root lock. The targeted integration test is `synthetic_italic`; the upstream library tests need `--features font-kit,test-support --lib`.

## `gpui_platform_windows` 0.3.0

- Upstream source: crates.io `gpui_platform_windows` `0.3.0` (<https://github.com/zed-industries/gpui>), Apache-2.0; upstream license files are kept in `vendor/gpui_platform_windows/`.
- Local changes implement the Windows side of GMark's IME composition lifecycle protocol (`src/ime_composition.rs`, `src/gpui_platform_windows.rs`, `src/window.rs`, `src/events.rs`):
  - Pins the `PlatformInputHandler` captured at `WM_IME_STARTCOMPOSITION` inside `WindowsImeComposition`, routing composition updates, caret queries, and terminal `CompositionEnd::{Committed, Cancelled}` notifications exclusively to the pinned owner.
  - Handles `WM_GPUI_FINISH_IME_COMPOSITION` asynchronously via `PostMessageW` + `ImmNotifyIME(..., CPS_COMPLETE, 0)` so shortcut-triggered completion never re-enters an active GPUI update, reporting IMM rejection through `composition_finish_failed`.
  - Tracks provisional `CS_INSERTCHAR` preedit with UTF-16 surrogate buffering, suppresses duplicate trailing `WM_CHAR`/`WM_IME_CHAR` units emitted after `GCS_RESULTSTR`, and keeps unmodified keydowns routed to the native IME while letting modifier shortcuts pass through.
- Local wheel modifier patch (`src/events.rs`):
  - Merges `MK_CONTROL` and `MK_SHIFT` from `LOWORD(wParam)` in `WM_MOUSEWHEEL`/`WM_MOUSEHWHEEL` into `Modifiers` so non-Precision touchpad drivers and remote desktop sessions synthesizing `Ctrl+wheel` pinch zoom without updating `GetKeyState(VK_CONTROL)` are recognized accurately.
- Accessibility focus parity patch (`src/window.rs`, `src/events.rs`):
  - Adds `A11yFocusState` parity for `WM_SETFOCUS`/`WM_KILLFOCUS` and menu & size-move loops, with `GetFocus()` seeding instead of foreground-window guesswork.
  - Defers contended focus/tree work through `flush_pending_a11y`, tears down adapters with close-time `a11y_closed`, and uses `ModalLoopBits` to reference-count the shared modal-loop timer.
- Font fallback & DirectWrite resolution patch (`src/direct_write.rs`):
  - Adds unified `resolve_matching_fonts_in_collection` covering DirectWrite fast path, cross-locale/case-insensitive family names, and property-based matching (`WIN32_FAMILY_NAME`, `FULL_NAME`, `PREFERRED_FAMILY_NAME`, `FAMILY_NAME`), returning `(fonts, canonical_family_name, matched_exact_face, preferred_index)` via `select_best_face_index` so exact/alias matches pick the closest `(style, weight)` face, keep `intrinsic_weight` when re-matching Win32 weight-suffixed aliases with italic/oblique styles, and keep `family_h` alive across `GetMatchingFonts2`.
  - Stores `layout_stretch` on `FontInfo`, passes it to `CreateTextFormat` and `SetFontStretch`, and tries `preferred_index` first in `make_font_from_font_collection`.
  - Makes `generate_font_fallbacks` search `custom_font_collection` before `system_font_collection`, map `.SystemUIFont`, retry `GetUnicodeRanges` on `ERROR_INSUFFICIENT_BUFFER` (for concurrent DirectWrite shared-factory cache growth), slice unicode ranges to `&unicode_ranges[..count as usize]`, skip individual failing fonts instead of aborting the chain, and only attach a custom fallback object when at least one mapping succeeded.
  - Segments `layout_line_without_separators` into contiguous `fallback_key` runs while preserving upstream `0.3.0` tab-interval and `ShapedGlyphs::translate` handling, uses stored `layout_weight`/`layout_style`/`layout_stretch`, computes `GetLineMetrics` after applying all runs so multi-run lines reflect taller subsequent runs without laying out twice, and dynamically retries `GetLineMetrics` on `ERROR_INSUFFICIENT_BUFFER`.
  - Registers DirectWrite-selected fallback `IDWriteFontFace3` instances directly in `DrawGlyphRun` without round-tripping through family-name lookup, adds index-0 fallback in `get_name`, and clears `font_to_font_id` inside `add_fonts`.
- Regression command: `cargo test --locked -p gpui_platform_windows --lib ime_` and `cargo test --locked -p gpui_platform_windows --lib wheel_modifier_tests`.
- Accessibility focus regression: `cargo test --locked -p gpui_platform_windows --lib a11y_focus`.
- Font fallback regression: `cargo test --locked -p gpui_platform_windows --lib font_fallback_tests`.

## `gpui_platform_macos` 0.3.0

- Upstream source: crates.io `gpui_platform_macos` `0.3.0` (<https://github.com/zed-industries/gpui>), Apache-2.0; upstream license files are kept in `vendor/gpui_platform_macos/`.
- Local changes:
  - Implements direct `GPUIView` accessibility methods backed by plain `accesskit_macos::Adapter`, eliminating `SubclassingAdapter`/`object_setClass` dynamic-class mutation and the Touch Bar KVO crash #23.
  - Makes teardown idempotent and drops adapters outside the window mutex (while preserving `0.3.0`'s `FrameSource::View` invalidation and `quick_look::window_will_close` teardown); adds `NSPanel` superclass dispatch and defers focus/tree updates when AppKit re-enters during contention.
  - Separates main/dock menu action tables with overflow-safe encoding, fixes the build-outside-lock deadlock, corrects `setServicesMenu:` to take `NSMenu*`, and registers the localized Window menu.
  - Adds `tests/kvo_touchbar_a11y.rs` with `harness = false`; regression command: `cargo test --locked -p gpui_platform_macos --test kvo_touchbar_a11y`.

## `accesskit_macos` 0.26.3

- Upstream revision: `0.26.3` (AccessKit `accesskit_macos`, aligned with `gpui_platform_macos 0.3.0`'s `accesskit_macos = "0.26.0"` requirement; recorded in `vendor/accesskit_macos/Cargo.toml`).
- Crate: `accesskit_macos` 0.26.3, MIT OR Apache-2.0; upstream license files are kept in `vendor/accesskit_macos/`.
- Local change: makes `from_ns_point`/`to_ns_rect` non-panicking when `view.window()` is `None`, covering detached-view geometry during teardown and fixing Zed #61825 (tracked upstream in `AccessKit/accesskit#889`).
