# `probio-desktop` (Pure-Cargo Tauri v2 — Probium UI)

This directory hosts the pure-Cargo Tauri v2 native desktop shell (`src-tauri/`) and the zero-build reactive **Probium UI** frontend (`ui/` — native ES modules + `tokens.css` + GPU Canvas2D; **zero Node.js, zero Bun, zero `node_modules`**).

Per [ADR-0002](../../docs/adr/0002-tauri-v2-two-layer-canvas-ui.md):
- Builds with **only Rust (`cargo`)** using the OS native WebView (`WKWebView` / `WebView2` / `WebKitGTK`) under a strict CSP (`default-src 'self'`, scoped Capabilities) with `probio-sim-worker` bundled as a Tauri `externalBin` sidecar.
- Implements the 4-zone, 5-plane **Probium UI** workbench (4-Step Simulation Dashboard, Full-Bleed Tabbed/Split KiCad & Waveform Workspace + grouped `Instruments ▾` launcher, Context Properties Inspector, Merged `22px` Bottom Drawer/Status Rail).
- Dispatches all mutations through `probio-app-core::Command`.
- Uses **viewport-sized** two-layer cached GPU Canvas2D rendering + cached `Path2D` symbols for both Schematic (`(lib_symbols)` vector graphics) and Multi-Pane Oscilloscope views.
- Pulls decimated `f32` plot vertices via binary `tauri::ipc::Response` / `Channel` (never JSON `app.emit`), while exact hover readouts and measurements query Rust `f64` Selectors.
- Enforces `0%` idle CPU with zero continuous background animation loops.
