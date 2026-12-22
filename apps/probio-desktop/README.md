# `probio-desktop` (Pure-Cargo Tauri v2 — Probium UI)

This directory hosts the pure-Cargo Tauri v2 native desktop shell (`src-tauri/`) and the zero-build reactive **Probium UI** frontend (`ui/` — native ES modules + `tokens.css` + GPU Canvas2D; **zero Node.js, zero Bun, zero `node_modules`**).

Per [ADR-0002](../../docs/adr/0002-tauri-v2-two-layer-canvas-ui.md):
- Builds with **only Rust (`cargo`)** and uses the OS native WebView (`WKWebView` / `WebView2` / `WebKitGTK`) — zero bundled Chromium.
- Implements the 4-zone, 5-plane **Probium UI** workbench (4-Step Simulation Dashboard, Full-Bleed Tabbed/Split KiCad & Waveform Workspace, Context Properties Inspector, Collapsible Bottom Drawer).
- Uses the OS native WebView (`WKWebView` / `WebView2` / `WebKitGTK`) — zero bundled Chromium.
- Dispatches all actions through `probio-app-core::Command`.
- Uses two-layer cached GPU Canvas2D rendering for both Schematic (`(lib_symbols)` vector graphics) and Multi-Pane Oscilloscope views.
- Streams decimated `f64` waveform envelopes over binary `ArrayBuffer` IPC.
- Enforces `0%` idle CPU with zero background animation loops.
