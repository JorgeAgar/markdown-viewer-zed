# Vendored GPUI 0.2.2 — mdview changes

This is `gpui` 0.2.2 from crates.io (Apache-2.0, © Zed Industries). mdview
uses it through `[patch.crates-io]` in the top-level `Cargo.toml`. The full
diff against upstream is in `patches/gpui-0.2.2-startup.patch`. Every change is
marked in the code with a `// mdview:` comment.

## 1. Don't build the render pipelines twice

`platform/linux/wayland/window.rs`, `platform.rs`, `window.rs`,
`platform/mac/window.rs`

Upstream always creates the Wayland renderer with `transparent: true`. While
the window is being set up, `request_decorations` / `set_background_appearance`
call `update_window`. For an opaque window with server-side decorations, that
switches the surface to opaque, and `BladeRenderer::update_transparency` throws
every pipeline away and compiles them all again.

`WindowParams` now carries `window_decorations` and `window_background`, so the
renderer starts with the transparency it will end up with.

## 2. Compile the pipelines in parallel

`platform/blade/blade_renderer.rs`

`BladePipelines::new` builds its 8 render pipelines on scoped threads.
Pipeline creation in Vulkan is thread-safe, and it's the most expensive part of
opening a window when the shader cache is cold (and every time on software
rasterizers).

## 3. Overlap Vulkan init with font loading

`platform/linux/wayland/client.rs`, `platform/linux/x11/client.rs`

`BladeContext::new()` (Vulkan instance and device) runs on its own thread from
the start of client construction. Meanwhile the main thread connects to the
display and builds the font database (`cosmic_text::FontSystem::new()` scans
every system font). The two are joined where the context used to be created.

## 4. Build fix: typed float literals

`taffy.rs`

`to_grid_repeat` passed `0.0` and `1.0` where the type is only inferred
through `From<f32>`. rustc warns that this fallback to `f32` is being
phased out and will become a hard error
([#154024](https://github.com/rust-lang/rust/issues/154024)), so the
literals are now `0.0_f32` and `1.0_f32`. No behavior change.

## 5. Initial directory for the open-file dialog

`platform.rs`, `platform/linux/platform.rs`, `platform/mac/platform.rs`,
`platform/windows/platform.rs`

Upstream `PathPromptOptions` has no field for a starting directory, so
`prompt_for_paths` leaves the OS file picker to choose its own default folder
(often `/` or `~` on Linux portals). `PathPromptOptions` now carries
`directory: Option<PathBuf>`, wired to `OpenFileRequest::current_folder` on
Linux, `NSOpenPanel::setDirectoryURL` on macOS, and `IFileOpenDialog::SetFolder`
on Windows (matching `prompt_for_new_path`).

## 6. Hooks for smooth and kinetic scrolling

`platform/linux/wayland/client.rs`, `elements/list.rs`

Wayland leaves kinetic (fling) scrolling to clients, but upstream ignores
`wl_pointer.axis_stop`, so an app can't tell when the fingers left the
touchpad. A finger `axis_stop` on the vertical axis is now sent, after the
frame's other scroll events, as a `ScrollWheelEvent` with a zero `Pixels`
delta and `TouchPhase::Ended`. A horizontal stop is ignored: in a diagonal
swipe it can come while the fingers still scroll vertically.

`List::without_scroll_wheel()` skips the list's own wheel listener, so a view
can animate the scroll itself with `ListState::scroll_by`.
`ListState::measured_before(n)` returns how many of the first `n` items are
measured and their height, so a scrollbar can estimate the rest. No startup
cost: nothing runs until a scroll event or a scrollbar is drawn.

## 7. Test hooks for open dialogs and app activation

`platform/test/platform.rs`, `app/test_context.rs`

Upstream `TestPlatform::prompt_for_paths` panics and `activate` does nothing,
so headless tests can't cover an Open dialog or check that the app comes to
the front. `prompt_for_paths` now queues the prompt with its options, like
`prompt_for_new_path` does; `TestAppContext::pending_paths_prompts` counts the
unanswered ones and `simulate_paths_selection` answers the oldest.
`activate` records its argument, read back with `TestAppContext::activations`.
Test support only: release builds don't compile any of it.

## 8. Clamp a stale offset into the scroll-top item

`elements/list.rs`

`ListState::scroll_to` keeps any `offset_in_item`, and `layout_items` drew the
item at the scroll top shifted up by it, even when the item turned out
shorter than the offset: the item was then above the viewport although it
was still the scroll top. That happens when an offset is restored after a
`reset` (mdview reloading a file whose paragraph at the top got shorter), or
after the item shrank (a width change). When the scroll-top item is measured
and the offset is at or past its end, `layout_items` now starts at the item's
top. `scroll_to_reveal_item` also seeks with `Bias::Right` (matching
`StateInner::scroll`) so exact row boundaries normalize to the next item at
offset 0 instead of the previous item at `offset == height`. Offsets reached by
scrolling are always inside their item, so they're unaffected. Tested in
mdview's `src/viewer/app_tests.rs`
(`list_starts_at_the_top_of_an_item_shorter_than_the_offset`).

## 9. Take an asset out of the cache

`app.rs`

`App::remove_asset` drops a cached asset without returning it, so an image
removed from the cache (to read a changed file again) kept its texture in
the sprite atlas. `App::take_asset` removes it and returns it if it had
finished loading, without starting a load the way `fetch_asset` would, so
the caller can free the texture with `App::drop_image`.

## 10. Drain queued X11 events before sleeping

`platform/linux/x11/client.rs`

Upstream polls only the XCB socket file descriptor with `calloop::Generic`.
Any synchronous XCB round-trip (`.check()` or `.reply()`, such as setting
`WM_NAME` / `_NET_WM_NAME` during the initial pre-loop draw after
`map_window()`) reads waiting X11 events from the socket into `libxcb`'s
userspace queue, leaving the kernel socket empty. When `X11Client::run`
then enters `epoll_wait`, already-queued events (`MapNotify`, `Expose`,
`ConfigureNotify`, `VisibilityNotify`) sit unread and the refresh loop
never starts (issue #12, reliably triggered when opening large files gives
the compositor time to map the window before the initial `set_title`).

`X11EventSource` wraps the XCB fd and implements `calloop::EventSource`
with `NEEDS_EXTRA_LIFECYCLE_EVENTS = true`: `before_sleep` flushes XCB and
polls `poll_for_event()`, waking the loop immediately with a synthetic
event if any event is already buffered in `libxcb` and passing it as the
first event to `process_x11_events_with_initial` so FIFO order is preserved.

## 11. Release the client borrow before running appearance callbacks

`platform/linux/x11/client.rs`, `platform/linux/wayland/client.rs`

The XDG desktop portal `WindowAppearance` handler iterated
`client.0.borrow_mut().windows` while calling `window.set_appearance(...)`.
`set_appearance` invokes the window's appearance callback; any code reached
from there that borrows the platform client (for example `set_cursor_style`
during synchronous drawing under GPUI's `test-support` feature, which
`cargo test` unifies into the binary run by `tests/cli.rs`) panicked with
`RefCell already borrowed`. Both Linux clients now clone the window handles
and drop the client `RefCell` borrow before calling `set_appearance`.

## 12. Lazily load Linux font faces and fix symbol/math fallback families

`platform/linux/text_system.rs`, `Cargo.toml`

Upstream `CosmicTextSystem::load_family` calls `FontSystem::get_font` on every
face in a requested family (for example all 12 weights/styles of Noto Sans and
all 6 of Noto Sans Mono), mmapping and parsing unused font files on the first
frame. `font_id` now matches against `fontdb` metadata first and lazily loads
only the winning face, caching resolved `(family, features, weight, style)`
queries.

In addition, `cosmic-text`'s Unix `PlatformFallback` misspells `"Noto Sans
Symbols 2"` as `"Noto Sans Symbols2"` and omits `"Noto Sans Math"`, causing
characters such as `✓` and `≤` to fall through to a full scan of every system
font and permanently mmap/parse dozens of unrelated fonts in `FontSystem`'s
cache. `CosmicTextSystem::new` installs a `LinuxFallback` wrapper adding
`"Noto Sans Symbols 2"`, `"Noto Sans Math"`, and `"Liberation Sans"` (with
`"Noto Color Emoji"` kept ahead of `"Noto Sans Symbols 2"` and
`"Noto Sans Math"` so color emoji aren't intercepted as monochrome outlines;
reuses `unicode-script`, which is already in `cosmic-text`'s dependency tree).

## 13. Right-size the element arena and drop overflow chunks

`window.rs`, `arena.rs`

`ELEMENT_ARENA` previously allocated a 1 MiB chunk up front and retained every
extra chunk allocated during peak frames forever. It now starts with 64 KiB
chunks (growing on demand) and `Arena::clear` truncates back to the first chunk
at the end of each frame, saving ~960 KiB of resident heap on typical frames.

## 14. Cap Linux background worker threads

`platform/linux/dispatcher.rs`

`LinuxDispatcher::new` spawned one worker thread per logical CPU (12–64 threads
on modern machines). Capping the pool to at most 4 workers reduces thread
stacks, per-thread glibc malloc arenas, and startup thread-creation overhead.

## 15. Lazily allocate Blade path intermediate textures

`platform/blade/blade_renderer.rs`

`BladeRenderer::new` and `update_drawable_size_impl` eagerly allocated full-size
path intermediate and MSAA textures even when a window only draws quads and
sprites. They are now allocated on demand on the first `draw_paths_to_intermediate`
call and freed on resize or destroy.

## 16. Skip loading lavapipe when a hardware Vulkan driver is available

`platform/blade/blade_context.rs`, `platform.rs`, `platform/linux/platform.rs`, `platform/linux/wayland/client.rs`, `platform/linux/x11/client.rs`

During `vkCreateInstance`, the Khronos Vulkan loader `dlopen`s every installed
ICD including Mesa's software renderer (`libvulkan_lvp.so` + `libLLVM.so`,
~19 MiB RSS), even when a hardware GPU is selected. `prefer_hardware_vulkan()`
(called at startup before spawning threads) sets `VK_LOADER_DRIVERS_DISABLE=*lvp*`
when no user Vulkan driver env var (`VK_*`, `MESA_VK_DEVICE_SELECT`,
`ZED_DEVICE_ID`) is set and an accessible `/dev/dri/renderD*` node matches a
non-software Vulkan ICD manifest for its PCI vendor (or a known non-PCI SoC ICD
when no PCI vendor file exists, preventing VMs and `vgem`/`vkms` nodes from
disabling lavapipe). `WaylandClient::new` and `X11Client::new` defer spawning
`LinuxDispatcher`'s worker and timer threads until after
`BladeContext::init_or_fallback` finishes (while still overlapping
`CosmicTextSystem::new` with Vulkan init), and `set_before_vulkan_fallback`
lets callers join any pre-startup threads before `remove_var` clears the
override on hardware-init failure so no other thread is alive. Child processes
spawned by Linux platform helpers (`open_with_system`, `open_uri_internal`,
`reveal_path_internal`, `restart`) strip `VK_LOADER_DRIVERS_DISABLE` so the
override never leaks to external apps.

## 17. Drop the unused AVIF encoder feature from `image`

`Cargo.toml`

Upstream enables `image`'s default features, which include `avif` (`ravif` +
`rav1e`, an AV1 encoder; GPUI only decodes images, and AVIF decoding uses
`avif-native`, which is already off). Disabling `avif` while keeping all image
decoding features drops ~25 unused crates and reduces binary size and build time.

## Measurements

Time from `main()` to the first frame submitted and presented. Medians;
release build, Intel Iris Xe, niri.

| Vulkan driver        | upstream | with these changes |
| -------------------- | -------: | -----------------: |
| Intel (ANV)          |  ~105 ms |             ~89 ms |
| lavapipe (software)  |  ~159 ms |            ~103 ms |

Breakdown with all three changes on ANV:

| Phase                                      | Time      |
| ------------------------------------------ | --------- |
| Font database, overlapped with Vulkan init | ~16 ms    |
| Remaining wait for Vulkan                  | ~5–7 ms   |
| Surface + pipelines                        | ~9–13 ms  |
| First layout (text shaping + glyphs)       | ~20–25 ms |
| First GPU frame acquire + present          | ~25 ms    |
