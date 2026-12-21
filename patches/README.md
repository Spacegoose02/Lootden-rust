# Patched upstream crates

Copies of crates.io crates with a small LootDen fix, wired in by `[patch.crates-io]` in the
workspace `Cargo.toml`. Each is the published source with only the change listed here; drop the
copy once the desktop moves to an upstream version that has the fix.

## wgpu_context 0.1.2 (used by anyrender_vello / dioxus-native 0.7)

`SurfaceRenderer::maybe_blit_and_present` called `get_current_texture().expect(..)`. On Windows
the surface turns `Outdated` when the window is minimised (0x0) or when a resize races a frame
(seen when a window is made topmost and resized in one call), so **minimising the desktop app
crashed it** ("failed to get surface texture: Outdated"). The patch skips that frame on
`Outdated`/`Timeout`, reconfigures on `Lost`, and still panics on other errors. Found on
Underwood-51, 2026-12-19. Newer wgpu_context versions (0.11) go with a newer dioxus-native.

## dioxus-native-dom 0.7.10 (dioxus-native 0.7's mutation writer)

`MutationWriter::assign_node_id` drops the node an `ElementId` used to map to when that node
has no parent. The mapping can be stale: Blitz reuses the slab ids of dropped nodes, so the
old id may by then belong to a template root created in the same mutation batch, which has no
parent yet either. Dropping it crashed the app with "invalid key" in `node_at_path` the first
time a game page was opened straight from Home (found on Underwood-51, 2026-12-20). The patch
leaves nodes that are on the writer's stack alone. Drop it when moving to dioxus-native 0.8.

## blitz-shell 0.2.3

`AccessibilityState::update_tree` passed Blitz's focused node to accesskit even when that node
is no longer in the tree, and accesskit panics on that ("Focused id ... is not in the node
list"). It only happens while something reads the window's accessibility tree (a screen reader,
UI Automation tools), and then the app crashed right after a click. The patch points the focus
at the window when the focused node isn't in the update.

## anyrender_vello 0.6.2

Unchanged apart from a timing line written to the `LOOTDEN_TIMING` file (when that variable is
set) for surface and vello renderer creation, used to profile the desktop app's start. Drop it
whenever it gets in the way.

## wgpu_context: Vulkan first on Windows (LootDen, 2026-12-20)

In addition to the `Outdated` fix above: on Windows the wgpu instance is created with Vulkan
alone when a Vulkan adapter exists (else every backend, as before; `WGPU_BACKEND` still wins).
With every backend on, wgpu also brought up DX12 and GL before choosing Vulkan: the first
frame came at ~1.15 s instead of ~0.72 s on Underwood-51. DX12 is worse still for vello: its
shaders took ~4.4 s to compile there.

## blitz-dom 0.2.4

Two changes, both about the desktop app redrawing while nothing changes (it sat at ~70% of a
CPU core on an idle page on Underwood-51, on `main` too):

- `BaseDocument::is_animating` no longer counts a `<canvas>` as an animation. Upstream redraws
  every frame while any canvas is in the page; LootDen's only canvas is the window-width probe
  (lootden-desktop `WindowWidth`), which only needs drawing when the page is drawn anyway.
- The style flush also drops the CSS animations of elements that have left the document.
  Upstream kept them, so once a loading skeleton's shine had run, `has_active_animations`
  stayed on after the page loaded and the app redrew at the screen's refresh rate for good.

With both (and the Featured banner's scan line turned off in native.css) an idle page uses
~0 ms of CPU over 5 s.

## Controller focus (dioxus-native-dom `spatial.rs`, blitz-dom `mutator.rs`), 2026-12-21

- **dioxus-native-dom**: a new `spatial` module. The app queues `SpatialCmd::Move(dir)`,
  `Activate` or `Reset` (`dioxus_native::spatial::request`); `DioxusDocument::poll` carries them
  out: focus moves to the nearest focusable element that way (by layout position, in-line
  elements first), the window scrolls it into view under the top bar, and Activate sends the
  focused element a click. Components can't see element positions, so this can't live in the app.
- **blitz-dom**: `set_attribute` / `clear_attribute` work out `is_focussable` again when `href`,
  `tabindex` or `disabled` change. It was only worked out when an element was created, and
  dioxus-native creates elements before setting attributes, so links and `tabindex` elements
  never took focus (the Phase 0 keyboard workaround's cause).
