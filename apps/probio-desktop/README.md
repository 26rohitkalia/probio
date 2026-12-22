# `probio-desktop` (Tauri v2 — Probium UI)

This directory hosts the Tauri v2 native desktop shell (`src-tauri/`) and the lightweight reactive **Probium UI** frontend (`src/`).

Per [ADR-0002](../../docs/adr/0002-tauri-v2-two-layer-canvas-ui.md):
- Implements the 4-zone **Probium UI** workbench (4-Step Simulation Dashboard, Full-Bleed Tabbed/Split KiCad & Waveform Workspace, Context Properties Inspector, Collapsible Bottom Drawer).
- Uses the OS native WebView (`WKWebView` / `WebView2` / `WebKitGTK`) — zero bundled Chromium.
- Dispatches all actions through `probio-app-core::Command`.
- Uses two-layer cached GPU Canvas2D rendering for both Schematic (`(lib_symbols)` vector graphics) and Multi-Pane Oscilloscope views.
- Streams decimated `f64` waveform envelopes over binary `ArrayBuffer` IPC.
- Enforces `0%` idle CPU with zero background animation loops.
