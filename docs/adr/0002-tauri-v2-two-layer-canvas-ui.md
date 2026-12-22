# ADR-0002: Tauri v2 Desktop Shell, Probium UI Layout & Two-Layer GPU Canvas

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Probio requires flagship dark-mode visual craft (crisp typography, responsive layouts, clean floating overlays, zero OS widget clashes) and rock-solid 60 FPS interactivity on modest hardware without bundling a 150 MB Chromium runtime.

CPU-only immediate-mode toolkits force single-threaded software repaints over Retina (`2×` = 4× pixel) buffers, causing frame drops during hover, pan, zoom, and playback while mixing unstylable native OS widgets with custom dark controls. Furthermore, cramming 4+ narrow vertical panels onto a single laptop viewport causes persistent clipping and visual noise.

## Decision

1. **Tauri v2 Native OS WebView:** Use Tauri v2 (`WKWebView` on macOS, `WebView2` on Windows, `WebKitGTK` on Linux) for `apps/probio-desktop`. All chrome and dialogs render uniformly in Probio's Stealth Obsidian Black & Surgical Emerald Green design system with zero OS widget style clashes.
2. **Probium UI (4-Zone Docked Workbench):**
   - **Top Bar (`38px`):** Project/sheet breadcrumb, probe tools, 1-click Split View (`◫`), `⌘K` palette, and Run.
   - **Left Dock:** 4-Step Simulation Dashboard (`1. Verification` → `2. Preparation` → `3. Analysis Setup` → `4. Results`).
   - **Center Stage:** Full-bleed Document Tabs (KiCad sheets, `Waveforms`, `Instruments`, `Lab Notebook`) with 1-click side-by-side Split View.
   - **Right Dock:** Context-sensitive Properties Inspector (component properties, Bench Knobs, SPICE model + visual Pin-Mapper, `Sync to .kicad_sch`, probe/trace settings).
   - **Bottom Drawer (Collapsed by Default):** `Problems & Linter`, `Measurements & Specs`, `Solver Console`, and `Transient Scrubber`.
3. **Two-Layer Cached GPU Canvases:** Both the Schematic Canvas and Multi-Pane Oscilloscope separate rendering into:
   - **Static Layer:** Renders wires, embedded KiCad `(lib_symbols)` geometry, or decimated waveform traces into a cached offscreen backing buffer, invalidated only on zoom/pan/data epoch change.
   - **Dynamic Overlay Layer:** Renders hover highlights, clean colored circular probe badges, single-focus active component readout card, cursors, and playhead in `< 0.5 ms/frame`.
4. **Zero Idle Loops & Binary Buffer IPC:** Strictly prohibit continuous `requestAnimationFrame` loops when idle; stream decimated `f64` waveform envelopes from Rust to the WebView as compact binary `ArrayBuffer` payloads.

## Consequences

- **Positive:** Small installer size, `< 80 MB` idle RSS, hardware-accelerated compositing, zero cramped-column clipping, calm schematic clarity, and full portability of `probio-app-core`.
- **Negative:** Requires Node.js/Bun alongside Rust for desktop frontend builds; IPC payloads for waveforms must remain strictly binary rather than JSON.
