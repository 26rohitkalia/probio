# ADR-0002: Tauri v2 Desktop Shell & Two-Layer GPU Canvas Rendering

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Probio requires both flagship dark-mode visual craft (crisp typography, responsive flexbox/grid layouts, clean floating overlays, zero OS widget clashes) and rock-solid 60 FPS interactivity on modest hardware without bundling a 150 MB Chromium runtime.

CPU-only immediate-mode toolkits (like SWT `GC` on macOS Retina) force single-threaded software repaints over 4× pixel buffers, causing frame drops during hover, pan, zoom, and playback while mixing unstylable native OS widgets with custom dark controls.

## Decision

1. **Tauri v2 Native OS WebView:** Use Tauri v2 (`WKWebView` on macOS, `WebView2` on Windows, `WebKitGTK` on Linux) for `apps/probio-desktop`. All CSS chrome and dialogs render uniformly in the Stealth Obsidian Black & Surgical Emerald Green design system with zero native widget style clashes.
2. **Two-Layer Cached GPU Canvases:** Both the Schematic Canvas and Multi-Pane Oscilloscope use a two-layer rendering strategy:
   - **Static Layer:** Renders wires, embedded `(lib_symbols)` geometry, or decimated waveform traces into a cached offscreen backing buffer, invalidated only on zoom/pan/data epoch change.
   - **Dynamic Overlay Layer:** Renders hover highlights, single-focus component readout cards, probe pins, cursors, and playheads in `< 0.5 ms/frame`.
3. **Zero Idle Loops:** Strictly prohibit continuous `requestAnimationFrame` loops when idle; redraws occur exclusively in response to dirty state updates from `probio-app-core`.
4. **Binary Buffer IPC:** Stream decimated waveform envelopes from Rust to the WebView as compact binary `ArrayBuffer` payloads (never JSON arrays of floats).

## Consequences

- **Positive:** Small installer size, ~40–60 MB RAM, hardware-accelerated compositing, best-in-class typography and responsive layout, and clean separation so `probio-app-core` remains portable to any future native renderer if ever desired.
- **Negative:** Requires Node.js/Bun alongside Rust during desktop frontend builds; IPC boundary between Rust and WebView must be kept coarse-grained and binary for bulk data.
