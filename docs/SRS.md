# Probio — Software Requirements Specification (SRS)

- **Document Version:** 0.1.0-draft
- **Status:** Baseline Architecture & Requirements
- **License:** GNU General Public License v3.0 or later (`GPL-3.0-or-later`)
- **Maintainer:** Rohit Kalia (`26rohitkalia@gmail.com`)

---

## 1. Purpose & Product Vision

**Probio** is an open-source, KiCad-native analog and mixed-signal SPICE simulation, waveform analysis, and verification workbench engineered in Rust.

Probio exists to deliver the capability, analytical depth, and interaction polish of commercial EDA simulation suites (PSpice, Multisim, Cadence Virtuoso/Spectre ADE-class workflows, Keysight ADS/Micro-Cap) as free, fast, cross-platform open-source software — deeply integrated with KiCad rather than bolting a dated dialog onto a schematic editor.

### 1.1 Non-Goals
- Probio is **not** a schematic capture editor or PCB layout tool. KiCad remains the undisputed CAD source of truth for wiring, symbol placement, ERC/DRC, and PCB layout.
- Probio does **not** ship a bundled Chromium browser runtime (Electron) or a JVM.
- Probio does **not** require cloud accounts, telemetry, or internet access for core simulation and verification.

---

## 2. System Architecture

Probio enforces a four-part architecture designed for maximum DRYness, strict separation of concerns, testability, and hardware efficiency:

1. **Hexagonal Architecture (Ports & Adapters) + Functional Core, Imperative Shell**
   - Domain logic (`probio-core`, `probio-kicad`, `probio-sim`) consists of pure deterministic functions and data structures with zero UI imports.
   - External capabilities (`SimEngine`, `SchematicRepository`, `FileWatcher`, `KicadIpcPort`, `ModelCatalog`) are abstracted behind Rust traits ("Ports") and implemented by isolated adapters.
   - `probio-cli` and `probio-desktop` share 100% of domain services — zero duplicated logic between CLI and GUI.

2. **Data-Oriented Design (DOD) + Typed IDs**
   - Schematic and simulation entities are stored in flat contiguous arenas indexed by strongly typed newtype IDs (`ComponentId(u32)`, `NetId(u32)`, `WireId(u32)`, `PinId(u32)`, `TraceId(u32)`).
   - A 2D spatial index (`R-tree` or uniform spatial grid) backs schematic hit-testing for O(1)/O(log N) hover and probing.
   - Waveform vectors are stored in contiguous `Vec<f64>` columns for cache locality and SIMD-friendly decimation.

3. **MVU (Elm Architecture) + CQRS-Lite Command Bus (`probio-app-core`)**
   - All state mutations enter through a single typed `Command` enum (`ProbeNet`, `SetComponentProperty`, `RunSimulation`, `ScrubPlayhead`, `ToggleFault`, `Undo`, `Redo`, etc.).
   - A pure reducer `reduce(&mut AppState, Command) -> Vec<Effect>` updates state deterministically, manages Undo/Redo automatically, tracks granular dirty epochs, and emits explicit side-effect values (`Effect`).
   - All UI reads pass through memoized, dirty-tracked **Selectors** so formatting, filtering, and decimation logic exists in exactly one place.
   - Toolbar controls, keyboard shortcuts, `⌘K` command palette, context menus, KiCad IPC events, and headless tests all dispatch the exact same `Command`s.

4. **Crash-Isolated Simulation Worker + Thin Reactive View**
   - `apps/probio-sim-worker` executes `libngspice` via direct Rust C FFI inside an isolated child process communicating over length-prefixed binary IPC / shared memory. A segfault or infinite convergence hang inside C SPICE code cannot crash the desktop UI and can be terminated instantaneously.
   - `apps/probio-desktop` hosts a Tauri v2 OS-native WebView (`WKWebView` / `WebView2` / `WebKitGTK`) rendering fine-grained reactive chrome and two-layer GPU-accelerated Canvas2D/WebGL canvases.

---

## 3. Functional Requirements

### 3.1 KiCad Integration (`FR-KICAD`)
- **FR-KICAD-01 (Native S-Expression Parsing):** Parse KiCad 8, 9, and 10+ `.kicad_pro` and `.kicad_sch` files directly in Rust without requiring KiCad to be open. Emit non-fatal forward-compatibility warnings for newer format revisions.
- **FR-KICAD-02 (Embedded `(lib_symbols ...)` Vector Geometry):** Parse and render the exact embedded symbol graphics (`polyline`, `rectangle`, `circle`, `arc`, `pin`, transformations, rotation, mirror, multi-unit symbols) from `.kicad_sch` so schematics render faithfully to Eeschema with exact `0.00 mm` pin-to-wire connectivity.
- **FR-KICAD-03 (Hierarchical Multi-Sheet Projects):** Recursively load `(sheet ...)` sub-sheets with cycle detection, path-traversal guards, breadcrumb navigation, and cross-sheet net resolution.
- **FR-KICAD-04 (Lossless CST Surgical Write-Back):** Parse `.kicad_sch` into a span-preserving Concrete Syntax Tree (CST) that preserves original whitespace, comments, and ordering. Writing back simulation parameters (`Value`, `Tolerance`, `Power_Rating`, `Sim.Model`, `Sim.Pins`, `Sim.Params`, `Sim.Device`) MUST patch only the targeted symbol UUID block, create a `.probio.bak` backup, write atomically via temp-file rename, pass round-trip parse verification, and display a diff preview before saving.
- **FR-KICAD-05 (Two-Tier Live Sync):**
  - *Tier 1 (Default, Offline-Safe):* Debounced (`~250 ms`) filesystem watcher (`notify`) with self-write suppression so KiCad edits reload seamlessly and Probio write-backs do not re-trigger reloads.
  - *Tier 2 (Optional KiCad 9+ Live IPC):* Adapter behind `KicadIpcPort` supporting KiCad 9's official Protobuf IPC socket for live cross-probing and selection sync when KiCad is running.
- **FR-KICAD-06 (Netlist & Topology Reconciliation):** Support `kicad-cli sch export netlist --format spice`, normalize power nets (`GND`, `AGND`, `DGND`, `0`), and reconcile schematic symbols/nets against exported SPICE nodes and `libngspice` vectors.

### 3.2 Component Parameter Enforcement & Model Library (`FR-PARAM`)
- **FR-PARAM-01 (Declarative Per-Class Schema):** Enforce simulation readiness across all standard device classes (`R`, `C`, `L`, `D`, `Zener`, `LED`, `BJT`, `MOSFET`, `JFET`, `OpAmp`, `Comparator`, `Regulator`, `Switch`, `Transformer`, `Source`, `Subcircuit`, `DNP/Mechanical`) with three severities:
  - `REQUIRED_BEFORE_RUN` (blocks run until resolved or explicitly assumed)
  - `REQUIRED_FOR_MC_SOA` (tolerance / rating requirements for statistical & stress audits)
  - `OPTIONAL_PARASITIC` (ESR, DCR, Rser, Cpar for real-world fidelity)
- **FR-PARAM-02 (SI & SPICE Pitfall Guards):** Reject placeholder values (`~`, `R`, `C`, `TBD`, `?`), flag the classic SPICE `10M` (= `10 milli`, not `10 Meg`) hazard with 1-click fix, and validate units rigorously.
- **FR-PARAM-03 (Curated SPICE Library & Vendor `.lib` Importer):** Bundle a verified curated library of common diodes, BJTs, MOSFETs, op-amps, and regulators with datasheet default ratings; allow importing vendor `.lib`/`.mod`/`.cir` files with automatic `.model`/`.subckt` pin extraction and an interactive visual **KiCad Pin ↔ SPICE Node Pin-Mapper**.
- **FR-PARAM-04 (Assumed Defaults Transparency):** Allow 1-click E24/typical default population explicitly badged `Assumed` until the user commits verified values back to KiCad.

### 3.3 Simulation Engine & Analyses (`FR-SIM`)
- **FR-SIM-01 (Engine Discovery & `probio doctor`):** Auto-discover KiCad-bundled `libngspice`, system `ngspice`, XSPICE codemodels, and `kicad-cli`, with a clear diagnostic report.
- **FR-SIM-02 (Core Analyses):** Support Operating Point (`.op`), DC Sweep (`.dc`), AC Small-Signal (`.ac`), Transient (`.tran` with intelligent timestep suggestion), Noise (`.noise`), Transfer Function (`.tf`), Pole-Zero (`.pz`), and Temperature Sweeps (`.temp`).
- **FR-SIM-03 (Real-World Parasitics & Fault Injection):** Optional toggle to inject component ESR/DCR/Rser into generated decks; per-component temporary `NORMAL` / `OPEN` / `SHORT` fault overrides for interactive debugging and automated FMEA.
- **FR-SIM-04 (Statistical, Reliability & Verification Suites):**
  - Parallel Monte Carlo (harvesting tolerances directly from KiCad properties), One-At-a-Time Tornado Sensitivity, and Extreme Value Worst-Case Analysis (WCA).
  - Timestamped Transient Safe Operating Area (SOA) Stress Auditor (V, I, P, peak & RMS vs. derated limits) + Stress BOM CSV export.
  - Parallel Automated FMEA (`OPEN` / `SHORT` sweep across components).
  - MOSFET & BJT Curve Tracer (`Id vs Vds`, `Id vs Vgs`, `Ic vs Vce`).
  - 2-Port RF S-Parameters (`S11`, `S21`, `S12`, `S22`) & Smith Chart / stability factor.
  - Smart Convergence Rescue wizard for non-convergent decks (`gmin`, `reltol`, `source stepping`, `uic`).
- **FR-SIM-05 (Headless CI Gate — `probio verify`):** Run parameter audit, simulation ERC, simulation execution, and numeric spec assertions (`--spec "v(/vout),0.0,5.0"`) from the CLI with deterministic exit codes (`0` pass, non-zero fail) for hardware CI/CD pipelines.

### 3.4 DSP, Measurements & Virtual Instruments (`FR-DSP`)
- **FR-DSP-01 (Streaming Rawfile Reader):** Stream binary and ASCII SPICE `.raw` files directly from disk with O(buckets) memory footprint for multi-gigabyte datasets.
- **FR-DSP-02 (Waveform Math & Measurements):** Unit-aware Viva Expression Calculator (`V(a)-V(b)`, `V(x)*I(x)`, `d/dt`, `integ`, `fft`, `db20`, `phase`), live `Vpp`/`Vrms`/`Mean`/`Max`/`Min`/`Freq`/`Duty`/`Rise`/`Fall`/`Overshoot`, and delta (`▲/▼`) comparison against pinned reference runs.
- **FR-DSP-03 (Domain Analyzers):**
  - FFT Spectrum (`Hann`/`Blackman-Harris`/`Flat-Top`), THD, THD+N, SFDR, SNR, ENOB.
  - SMPS / Power Electronics: efficiency, ripple, switching vs. conduction loss, inductor saturation margin.
  - Filter & Control Loop Stability: `-3 dB` cutoff, passband ripple, group delay, Loop-Gain Gain Margin (GM) & Phase Margin (PM), port impedance `Z(f) = V / (-I)`.
  - Audio & Bench Correlation: 16-bit PCM `.wav` input/output, 2-tone IMD, bench oscilloscope `.csv` auto-align overlay.
  - Digital & SI: parallel bus & 8N1 UART decoding, eye diagram, setup/hold timing, TDR `Z(t)`, E12/E24/E96/E192 component snapping.

### 3.5 Workbench UI & Interaction Craft (`FR-UI`)
- **FR-UI-01 (Calm, Progressive-Disclosure Schematic):** Clean schematic canvas by default. Hovering a net illuminates the entire net and shows a crisp non-overlapping tooltip; clicking probes voltage (`V`), clicking a pin/body probes current (`I`), Shift/Alt-click probes differential voltage (`V(A)−V(B)`). Rich V/I/W + mini-sparkline card appears on the hovered/selected component without cluttering unrelated parts.
- **FR-UI-02 (Multi-Pane GPU Oscilloscope):** Synchronized multi-pane viewer auto-grouping `V`, `I`, and `W` onto independent Y-axes, secondary right Y-axis, drag-and-drop trace reordering, axis-gutter zoom/pan, interpolated cursors, peak/trough snapping, XY Lissajous mode, Split-Compare Wipe Curtain, Spec Pass/Fail bands, and Paper/Slides export toggle.
- **FR-UI-03 (Unified Inspector & Living Lab Notebook):** Docked Inspector for editing KiCad fields, assigning curated/vendor models, mapping pins, configuring stimulus sources (`DC`/`PULSE`/`SIN`/`PWL`/`AC`/`B-Source`), inspecting Run History with ghost-trace comparison, and authoring Markdown Lab Notes with live `{{metric}}` tokens.
- **FR-UI-04 (Command Palette & Zero-Friction Navigation):** Intent-aware `⌘K` command palette, `Q` quick probe radial menu, `Tab` signal-path stepping, and persistent DMM Watch Strip + Circuit Health Bar (`Params · Models · ERC · SOA · Specs`).

---

## 4. Non-Functional Requirements & Engineering Budgets

### 4.1 Performance Budgets (Must Hold on Modest / Older Dual-Core Laptops)
- **NFR-PERF-01 (Idle CPU):** `0%` CPU utilization when no simulation or user interaction is active. Zero always-on background repaint loops.
- **NFR-PERF-02 (Cold Start):** Desktop UI interactive in `< 500 ms` warm / `< 1.0 s` cold; CLI `probio doctor` in `< 150 ms`.
- **NFR-PERF-03 (Interactive Frame Time):** Hover, cursor scrub, and playhead overlay redraw MUST complete in `< 2 ms` (target `< 0.5 ms`) via two-layer cached rendering (static schematic/waveform layer cached separately from dynamic overlay layer).
- **NFR-PERF-04 (Large Dataset Decimation):** 1,000,000-point `f64` min/max envelope decimation MUST preserve 1-sample glitches with zero loss and complete in `< 2 ms` native Rust (`< 8 ms` debug).
- **NFR-PERF-05 (Memory Footprint):** Idle desktop app `< 80 MB` RSS; streaming `.raw` decimation bounded to O(screen_width) regardless of rawfile size.
- **NFR-PERF-06 (Reduced Motion Mode):** Built-in `Reduced Motion` / instant-transition setting disabling all non-essential transitions without losing visual clarity.

### 4.2 Correctness, Precision & Reliability
- **NFR-ACC-01 (Double-Precision Invariant):** Every electrical quantity, waveform sample, expression evaluation, FFT bin, and measurement MUST use IEEE 754 `f64`. `f32` is allowed strictly for final screen-space raster vertices.
- **NFR-REL-01 (Crash Isolation):** Native SPICE execution MUST run inside an isolated worker process (`probio-sim-worker`) so C-level faults cannot crash the host UI or corrupt user schematics.
- **NFR-REL-02 (Data Safety):** `.kicad_sch` writes MUST be atomic, backed up, and verified by round-trip parsing before replacing the user's file.

### 4.3 Security & Privacy
- **NFR-SEC-01 (SPICE Deck Injection Hardening):** Reject or neutralize `.control`, `shell`, `sys`, `wrdata`, and arbitrary file-write directives injected via component values or untrusted schematic fields.
- **NFR-SEC-02 (Path Traversal Guard):** Sub-sheet `.kicad_sch` and `.include`/`.lib` path resolution MUST validate canonical paths and block unintended directory escapes unless explicitly authorized by the user.
- **NFR-SEC-03 (Offline-First Zero Telemetry):** Zero analytics, zero background phoning home; any optional update check must be opt-in and transparent.

### 4.4 Brand & Accessibility
- **NFR-UX-01 (Visual Identity):** Stealth Matte Obsidian surfaces (`#070908`, `#0E1210`, `#151B18`), Surgical Emerald primary accent (`#00E676`, `#10B981`), colorblind-safe high-contrast jewel trace palette, tabular numerals (`tabular-nums`) for all readouts, and the **Silicon Monolith** brand icon.
- **NFR-UX-02 (Accessibility):** Full keyboard navigation, WCAG AA+ text contrast, high-contrast theme preset, and light/paper export mode for datasheets and papers.

---

## 5. Verification & Quality Gates

1. **Automated CI (`macOS`, `Linux`, `Windows`):**
   - `cargo fmt --all -- --check`
   - `cargo clippy --workspace --all-targets -- -D warnings`
   - `cargo test --workspace` (unit, property-based, CST round-trip, security injection, and live `ngspice` integration suites)
   - Architecture boundary verification ensuring zero UI dependencies in `probio-core`, `probio-kicad`, `probio-sim`, and `probio-app-core`.
2. **Performance Regression Benchmarks:** Automated criterion benchmarks enforcing `< 2 ms` 1M-point decimation and `< 0.1 ms` spatial hit-testing.
3. **Real-World Golden Corpus:** Automated end-to-end validation against real KiCad 8/9 multi-sheet schematics and diverse SPICE models (Diode, Zener, BJT, MOSFET L1/BSIM3/BSIM4, JFET, OpAmp, SMPS).
