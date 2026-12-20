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
