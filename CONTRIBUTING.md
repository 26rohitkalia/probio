# Contributing to Probio

Thank you for contributing to **Probio**! This guide outlines our architecture standards and Git workflow so the codebase stays clean, DRY, and maintainable.

## Architectural Rules (Non-Negotiable)

1. **Respect Crate Boundaries (Hexagonal Architecture):**
   - `probio-core` MUST remain pure `f64` math, data models, and parsing — zero UI, zero filesystem I/O in core algorithms, zero process spawning.
   - `probio-kicad` owns KiCad file formats, CST editing, `(lib_symbols)` geometry, and component parameter schemas — zero simulation execution, zero UI.
   - `probio-sim` owns `SimEngine` ports, SPICE deck building, and analysis engines — zero UI.
   - `probio-app-core` owns `AppState`, typed `Command`/`Effect`, Undo/Redo, and Selectors — zero Tauri/OS-specific code so every interaction is unit-testable headless.
2. **One Command Path (DRY):**
   - Every user mutation (button, shortcut, `⌘K`, context menu, KiCad IPC) dispatches through `probio_app_core::Command`. Do not duplicate business logic in frontend event handlers or CLI glue.
3. **Double-Precision Science:**
   - All electrical values, waveform storage, expressions, FFT, and measurements MUST use `f64`. `f32` is permitted strictly at final GPU vertex/pixel rasterization.
4. **Zero Idle CPU & Two-Layer Rendering:**
   - Never add background polling/animation `requestAnimationFrame` loops when idle.
   - Keep static schematic/waveform geometry cached separately from interactive overlays.
5. **Security & Data Integrity:**
   - Sanitize every user-supplied value before deck generation (block `.control`, `shell`, `sys`, `wrdata`, and path-traversal `.include` injections).
   - Every `.kicad_sch` write-back MUST create a backup, write atomically, and pass round-trip parse validation.

## Git Hygiene & Conventional Commits

We use **Conventional Commits** and a clean linear `main` history (squash/rebase merges):

- `feat(kicad): parse embedded lib_symbols arcs and polylines`
- `fix(sim): sanitize inline newlines in component value parameters`
- `perf(core): SIMD-friendly min/max envelope decimation for 10M points`
- `docs(srs): add KiCad 9 IPC adapter sequence diagram`
- `test(app-core): verify undo/redo round-trip for parameter write-back`
- `chore(ci): add cargo-deny license audit`

## Pre-PR Checklist

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
node --test apps/probio-desktop/ui-tests/*.test.mjs  # UI rules, no npm install needed
apps/probio-desktop/ui-tests/webkit/run.sh                # real UI in WebKit, macOS only
```

All pull requests must include unit tests for new domain logic and keep CI green across macOS, Linux, and Windows.
