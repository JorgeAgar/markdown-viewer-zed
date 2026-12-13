# The vendored GPUI (`crates/gpui`)

mdview uses its own copy of [GPUI](https://crates.io/crates/gpui) 0.2.2. The
copy lives in `crates/gpui` and replaces the crates.io version through
`[patch.crates-io]` in the root `Cargo.toml`. It's identical to upstream
except for three startup fixes and fourteen small follow-up patches.

- Every change is marked in the code with a `// mdview:` comment.
- `patches/gpui-0.2.2-startup.patch` holds the full diff against upstream.
- `crates/gpui/MDVIEW.md` holds short notes plus the measurements.

## Why vendor it

GPUI is the right base: it's GPU-rendered, fast and battle-tested in Zed. But
the published crate does avoidable work at startup. Keeping our own copy lets
us fix that today. The fixes are small and self-contained, so they could also
be sent upstream to Zed.

## The three fixes

```mermaid
flowchart TB
    subgraph Before["Upstream 0.2.2"]
        direction TB
        a1["connect to Wayland"] --> a2["fonts ~16 ms"] --> a3["Vulkan ~20 ms"]
        a3 --> a4["surface"] --> a5["8 pipelines, one by one (transparent)"]
        a5 --> a6["set opaque → destroy and rebuild all 8 pipelines"]
    end
    subgraph After["mdview"]
        direction TB
        b0["spawn: Vulkan init"] --> b1["connect to Wayland"] --> b2["fonts ~16 ms"]
        b2 --> b3["join Vulkan (~5 ms left)"]
        b3 --> b4["surface"] --> b5["8 pipelines in parallel (already opaque)"]
    end
```

| # | Problem | Fix | Files |
| --- | --- | --- | --- |
| 1 | The Wayland renderer always starts with `transparent: true`. Window setup then switches an opaque, server-decorated window to opaque, and `update_transparency` destroys and rebuilds every pipeline. | `WindowParams` carries `window_decorations` and `window_background`, so the renderer starts with the final transparency. | `platform.rs`, `window.rs`, `platform/linux/wayland/window.rs`, `platform/mac/window.rs` (just `..` in a destructuring pattern) |
| 2 | `BladePipelines::new` compiles 8 pipelines one after another. | `std::thread::scope` with one thread per pipeline. Vulkan pipeline creation is thread-safe. | `platform/blade/blade_renderer.rs` |
| 3 | Vulkan init runs after font loading, on the same thread. | `BladeContext::new` runs on its own thread from the start of `WaylandClient::new` / `X11Client::new`, and is joined where the context used to be created. | `platform/linux/wayland/client.rs`, `platform/linux/x11/client.rs` |
| 4 | Untyped `0.0` / `1.0` literals in `taffy.rs` trigger a future-incompat warning. | Explicit `0.0_f32` / `1.0_f32` suffixes. | `taffy.rs` |
| 5 | `PathPromptOptions` has no initial directory, so `Ctrl+O` opens in the portal/OS default folder. | Add `directory: Option<PathBuf>` and pass it to the native open dialog on Linux, macOS and Windows. | `platform.rs`, `platform/linux/platform.rs`, `platform/mac/platform.rs`, `platform/windows/platform.rs` |
| 6 | Wayland drops `wl_pointer.axis_stop`, so nothing tells an app when a touchpad scroll ends, and kinetic scrolling is the client's job on Wayland. GPUI's `List` always scrolls on wheel events itself, and doesn't say how many items it has measured. | A vertical `axis_stop` from a finger becomes a zero-delta `ScrollWheelEvent` with `TouchPhase::Ended`. `List::without_scroll_wheel()` lets the view scroll it, and `ListState::measured_before(n)` returns the measured count and height of the first `n` items. | `platform/linux/wayland/client.rs`, `elements/list.rs` |
| 7 | The test platform panics in `prompt_for_paths` and ignores `activate`, so tests can't cover the Open dialog or app activation. | Queue path prompts (`pending_paths_prompts`, `simulate_paths_selection`) and record activations (`activations`). Test support only. | `platform/test/platform.rs`, `app/test_context.rs` |
| 8 | A scroll offset restored after a reset (or kept while the item shrank) can be past the end of the item at the scroll top, which is then drawn above the viewport. | When the scroll-top item is measured and the offset is at or past its end, the list starts at the item's top; `scroll_to_reveal_item` uses `Bias::Right` so exact row boundaries normalize to the next row at offset 0. | `elements/list.rs` |
| 9 | `App::remove_asset` drops a cached image without returning it, so its texture stays in the sprite atlas. | `App::take_asset` removes an asset and returns it if it had loaded (never starting a load), for `App::drop_image`. | `app.rs` |
| 10 | Synchronous XCB calls (`.check()` / `.reply()`) drain incoming X11 events into `libxcb`'s userspace queue, so `epoll_wait` can sleep forever with `MapNotify` already buffered (issue #12). | `X11EventSource` flushes and polls XCB in `calloop::EventSource::before_sleep`, waking the loop immediately when queued events are waiting. | `platform/linux/x11/client.rs` |
| 11 | The Linux XDG portal `WindowAppearance` handler holds the client `RefCell` borrow while running `set_appearance` callbacks, panicking with `RefCell already borrowed` if the callback re-enters the platform (e.g. `set_cursor_style` during synchronous draw under `test-support`). | Clone the window handles and drop the client borrow before calling `set_appearance` on both X11 and Wayland. | `platform/linux/x11/client.rs`, `platform/linux/wayland/client.rs` |
| 12 | `CosmicTextSystem` eagerly loads every face of each requested family, and `cosmic-text`'s Unix fallback list misspells `"Noto Sans Symbols 2"` and omits `"Noto Sans Math"`, causing missing symbols (`✓`, `≤`) to mmap and parse dozens of unrelated system fonts permanently. | Match against `fontdb` metadata first and lazily load only the winning face; install a `LinuxFallback` wrapper adding `"Noto Sans Symbols 2"`, `"Noto Sans Math"`, and `"Liberation Sans"`. | `platform/linux/text_system.rs`, `Cargo.toml` |
| 13 | `ELEMENT_ARENA` pre-allocates 1 MiB and keeps overflow chunks forever after peak frames. | Start with 64 KiB chunks and truncate back to one chunk on `Arena::clear()`. | `window.rs`, `arena.rs` |
| 14 | `LinuxDispatcher` spawns one worker thread per logical CPU, adding unused stacks and glibc arenas on high-core machines. | Cap background workers at 4 threads. | `platform/linux/dispatcher.rs` |
| 15 | `BladeRenderer` eagerly allocates full-size path intermediate and MSAA textures even when no vector paths are drawn. | Allocate path intermediate textures lazily on first `draw_paths_to_intermediate` call. | `platform/blade/blade_renderer.rs` |
| 16 | On Linux, the Vulkan loader eagerly `dlopen`s Mesa's lavapipe ICD (`libvulkan_lvp.so` + `libLLVM.so`, ~19 MiB RSS) even when a hardware GPU is selected. | Expose `prefer_hardware_vulkan()` to set `VK_LOADER_DRIVERS_DISABLE=*lvp*` when an accessible hardware render node matches a vendor Vulkan ICD (respecting user `VK_*` / `MESA_VK_DEVICE_SELECT` vars) and `set_before_vulkan_fallback()` so callers can join early threads before fallback removes the env var, deferring `LinuxDispatcher` thread creation until after `BladeContext::init_or_fallback` and stripping the env var from spawned child commands. | `platform/blade/blade_context.rs`, `platform.rs`, `platform/linux/platform.rs`, `platform/linux/wayland/client.rs`, `platform/linux/x11/client.rs` |
| 17 | `image`'s default `avif` feature pulls in the `ravif`/`rav1e` AV1 encoder even though GPUI only decodes images. | Disable `image`'s `avif` feature while keeping all decoding formats enabled. | `Cargo.toml` |

The X11 backend has been tested through XWayland under niri; native Xorg
has not been tested.

## Changing the vendored crate

- Keep changes minimal, and mark each one with `// mdview: <why>`.
- Prefer changes that could go upstream. Avoid mdview-specific behavior inside
  GPUI; put that in `src/` instead.
- After any change, regenerate the patch and update `crates/gpui/MDVIEW.md`:

```sh
UP=$(ls -d ~/.cargo/registry/src/index.crates.io-*/gpui-0.2.2)   # needs `cargo fetch` once
diff -ru -x Cargo.lock -x .cargo_vcs_info.json -x MDVIEW.md "$UP" crates/gpui \
  | sed "s#$UP#gpui-0.2.2#; s#crates/gpui#gpui-0.2.2-mdview#" \
  > patches/gpui-0.2.2-startup.patch
```

To get the pristine upstream source when it isn't in the cargo cache: add
`gpui = "=0.2.2"` to a scratch crate and run `cargo fetch`, or download it from
`https://crates.io/api/v1/crates/gpui/0.2.2/download` (it's a `.tar.gz`).

## Upgrading GPUI

```mermaid
flowchart LR
    A["Fetch new gpui X.Y.Z"] --> B["Copy it into crates/gpui"]
    B --> C["Apply patches/ with patch -p1"]
    C --> D{"Applies cleanly?"}
    D -->|no| E["Re-apply each fix by hand<br/>(use the // mdview: comments as a guide)"]
    D -->|yes| F["cargo build --release"]
    E --> F
    F --> G["Measure startup (startup.md)"]
    G --> H["Regenerate the patch, update MDVIEW.md, commit"]
```

1. Check whether upstream already fixed any of the three problems. If so, drop
   that fix.
2. Update the version in `Cargo.toml`. Keep `[patch.crates-io]` pointing at
   `crates/gpui`.
3. Re-check `libc`. GPUI 0.2.2 pulls in `xattr 0.2.3`, which doesn't compile
   with `libc 0.2.191`, so `Cargo.lock` pins `libc` to 0.2.189. If
   `cargo update` breaks the build with `cannot find value ENOATTR`, run
   `cargo update -p libc --precise 0.2.189`.

## Known issues

- With Rust 1.99, `cargo clippy` / `cargo build` show a future-incompatibility
  warning in GPUI's grid layout code (`length(0.0)`, `fr(1.0)`: "falling back
  to `f32`"). It comes from upstream and is harmless today, but a future Rust
  release will turn it into an error. If that happens before upgrading GPUI,
  the fix is to write the literals as `0.0_f32` / `1.0_f32` (and mark the
  change with `// mdview:`).
