<img src="assets/icon.svg" width="64" height="64" alt="">

# mdview

A tiny, read-only Markdown viewer that starts fast. It's built on
[GPUI](https://gpui.rs), the GPU-accelerated UI framework behind Zed. There's no
editor and no source view. It opens Markdown files, renders them, and shows them
in tabs.

## Usage

Native release artifacts are published on the
[Releases page](https://github.com/JorgeAgar/markdown-viewer-zed/releases).
See [installation and releases](docs/releases.md) for system requirements
and the tag-based release process: Linux x86_64 tarball, Windows x64 installer
or portable `.exe`, and an arm64 macOS DMG for Apple Silicon. All platforms
share the Markdown viewing features.

To build from source:

```sh
cargo build --release
./target/release/mdview README.md docs/*.md
```

| Key                                  | Action                                    |
| ------------------------------------ | ----------------------------------------- |
| `Ctrl+O`                             | Open files (native file picker)           |
| `Ctrl+W`                             | Close tab (closes the window if empty)    |
| `Ctrl+Tab` / `Ctrl+Shift+Tab`        | Next / previous tab                       |
| `Ctrl+PgDn` / `Ctrl+PgUp`            | Next / previous tab                       |
| `Ctrl+R` / `F5`                      | Reload                                    |
| `Ctrl+Q`                             | Quit                                      |
| `Ctrl+C` / `Ctrl+A`                  | Copy the selected text / select all       |
| `Esc`                                | Close the context menu, or clear the selection |
| `↑ ↓` `j k` `PgUp PgDn` `Space` `Shift+Space` `Home End` `g G` | Scroll        |
| `Cmd+O` / `Cmd+W` (macOS)          | Open files / close tab                    |
| `Cmd+R` / `Cmd+Q` (macOS)          | Reload / quit                             |
| `Cmd+Shift+]` / `Cmd+Shift+[` (macOS) | Next / previous tab                     |
| `Cmd+C` / `Cmd+A` (macOS)          | Copy the selected text / select all       |
| Middle click on a tab                | Close it                                  |

Scrolling feels like a browser: a mouse wheel step glides smoothly, a touchpad
swipe keeps going after you lift your fingers and slows down, and a click
stops it. The scrollbar on the right can be dragged, and a click on its track
moves a page.

Text can be selected with the mouse, across paragraphs, lists, tables and code
blocks: drag over it, double-click a word, triple-click a line, or
Shift+click to extend. `Ctrl+C` copies it as plain text (table cells are
separated by tabs), and a right click opens a menu with Copy and Select All.
On Linux the selection is also the primary selection, so a middle click
pastes it elsewhere. Dragging across a link selects it instead of following
it.

Code blocks are syntax highlighted, and ```` ```mermaid ```` blocks are drawn
as diagrams. Math is supported: inline `$…$` becomes Unicode text (`x²`,
`α ≤ β`), while `$$…$$` and ```` ```math ```` blocks are typeset like KaTeX.

Standalone images load from local files or HTTP(S) URLs in the background,
with alt text shown if loading fails. Animated GIFs play, a linked image (such
as a CI badge) opens its link when clicked, and reloading reads changed local
images again (`Ctrl+R` reads all of them).

You can also drag files onto the window. Clicking a link to a local `.md` file
opens it in a new tab, `#anchor` links scroll to the matching heading (repeated
headings are `#name-1`, `#name-2`…, as on GitHub), and footnote references
jump to their footnote. Open files reload automatically when they change on
disk.

`-n` / `--new` starts a separate instance. `MDVIEW_FONT` and `MDVIEW_MONO_FONT`
override the fonts. macOS prefers Helvetica Neue when Inter and IBM Plex Sans
are unavailable, preserving bold and italic formatting.

## Why it starts fast

- **Single instance (the same approach as Zed's CLI).** The first `mdview`
  listens on `$XDG_RUNTIME_DIR/mdview-2.sock` (or in a private
  `$TMPDIR/mdview-$UID/` directory when that's unset or not private). Later runs send their paths over
  that socket and exit right away, so they skip GPU, window and font setup.
  The paths open as tabs in the window that's already running.
- **Files are parsed in parallel with startup.** A worker thread reads and
  parses the files (`pulldown-cmark`) while GPUI connects to Wayland/X11, loads
  the fonts and creates the GPU context.
- **Each file is parsed once.** The parser turns a file into a compact list of
  blocks, and frames are drawn from that list. The raw Markdown isn't parsed
  again.
- **Virtualized list.** As in Zed's Markdown preview, only the rows on
  screen get laid out; large tables, lists, code blocks and quotes are split
  across rows so huge documents stay smooth to scroll.
- **Patched GPUI.** GPUI is vendored in `crates/gpui` with three startup
  fixes: it no longer compiles the render pipelines twice, it compiles them in
  parallel, and it initializes Vulkan while the fonts load. Time to the first
  frame dropped from ~105 to ~89 ms on an Intel GPU, and from ~159 to ~103 ms
  on lavapipe. Details are in [crates/gpui/MDVIEW.md](crates/gpui/MDVIEW.md).
- **Heavy rendering never blocks a frame.** Display math and Mermaid
  diagrams are rendered on a background thread the first time they scroll
  into view, then cached. Syntax
  highlighting is a small built-in lexer that runs while parsing, so it loads
  nothing at startup.
- **Small dependency footprint.** Besides GPUI, `pulldown-cmark` and
  `futures`, the only dependencies are RaTeX (a Rust port of KaTeX) for math
  and merman (the Rust Mermaid implementation Zed uses) for diagrams.
  Remote images reuse GPUI's existing HTTP/TLS dependencies, initialized
  lazily. The release build uses full LTO and is stripped.

## Documentation

The architecture, startup performance, rendering pipeline, the GPUI fork, how
to contribute, and the roadmap are documented, with diagrams, in
[`docs/`](docs/README.md). AI agents: see [`AGENTS.md`](AGENTS.md).

GitHub CI runs formatting, guards, clippy and headless tests. Real window
tests run locally with `scripts/check.sh --e2e`; see [testing](docs/testing.md).

## Layout

```
src/main.rs      startup, single-instance socket, key bindings, font pick
src/cli.rs       argument parsing, help text, socket message format
src/viewer.rs    window: tabs, actions, live reload, drag & drop
src/tabs.rs      the tab list and active tab
src/links.rs     link routing (anchors, other Markdown files, URLs)
src/rows.rs      virtualized list rows (splits large tables, lists, code and quotes)
src/selection.rs text selection: positions in the document, hit-testing, copied text
src/graphics.rs  display math and Mermaid -> images, rendered in the background and cached
src/render.rs    block model -> GPUI elements
src/theme.rs     light/dark palettes (follows the system appearance)
crates/mdview-core/  the GUI-free core (no GPUI dependency, fast tests):
  src/markdown.rs   Markdown -> block model (pulldown-cmark)
  src/highlight.rs  syntax highlighting for code blocks (built-in lexers)
  src/latex.rs      inline math -> Unicode text
crates/gpui/     vendored GPUI 0.2.2 with startup fixes (see MDVIEW.md)
patches/         those fixes as a diff against upstream gpui 0.2.2
tests/           end-to-end tests of the binary, docs checks, guard snapshots
scripts/         check.sh (run before every commit), guards, startup and mutation tests
fuzz/            fuzz targets for the parser
docs/            documentation for contributors (with diagrams)
```

## Not supported yet

- Raw HTML blocks. They're skipped.

Platform integration is isolated under `src/platform/`; Markdown parsing and
rendering stay shared. Windows uses DirectX and a per-user named pipe; Linux
uses Vulkan and a Unix socket. macOS uses Metal, Unix IPC and native
Finder/Dock events. Releases collect verified artifacts before publishing once.

Native CI attempts actual Windows/macOS GPU presentation and records startup
timings and light/dark screenshots; see [validation evidence](docs/testing.md#native-validation-evidence).

On Windows, the initial window fits smaller desktops so its native title bar
and controls remain on screen.
