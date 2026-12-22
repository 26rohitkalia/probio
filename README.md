<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/probio-wordmark-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/probio-wordmark-light.svg">
    <img alt="probio" src="assets/brand/probio-wordmark-dark.svg" height="64">
  </picture>
</p>

Probio is an open-source SPICE simulation and circuit verification workbench for KiCad, written in Rust.

Most circuit simulators either lock you into expensive Windows-only suites or force you to redraw your KiCad schematics in a separate tool. Probio reads your KiCad schematics directly, runs `libngspice` in isolated worker processes, plots waveforms on a fast native GPU canvas, and writes verified simulation parameters cleanly back to `.kicad_sch`.

> **Status:** Early development. The workspace layout, specification, and architecture decisions are in place; core crates are under active implementation.

## What it does

- **Direct KiCad integration.** Parses KiCad 8/9/10+ `.kicad_sch` files (including embedded symbol graphics and multi-instance hierarchical sheets), watches for saves, and patches native KiCad simulation properties (`Value`, `Tolerance`, `Power_Rating`, `Sim.Library`, `Sim.Name`, `Sim.Device`, `Sim.Pins`, `Sim.Params`) without reformatting your schematic. Simulation-only state lives in `probio.toml`.
- **Crash-isolated SPICE execution.** Talks to KiCad's bundled `libngspice` through out-of-process worker binaries so a bad vendor `.lib` model or convergence fault never takes down the UI.
- **Verification beyond basic `.tran`.** Parameter enforcement, Monte Carlo / worst-case / sensitivity sweeps, transient SOA stress checks, FMEA, FFT/SMPS/loop-stability analysis, and a headless `probio verify` CLI for hardware CI.
- **Fast native UI, no bloat.** Built with Rust and Tauri v2 using the OS WebView and zero-build ES modules. No Electron, no JVM, no Node/npm toolchain required.

## Workspace structure

- `crates/probio-core` — `f64` electrical quantities, streaming `.raw` reader, envelope decimation, DSP
- `crates/probio-kicad` — KiCad S-expression CST parser/writer, symbol geometry, parameter rules
- `crates/probio-sim` — solver ports, deck builder, parallel sweeps and reliability analysis
- `crates/probio-app-core` — headless application state, command bus, undo stack
- `apps/probio-sim-worker` — isolated `libngspice` C-FFI worker process
- `apps/probio-cli` — headless CLI and CI verification runner
- `apps/probio-desktop` — desktop shell and Probium UI

## Building

Requirements:

- Rust (stable, 1.80+) via [rustup](https://rustup.rs/)
- KiCad 8/9/10+ (for `kicad-cli` and bundled `libngspice`) or a system `ngspice` install
- On Linux desktop builds: `libwebkit2gtk-4.1-dev` (and standard Tauri GTK system headers)

```bash
cargo test --workspace
```

## Docs

- [Specification](docs/SRS.md)
- [Architecture Decision Records](docs/adr/)
- [Contributing](CONTRIBUTING.md)
- [Changelog](CHANGELOG.md)

## License

Licensed under the [GNU General Public License v3.0 or later](LICENSE). See [NOTICE](NOTICE) for third-party attributions.
