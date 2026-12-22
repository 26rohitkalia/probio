# ADR-0002: Tauri v2 Desktop Shell, Probium UI Layout & Two-Layer GPU Canvas

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Probio requires flagship dark-mode visual craft (crisp typography, responsive layouts, clean floating overlays, zero OS widget clashes) and rock-solid 60 FPS interactivity on modest hardware without bundling a 150 MB Chromium runtime.

CPU-only immediate-mode toolkits force single-threaded software repaints over Retina (`2×` = 4× pixel) buffers, causing frame drops during hover, pan, zoom, and playback while mixing unstylable native OS widgets with custom dark controls. Furthermore, cramming 4+ narrow vertical panels onto a single laptop viewport causes persistent clipping and visual noise.

## Decision

1. **Pure-Cargo Tauri v2 Native OS WebView (Zero Node / Zero Bundler / Strict CSP):** Use Tauri v2 (`WKWebView` on macOS, `WebView2` on Windows, `WebKitGTK` on Linux) built strictly via `cargo` (`cargo-tauri`), serving zero-build native ES modules + `tokens.css` + GPU Canvas2D directly from `apps/probio-desktop/ui/` under a strict CSP (`default-src 'self'`, zero `unsafe-eval`, scoped Capabilities, strict escaping of untrusted schematic/note strings) with `probio-sim-worker` bundled as a target-triple `externalBin` sidecar. Secondary `WebviewWindow` pop-outs MUST be created inside `async` commands (avoiding Windows WebView2 deadlocks); macOS native Rust menus rebind `⌘W`/`⌘R`/`⌘P`/`⌘Q`/`⌘Z`; nested button icons inside `data-tauri-drag-region` set `pointer-events: none`; monitor `1× ↔ 2×` switches re-size backing buffers via `matchMedia('(resolution: ...)')`.
2. **Probium UI (4-Zone Docked Workbench & 5-Plane Altitude System):**
   - **Top Bar (`38px`, Unified Native Titlebar):** macOS `titleBarStyle: "Overlay"` with explicit traffic-light inset; Project/sheet breadcrumb (`⎇ branch`), Probe strip (`Select | V | I | D | P | Virtual Bench ▾`), 1-click Split View (`◫`), `⌘K`, and **single primary emerald `[ ▶ Run | ▾ ]` beacon** (including `Batch | ⚡ Live Bench` mode switch).
   - **Left Dock:** 4-Step Simulation Dashboard (`1. Verification` → `2. Preparation` → `3. Analysis Setup` → `4. Results`, where `⌘⇧S` Design Snapshots are starred Runs).
   - **Center Stage:** Full-bleed Document Tabs (`root.kicad_sch`, `Waveforms`) + grouped **`Instruments ▾` launcher** (`Loop & Freq`, `Device & Stress`, `Statistical`, `Digital & Lab`), 1-click Split View, and synced multi-monitor tab pop-outs (with explicit `[Re-dock]` button for Wayland safety).
   - **Right Dock:** Context-sensitive Properties Inspector (component properties, Bench Knobs, SPICE model + visual Pin-Mapper, auto-hiding `Diff & Sync` footer).
   - **Merged Bottom Drawer & Status Rail (`22px` Collapsed):** Single unified `22px` bar housing drawer tabs (`Problems`, `Specs & Meas`, `Console`, `Scrubber`), priority status slot, `[Zoom 100%]`, and worker pool state (`1 warm`).
3. **Viewport-Sized Two-Layer Cached Canvas2D:** Both the Schematic Canvas and Multi-Pane Oscilloscope use hardware-accelerated **Canvas2D** (explicitly avoiding WebGL2 context-loss/text complexity) with **viewport-sized** offscreen backing buffers (never world-space zoom bitmaps, preventing Retina zoom OOM), cached `Path2D` symbol geometry, transform-blit during active pan/pinch, and sharp re-raster on settle:
   - **Static Layer:** Renders wires, embedded KiCad `(lib_symbols)` geometry, or decimated waveform traces into the viewport-sized backing buffer, invalidated only on zoom/pan settle or data epoch change.
   - **Dynamic Overlay Layer:** Renders hover highlights, clean colored circular probe badges, single-focus active component readout card, cursors, and playhead in `< 0.5 ms/frame`.
4. **Zero Idle Loops, Pointer-Event Dragging & Pull-Based Binary IPC:** Strictly prohibit continuous `requestAnimationFrame` loops when idle (exempting bounded one-shot timers like `10s` Restore). Use Tauri native `onDragDropEvent` (`pos / dpr` hit-test) for OS files and **Pointer Events** (not HTML5 DnD) for internal drags. Stream decimated display vertices (`f32`) via pull-based **`tauri::ipc::Response` / `Channel` binary payloads** (never JSON `app.emit`), while exact hover readouts and measurements query Rust `f64` Selectors.

## Consequences

- **Positive:** Single Rust (`cargo`) toolchain only (ideal for contributors and Linux distro packaging), small installer size, `< 80 MB` idle RSS, hardware-accelerated compositing, zero cramped-column clipping, calm schematic clarity, and full portability of `probio-app-core`.
- **Negative:** Frontend ES modules must stay disciplined and modular without framework magic; IPC payloads for waveforms must remain strictly binary rather than JSON.
