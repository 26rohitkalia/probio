# Probio

**Open-source, KiCad-native analog & mixed-signal SPICE workbench built in Rust — modern engineering-grade circuit simulation without the paywall.**

Probio brings professional analog/mixed-signal verification — interactive schematic probing, multi-pane oscilloscope visualization, component parameter enforcement with lossless KiCad write-back, Monte Carlo/worst-case/SOA reliability auditing, FFT/SMPS/stability/RF analysis, and headless CI verification — into a single fast, native open-source tool.

---

## Core Design Principles

1. **KiCad Is the Single Source of Truth** — Probio parses KiCad's native S-expression schematics (including embedded `(lib_symbols ...)` vector geometry and hierarchical sheets) and writes back simulation parameters (`Value`, `Tolerance`, `Power_Rating`, `Sim.Model`, `Sim.Pins`, `Sim.Params`) via a lossless, span-preserving Concrete Syntax Tree (CST) patcher. Probio never mutates wiring, placement, or PCB layout.
2. **Engineered for Speed on Any Hardware** — 0% idle CPU, two-layer GPU-cached schematic and waveform canvases, `< 2 ms` 1M-point `f64` envelope decimation, and zero-copy binary waveform buffers.
3. **Crash-Proof Simulation Engine** — `libngspice` runs via direct Rust C FFI inside an isolated `probio-sim-worker` process, so a malformed vendor `.lib` model or solver fault can never crash the UI.
4. **Hexagonal + MVU Architecture** — Pure deterministic core crates (`probio-core`, `probio-kicad`, `probio-sim`) separated by traits from adapters, driven by a single typed `Command` bus (`probio-app-core`) shared across GUI, shortcuts, `⌘K`, CLI, and Undo/Redo.
5. **Calm, High-Signal Workbench UI** — Stealth Matte Obsidian & Surgical Emerald Green aesthetic with zero OS widget clashes and progressive-disclosure overlays (clean schematic by default; rich V/I/W readouts appear on focus/hover instead of cluttering the circuit).

---

## Repository Layout

```text
Probio/
├── crates/
│   ├── probio-core/          # Pure f64 DSP, SI values, streaming .raw, FFT/SMPS/filter/SOA
│   ├── probio-kicad/         # CST S-expr parser/writer, (lib_symbols) geometry, schema rules, watcher
│   ├── probio-sim/           # SimEngine trait, deck builder, libngspice C FFI, MC/FMEA/Sweep (rayon)
│   └── probio-app-core/      # Headless MVU AppState, Command/Effect bus, Undo stack, Memoized Selectors
├── apps/
│   ├── probio-sim-worker/    # Crash-isolated out-of-process libngspice C-FFI worker
│   ├── probio-cli/           # Headless CLI & CI verification gate (probio doctor / check / run / verify)
│   └── probio-desktop/       # Tauri v2 native desktop shell + 2-layer GPU Canvas2D frontend
├── assets/brand/             # Silicon Monolith brand icon & identity assets
└── docs/
    ├── SRS.md                # Full Software Requirements Specification
    └── adr/                  # Architecture Decision Records
```

---

## Documentation

- [Software Requirements Specification (SRS)](docs/SRS.md)
- [ADR-0001: Rust Workspace, Hexagonal Core, DOD & MVU Command Bus](docs/adr/0001-rust-workspace-and-hexagonal-mvu.md)
- [ADR-0002: Tauri v2 & Two-Layer GPU Canvas UI](docs/adr/0002-tauri-v2-two-layer-canvas-ui.md)
- [ADR-0003: Isolated `libngspice` Worker & Lossless KiCad CST Write-Back](docs/adr/0003-isolated-libngspice-worker-and-kicad-cst.md)
- [ADR-0004: KiCad PCM Companion Plugin, Ownership Boundary & `probio.toml`](docs/adr/0004-kicad-companion-plugin-and-probio-toml.md)
- [Contributing Guide](CONTRIBUTING.md)
- [Changelog](CHANGELOG.md)

---

## Building (Prerequisites)

- **Rust toolchain** (stable, edition 2021+) via [rustup](https://rustup.rs/) — **zero Node.js, zero Bun, zero `node_modules`** (`probio-desktop` uses pure-Cargo Tauri v2 with zero-build native ES modules & `tokens.css`)
- **KiCad 8/9+** (provides `kicad-cli` and bundled `libngspice`, or system `ngspice`)

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

---

## License

Probio is free and open-source software licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
