# Probio — Software Requirements Specification (SRS)

- **Document Version:** 1.7.0-baseline
- **Status:** Baseline Architecture, Complete Probium 10-Law UI & Full-Layer Interaction Spec
- **License:** GNU General Public License v3.0 or later (`GPL-3.0-or-later`)
- **Maintainer:** Rohit Kalia (`26rohitkalia@gmail.com`)

---

## 1. Purpose & Product Vision

**Probio** is an open-source, KiCad-native analog and mixed-signal SPICE simulation, waveform analysis, and hardware verification workbench engineered in Rust.

Probio delivers enterprise-grade circuit simulation, statistical/reliability verification, post-layout parasitic modeling, and modern bench-instrument ergonomics as free, fast, cross-platform open-source software — built from the ground up with KiCad as a first-class citizen.

### 1.1 Non-Goals
- Probio is **not** a schematic capture editor or PCB layout tool. KiCad remains the undisputed CAD source of truth for wiring, symbol placement, ERC/DRC, and PCB layout.
- Probio does **not** ship a bundled Chromium browser runtime, a JVM, or require Node.js/Bun/`node_modules` to build or run.
- Probio does **not** require cloud accounts, telemetry, or internet access for simulation or verification.

---

## 2. System Architecture

Probio enforces a four-part architecture designed for maximum DRYness, strict separation of concerns, testability, and effortless speed on modest hardware:

1. **Hexagonal Architecture (Ports & Adapters) + Functional Core, Imperative Shell**
   - Domain crates (`probio-core`, `probio-kicad`, `probio-sim`) consist of pure deterministic functions and data structures with zero UI imports.
   - External capabilities (`SimEngine`, `SchematicRepository`, `FileWatcher`, `KicadIpcPort`, `ModelCatalog`, `BenchInstrumentPort`) are abstracted behind Rust traits ("Ports") and implemented by isolated adapters.
   - `probio-cli` and `probio-desktop` share 100% of domain services — zero duplicated logic between CLI and GUI.

2. **Data-Oriented Design (DOD) + Typed IDs**
   - Schematic and simulation entities are stored in flat contiguous arenas indexed by strongly typed newtype IDs (`ComponentId(u32)`, `NetId(u32)`, `WireId(u32)`, `PinId(u32)`, `TraceId(u32)`).
   - A 2D spatial index (`R-tree` or uniform spatial grid) backs schematic hit-testing for O(1)/O(log N) hover and probing.
   - Waveform vectors are stored in contiguous `Vec<f64>` columns for cache locality and SIMD-friendly decimation.

3. **MVU (Elm Architecture) + CQRS-Lite Command Bus (`probio-app-core`)**
   - All state mutations enter through a single typed `Command` enum (`ProbeNet`, `SetComponentProperty`, `RunSimulation`, `ScrubPlayhead`, `ToggleFault`, `SetVirtualElement`, `Undo`, `Redo`, etc.).
   - A pure reducer `reduce(&mut AppState, Command) -> Vec<Effect>` updates state deterministically, manages Undo/Redo automatically, tracks granular dirty flags, and emits explicit side-effect values (`Effect`).
   - All UI reads pass through memoized, dirty-tracked **Selectors** so formatting, filtering, and decimation logic lives in exactly one place.
   - Toolbar controls, keyboard shortcuts, `⌘K` command palette, context menus, KiCad IPC events, and headless tests all dispatch the exact same `Command`s.

4. **Crash-Isolated Simulation Worker Pool + Thin Reactive View**
   - `apps/probio-sim-worker` executes `libngspice` via direct Rust C FFI inside isolated child processes communicating over length-prefixed binary IPC / shared memory. A segfault or infinite convergence hang inside C solver code cannot crash the desktop UI, can be cancelled instantaneously, and enables warm-worker `< 50 ms` interactive tuning plus multi-core parallel Monte Carlo/FMEA/Optimization.
   - `apps/probio-desktop` hosts a **pure-Cargo Tauri v2** OS-native WebView (`WKWebView` / `WebView2` / `WebKitGTK`) serving zero-build native ES modules + `tokens.css` (zero Node.js, zero Bun, zero `node_modules`) to render **Probium UI** with two-layer GPU-accelerated Canvas2D/WebGL canvases.

---

## 3. Probium UI Architecture (4-Zone Docked Workbench)

Probio's desktop interface — **Probium UI** — eliminates cluttered multi-column layouts and modal sprawl in favor of four calm, structured, context-aware zones with KiCad documents at the center:

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│ [Project ▸ sheet.kicad_sch]   [Probe V | I | ΔV | W]   [Split ◫]  [⌘K] [Run] │
├───────────────────┬─────────────────────────────────────┬────────────────────┤
│ SIMULATION        │ [root.kicad_sch] [Waveforms] [+]    │ PROPERTIES         │
│ DASHBOARD         ├─────────────────────────────────────┤ (Context-Sensitive)│
│                   │                                     │                    │
│ ▾ 1. Verification │     Full-bleed Schematic Canvas     │ Selected: M1       │
│   ✓ ERC (0 err)   │   (KiCad lib_symbols vector art)    │ ────────────────── │
│   ! 2 missing     │                                     │ Value:   2N7002    │
│     models [Fix]  │   • Clean colored circular probes   │ Tol:     ±5%       │
│                   │     pinned on wires (V, I, ΔV, W)   │ Rating:  60V/300mW │
│ ▾ 2. Preparation  │   • Subtle .op voltage flags only   │ ────────────────── │
│   Sources (V1,VDD)│   • Single crisp hover card on the  │ SPICE Model        │
│   Probes (3)      │     active component (zero clutter) │ [2N7002_NMOS  ▾]   │
│                   │                                     │ Pin Map: G-1 D-2…  │
│ ▾ 3. Analysis     │     (Or 1-click 50/50 Split View    │                    │
│   ☑ Transient     │      Schematic ◫ Multi-Chart Scope) │ [Sync to KiCad ↵]  │
│   ☐ AC / Bode     │                                     │                    │
│   ☐ Monte Carlo   │                                     │                    │
│   [ ▶ Run ]       │                                     │                    │
│                   │                                     │                    │
│ ▸ 4. Results      │                                     │                    │
├───────────────────┴─────────────────────────────────────┴────────────────────┤
│ ▸ Problems (2)  |  Measurements & Specs (PASS)  |  Solver Console  |  Scrub  │
└──────────────────────────────────────────────────────────────────────────────┘
```

### 3.1 Probium UI Zones
- **Minimal Top Chrome (`38px`):** Project/sheet breadcrumb, quick Probe mode selector (`Select`, `V`, `I`, `ΔV`, `W`, `Virtual Bench`), 1-click **Split View (`◫`)**, `⌘K` Command Palette trigger, and primary emerald **Run** action. Zero cluttered multi-row ribbons.
- **Left Dock — 4-Step Guided Simulation Dashboard (Collapsible):**
  1. **Verification:** Live status checklist (`Parameters`, `Models`, `ERC`, `Circuit Linter`). Clicking any warning focuses that component directly on the schematic for inline resolution.
  2. **Preparation:** Unified editor for stimulus sources (`DC`, `PULSE`, `SIN`, `PWL`, `AC`, `B-Source`), virtual bench elements, and placed probes (`V`, `I`, `ΔV`, `W`) with visibility & color toggles.
  3. **Analysis Setup:** Clean collapsible analysis cards (`OP`, `DC`, `AC/Bode`, `Transient`, `Noise`, `Monte Carlo`, `Tornado/WCA`, `SOA Audit`, `FMEA`, `Curve Tracer`, `RF S-Params`, `Goal-Seek Optimizer`), including toggles for **Real-World Parasitics** and **PCB Trace Parasitics**, each with inline parameters and direct **Run**.
  4. **Results:** Hierarchical run history, pinned baselines, delta comparisons, spec pass/fail badges, and one-click HTML Review Bundle export.
- **Center Stage — Full-Bleed Document Tabs + 1-Click Split (`◫`):**
  - First-class KiCad tabs (`root.kicad_sch`, hierarchical sub-sheets) alongside `Waveforms` (synchronized multi-chart scope), `Instruments` (Bode, FFT, MC/Tornado, SOA, Curve Tracer, Smith Chart, Eye/Digital Bus), and `Lab Notebook`.
  - Any two tabs (typically `Schematic ◫ Waveforms`) can be viewed side-by-side via 1-click Split View with full width on demand.
  - **Restrained Schematic Overlays:** Colored circular probe badges (`V`, `I`, `ΔV`, `W`) pinned neatly to wires/pins, subtle toggleable `.op` stamps, and a **single non-overlapping readout/sparkline card** on the active hovered or selected component. Never clutter unrelated components.
- **Right Dock — Context-Sensitive Properties Inspector (Collapsible):**
  - Adapts automatically to selection:
    - *Component selected:* KiCad properties, live **Bench Knob** tuning slider + E-series snap, tolerance/rating fields, curated/vendor SPICE model picker, interactive visual **KiCad Pin ↔ SPICE Node Pin-Mapper**, fault mode (`NORMAL`/`OPEN`/`SHORT`), and **`Sync to .kicad_sch`** (with diff preview).
    - *Probe selected:* Color, expression, math transform, target chart pane.
    - *Waveform trace/axis selected:* Scale (Lin/Log), range, spec pass/fail band, reference baseline overlay.
    - *Nothing selected:* Active sheet & `probio.toml` testbench settings.
- **Bottom Drawer (Collapsed by Default):**
  - Tabbed utility drawer for `Problems & Linter`, `Measurements & Specs Table` (with `A`/`B` cursor deltas and `▲/▼` baseline diffs), `Solver Console` (with Smart Convergence Rescue), and `Transient Scrubber`.

### 3.2 Dual Workspace Modes (Companion & Standalone)
- **Companion Mode (KiCad Open Side-by-Side):** Dedicates the center stage to the Multi-Pane GPU Scope and Instruments alongside the 4-Step Dashboard and Context Inspector while KiCad Eeschema stays open next to Probio; saving in KiCad triggers live re-sync and optional auto-rerun.
- **Standalone Mode (KiCad Closed / Single-Screen / PR Review):** Opens Probio's built-in read-only KiCad `(lib_symbols)` Interactive Probe Canvas in the center tabs (or 1-click Split View `◫`) for full net probing, Virtual Bench elements, and Bench Knob tuning without launching KiCad.

### 3.3 Probium 5-Plane Visual Altitude System (Planes → Subplanes → Sub-Subplanes)
Every pixel in **Probium UI** lives on a strict, unified 5-plane spatial stack governed by a single Design Tokens source of truth (`tokens.css`: zero magic hex codes, strict `4px` spacing scale, unified radii `4px`/`6px`/`8px`, unified `z-index` layers):
- **Plane 0 — Void Canvas (`#070908`):** The infinite stage (Schematic, Multi-Pane Scope, Instruments).
  - *Subplane 0A (Reference Frame):* Subtle dot grid (`#141A17`), hairline zero-axes, interactive axis gutters.
  - *Subplane 0B (Cached Data Layer):* Embedded KiCad `(lib_symbols)` vectors, anti-aliased `f64` traces, dashed ghost baselines.
  - *Subplane 0C (Dynamic `< 0.5 ms` Overlay):* Circular probe badges (`V`/`I`/`ΔV`/`W`), magnetic cursor rails, translucent on-trace Measurement Ruler, Virtual Bench cut/Tian markers.
- **Plane 1 — Primary Docks (`#0D110F`):** Left 4-Step Dashboard, Right Context Inspector, Bottom Utility Drawer, separated from Plane 0 by a single `1px` structural seam (`#1B2420`) with a `4px` invisible resize sash that illuminates subtle emerald only on hover/drag.
  - *Subplane 1A (Collapsible Section Cards `#111714`):* Dashboard steps and Inspector groups. Collapsed headers MUST display live summary badges (`▸ 1. Verification [2 REQ]`, `▸ 3. Analysis [TRAN 5 ms · AC]`) so collapsing never hides critical state.
  - *Subplane 1B (Field & Item Rows `#151C19`):* Unified label + scrubbable value + inline status pill (`Assumed`, `Unsynced ●`, `10M?`).
  - *Subplane 1C (Micro-Controls `#1B231F`):* Segmented pills (`Lin | Log`), DAW-style Solo/Mute (`S` / `M`), E-series snaps (`E24`/`E96`), pin toggles — uniform `22px` height, `4px` radius, `1px` top-edge rim highlight (`rgba(255,255,255,0.04)`).
- **Plane 2 — Floating Canvas HUDs (`#121815` @ 92% + `1px` rim):** Bounded, non-obstructive overlays — Single-Focus Active Component Card (V/I/W + mini sparkline), optional Compact PiP Scope (full-schematic mode), Zoom/Fit mini-pill (`100% · Fit`), and Pin-Any-Metric Watch Strip (`24px` top subplane with tabular digits + `40px` sparklines).
- **Plane 3 — Transient Popovers & Radial Wheels (`#161D1A`):** `Q` Radial Probe Wheel, inline Model Picker, inline formula preview, object-aware context menu. Dismisses cleanly on `Esc` or click-outside.
- **Plane 4 — High-Focus Gates (`#18201C` + subtle scrim):** Reserved strictly for `⌘K` Command Palette, **KiCad Diff Preview before `Sync to KiCad`**, and Blocking Pre-Flight Parameter Resolution.

### 3.4 Universal Cross-Plane Interaction Grammar & Tactile Craft
Every detail below runs at 60 FPS with `0%` idle CPU using pure CSS precision, crisp vectors, and two-layer cached canvases:
- **Universal Cross-Plane Hover Link:** Hovering any component or net anywhere (Verification warning, Probe list, SOA Stress BOM row, Waveform legend, Schematic, Lab Notebook `{{metric}}` token, or KiCad) highlights it across every other visible plane simultaneously.
- **Universal Double-Click = Fit / Reset / Focus:** Double-click canvas → Fit view; double-click X/Y axis gutter → Auto-fit that axis; double-click dock sash → Reset default proportion; double-click Bench Knob → Reset to KiCad nominal; double-click Warning/SOA row → Pan & spotlight component.
- **Universal Modifier & Escape Discipline:** `Space + Drag` pans any canvas; `⌥` activates precision/free-glide everywhere (`0.1×` vernier on scrubbable inputs, free cursor glide, differential probe second click); `⇧` activates coarse/multi-select/axis-lock (`10×` step, multi-select, orthogonal pan); `Esc` peels back strictly one plane at a time (Popover → Radial Menu → Active Probe Tool → Selection → Clear Isolation).
- **Typography & Engineering Micro-Formatting:** Clean sans (`SF Pro` / `Inter`) for UI chrome; monospace (`JetBrains Mono` / `SF Mono`) with `font-variant-numeric: tabular-nums` for every numeric readout, axis tick, and delta. Render authentic engineering symbols (`µF`, `kΩ`, `±1%`, `180°`, `Δt`, `1/Δt`, true minus `−3.24 V`) with thin value-unit spacing; reserve Surgical Emerald (`#00E676`) strictly for active focus, Run CTA, active probes, and PASS indicators.
- **Precision Scrubbable Inputs & Inline Math:** Drag/scroll numeric fields (`1%` default, `⇧` `10×`, `⌥` `0.1×`, `E` E24/E96 snap), evaluate inline engineering math (`5V / 20mA`), and display quiet inline `10M → 10 Meg` fix pills.
- **Multi-Pane Scope Choreography & DAW Controls:** Auto-split `V`, `I`, and `W` onto synchronized stacked sub-panes; drag any trace chip to a pane's right edge to attach a color-coded **Secondary Right Y-Axis**; per-trace/probe **Solo (`S`) & Mute (`M`)** buttons; axis-gutter zoom/pan; magnetic `A`/`B` cursors + translucent on-trace Measurement Ruler; non-blanking `55%` dim refresh with `2px` emerald progress hairline.
- **Quiet Unsynced-to-KiCad Discipline & Design Snapshots:** Locally tuned values display a subtle amber dot (`4.7 kΩ ●`) with a calm `[Review Diff & Sync]` footer pill showing exact `.kicad_sch` line diffs before writing. **`⌘⇧S` Design Snapshots** save lightweight experimental checkpoints in `.probio/` with hover ghost-trace previews in Step 4 (`Results`).
- **Interactive Breadcrumbs, Drag-and-Drop, Inline Feedback & Status Rail:** Clickable top-bar hierarchical sheet breadcrumbs with per-sheet health dots; actionable empty-state callouts (`No AC data yet · [Enable & Run AC ↵]`); drag-and-drop `.kicad_pro`/`.kicad_sch`, vendor `.lib`/`.mod` (auto-opens Pin-Mapper), and bench `.csv`/`.wav`; click-to-copy inline `✓ Copied` micro-pills + **`Copy Telemetry Card`** dark PNG clipboard export; `22px` bottom context status rail (live worker pool status, live cursor gesture hint, pre-run size estimate, Companion/Standalone & Reduced Motion toggles); 5-second welcome state with 3 built-in real-world demos.
- **Oscilloscope Trigger Lock, Timeline Bookmarks & Drag-to-Compose Math:** Hardware-style **Trigger Lock** with subtle emerald phosphor persistence (`100%` newest → `15%` older cycles) for spotting switching jitter and sub-harmonic drift; auto-detected clickable **X-Ruler Region Bookmarks** (`[Startup]`, `[Peak Overshoot]`, `[Steady-State]`, `[SOA Peak]`); drag-to-compose math chips (drop trace `V(/vout)` onto `I(M1)` with `×`/`−`/`/` for automatic unit propagation and window energy integration); automatic `f₀..5f₀` FFT harmonic `-dBc` pins and toggleable CISPR/FCC EMC conducted-emissions limit masks.
- **DC Bias Map, Probe Magnet & Signal-Flow Spotlight:** Press `B` to toggle compact `9px` transistor/diode operating-region pills (`SAT`/`LIN`/`CUT`/`FWD`/`REV` color-coded emerald/amber/red); `12px` **Probe Magnet** snapping with live pre-click node preview (`V(/vout) = 3.31 V`); press `F` to spotlight forward signal paths or high-`di/dt` switching return loops while dimming unrelated subcircuits to `20%`.
- **1-Key Workspace Presets, Run Diffs, Live SOA Derating & Publication Export:** Single-key workspace presets (`1` Schematic Focus, `2` Split Lab `50/50`, `3` Scope Focus, `4` Verification Matrix, `⌘\` full-bleed **Zen Scope Mode**); automatic 1-line "What Changed?" parameter/spec diff captions under every run in Step 4 (`Results`); instant **SOA Derating Preset Switcher** (`Commercial 100% | Industrial 80% | Hi-Rel 50%`) recalculating margins without re-running SPICE; 1-click **`Obsidian Dark` vs. `Crisp Paper White`** vector export (`SVG`, `PNG`, `CSV`, Touchstone `.s2p`); atomic crash-safe workspace restore (`.probio/ui-state.json`).
- **Scope Precision & Review Micro-Polishes:** **Locked-Decade Y-Axis Mode** (`Auto SI` vs. `Lock Scale`, e.g., lock to `mV` while scrubbing Bench Knobs so scales never jitter across decades); **On-Waveform Annotation Pins** (`#1 48 MHz ringing — add 10 Ω gate R`) exported directly into HTML Review Bundles & Lab Notebook; **Precision Keyboard Cursor Stepping** (`←`/`→` 1 sample, `⇧←`/`⇧→` 10 samples, `⌥←`/`⌥→` jump next peak/trough/edge); **1-Click "Copy As..."** (Markdown table, LaTeX tabular, CSV, SPICE `.meas` snippet) on any measurement or Stress BOM view.

### 3.5 Probium Interaction Choreography Specification (Hover / Click / Drag / Timing)
Every interactive surface obeys one deterministic choreography contract:
- **Schematic Canvas (`Plane 0`):**
  - *Hover Wire/Net:* Instant (`0 ms` Layer 1) `2px` emerald net illumination across all connected segments + cross-highlight in Waveform legend + floating `10px` pill (`VIN · 5.00 V`); stationary `180 ms` hover reveals `96×28px` mini-sparkline if transient data exists.
  - *Hover Component Body:* `1px` emerald symbol outline + **Single-Focus Active Component Card** (`Plane 2`) placed in the clearest open quadrant via collision avoidance (never blocking pins).
  - *Hover Pin:* Pin dot expands (`3px → 5px` emerald ring) showing pin name/number, mapped SPICE node, and branch current arrow (`+ → −`).
  - *Click:* Component click commits selection (hover never steals committed selection); wire click in `V` mode (or `⌥+Click` in Select) drops circular colored `V` probe; pin click in `I` mode drops directional `I` clamp; `ΔV` mode draws a live dashed emerald arc from Net A to Net B before committing.
  - *Double-Click:* Value text opens borderless in-place inline editor (`↵` local sim + amber unsynced dot, `⌥↵` sync to KiCad, `Esc` cancel); empty space fits schematic with `10%` margin.
  - *Right-Click (Object-Aware):* Tailored actions for Wire (`Probe V`, `Diff ΔV`, `Virtual Cut / Tian Probe`, `Signal Path`, `Copy Net`), Component (`Probe I/W`, `Edit Value`, `Bench Knob`, `Model & Pin Map`, `Fault`, `Compare Substitutes`, `Sync to KiCad`, `Highlight in KiCad`), and Empty Space (`Fit`, `DC Bias Map`, `.op Stamps`, `Run`).
- **Multi-Pane Oscilloscope (`Plane 0`):**
  - *Hover Plot Area:* Synchronized hairline vertical crosshair spans all stacked panes simultaneously with color-matched curve dots and live legend column updates (no giant tooltip obscuring traces).
  - *Hover Trace Curve (`≤ 6px`):* Thickens to `2px`, dims unrelated traces to `25%`, highlights matching schematic probe, shows compact inline readout tag.
  - *Axis Gutters & Zoom:* Explicit `ns-resize` / `ew-resize` cursors; plot scroll zooms X centered under cursor; `⇧+Scroll` or Y-gutter scroll zooms Y only; drag Y-gutter pans Y; double-click axis auto-fits that axis; translucent box zoom maintains a zoom history stack (`Esc`/Back pops zoom); `A`/`B` cursor top handle pills accept typed exact timestamps.
  - *Legend Trace Chips:* Quiet at rest; hover reveals `S`/`M`/`×` with zero layout shift (`CLS = 0`); click color dot opens compact 8-swatch jewel popover; drag chip reorders panes, snaps to pane right edge for Secondary Right Y-Axis, or drops onto another chip to compose math.
- **Docks, Controls & Micro-Timing (`Plane 1` & `Subplanes 1A–1C`):**
  - *Resize Sashes:* `4px` invisible hit zone over `1px` seam; `120 ms` hover intent delay before illuminating subtle emerald; dragging below `160px` magnetically snap-collapses dock into a `28px` edge tab; double-click resets default width.
  - *Bench Knobs & Inputs:* `ew-resize` scrub affordance on numeric labels; Bench Knob sliders display a subtle notch + gentle magnetic detent at the original KiCad nominal value (double-click resets to nominal).
  - *Headers, Clicks, Focus & Tooltips:* Whole-row clickable collapsible card headers; instant `< 60 ms` hover luminance step + tactile press settle; crisp `1.5px` emerald focus ring strictly on keyboard `:focus-visible` (never after mouse clicks); `450 ms` initial tooltip delay with `0 ms` warm-cascade switching across adjacent toolbar buttons (`Title · hint · [Shortcut]`).
  - *Zero Modal Spam & Zero Layout Shift (`CLS = 0`):* Never ask `"Are you sure?"` for reversible actions (universal `⌘Z` Undo covers probes, faults, and edits); reserve confirmation gates strictly for external disk writes (**KiCad Diff Preview**); reserve fixed geometry for all tabular numbers, status pills, and hover action icons so nothing ever jitters or reflows during interaction.

### 3.6 Optical, Input & Micro-Interaction Polish Invariants
- **Spring-Loaded Hold Keys:** Tapping `V`/`I`/`D`/`B`/`M` toggles the mode persistently; holding (`> 200 ms`), acting once, and releasing snaps straight back to `Select` (or hides the peeked DC Bias Map / Measure Ruler) with zero mode-switching fatigue.
- **Native Trackpad vs. Mouse-Wheel Intelligence:** Automatically distinguishes laptop two-finger pan + pinch-to-zoom from discrete external mouse-wheel zoom-under-cursor without manual configuration.
- **Aiming-Triangle Hover Corridor (`150 ms`):** Diagonal pointer travel from a parent context-menu item into its submenu — or from a hovered component into its floating Card's inline action pill — uses a geometric safe-triangle grace corridor so overlays never collapse mid-diagonal.
- **Device-Pixel-Snapped Crisp Hairlines:** Snap every canvas grid dot, axis spine, cursor rail, and `1px` seam to physical pixel coordinates (`round(x * dpr) + 0.5`) for razor-sharp rendering on both `1×` 1080p and `2×`/`3×` HiDPI displays.
- **Zoom-Adaptive Schematic LOD:** `< 35%` hides tiny pin/value noise to read as a crisp block diagram (preserving major net labels, probe badges, and SOA halos); `35%–140%` displays refdes, values, and probes; `> 140%` reveals pin numbers, SPICE node names, and fine branch currents.
- **Sub-Millisecond Label Collision Solver (`< 0.2 ms`):** Greedy quadrant nudger separates clustered `.op` stamps and probe badges around dense IC pins with clean `1px` leader ticks so two labels never overlap.
- **Partial Waveform Retention on Cancel:** Simulations exceeding `300 ms` show live simulated progress (`t = 1.82 ms / 5.00 ms`) + `< 10 ms` worker kill (`Stop ⎋`) and allow plotting partial captured data instead of discarding progress.
- **Smart Context Paste (`⌘V`):** Pasting raw `.model`/`.subckt` text with a component selected opens the Pin-Mapper pre-loaded with that model; pasting comma-separated values (`10k, 22k, 47k`) into a sweep field creates clean removable value chips.
- **Unified Native Titlebar & Multi-Monitor Safety:** Merge the `38px` Probium top bar directly with native macOS traffic lights / Windows caption controls (zero wasted double titlebar); clamp restored window bounds onto currently connected displays so unplugging an external monitor never strands Probio off-screen, and throttle background watchers cleanly when unfocused.

### 3.7 Per-Screen & Control-Level Micro-UX Specification
- **Top Chrome & Document Tabs (`Plane 1`):** Drag any tab onto the right half of Plane 0 to snap directly into 50/50 Split View (translucent drop preview); middle-click closes; double-click italic preview tab pins; `4px` live status dots (fresh emerald, stale amber, fail red, active running ring); `[ ▶ Run | ▾ ]` split-button morphs in-place (`CLS = 0`) into crimson-bordered `■ Stop` with inner fill progress; active probe button previews a tiny dot of the **next trace color** to be placed.
- **Left Dock — 4-Step Dashboard (`Subplanes 1A–1C`):**
  - *Step 1 (`Verification`):* Clicking a missing-parameter row spotlights the component and focuses its Inspector `Value` box pre-selected; pressing `↵` commits and auto-advances focus to the next missing part (**Zero-Mouse Fix Chain**).
  - *Step 2 (`Preparation`):* Each source row displays a `36×14px` live vector waveform glyph (DC/PULSE/SIN/PWL); clicking pops a compact `Plane 3` inline stimulus editor with live preview.
  - *Step 3 (`Analysis Setup`):* Hovering any analysis card reveals a single-analysis `▶` button; hovering Transient stop/step shows live cycle/point/memory estimates alongside an `Auto` (`min_edge / 20`) timestep pill.
  - *Step 4 (`Results`):* Hovering any past run (`100 ms` debounce) temporarily ghost-overlays its curves on the live Scope; `Pin` locks the baseline; double-click renames inline.
- **Right Dock — Context Inspector (`Subplanes 1A–1C`):** Sticky component identity header (`M1 [NMOS] 2N7002 ●`) during scroll; drag-to-wire visual KiCad↔SPICE Pin-Mapper with 1-click `[Auto-Match]`; Bench Knob range bracket toggle (`×10 Log | ±20% Fine | Custom`) with live primary-metric delta directly beneath the slider; auto-hiding `32px` amber-rimmed `Sync to KiCad` footer appearing only when local edits diverge from `.kicad_sch`.
- **Bottom Drawer (`22px` Rail):** Polite status badges (never hijacks viewport automatically on error); **Inline Spec Margin Sparkbars** (`[━━━●━━|━━━] 68% margin`) with inline bound editing and `Changed Only` filter; structured Solver Console with clickable refdes/net tokens; A–B looped Transient Scrubber synchronized across Scope and Schematic.
- **Instrument Canvases:** Bode auto-draws `0 dB` (`f_c`) & `−180°` (`f_180`) stability gap arrows with synchronized Magnitude/Phase hairlines; Tornado bar hover highlights schematic component and clicking any Monte Carlo histogram outlier loads that exact random seed's waveform into the Scope; clicking any SOA Stress BOM row jumps the Scope directly to peak stress timestamp (`Cursor A` snapped to peak); Curve Tracer hover shows local `gm`/`ro`/`β`/`Rds(on)` plus circuit Load Line & Q-Point.
- **Command Palette (`⌘K`), `?` Sheet & Empty States (`Plane 4`):** Empty-query `⌘K` ranks recent actions, failing specs, and active components first with inline `.op` status previews; `?` shows a context-aware 2-column shortcut sheet prioritizing the focused plane; every empty panel displays a 1-line next action with a clickable starter pill (`[Auto-Probe Outputs ↵]`).

### 3.8 Subscreen & Microelement Choreography
- **KiCad Diff & Sync Gate (`Plane 4`):** Minimal contextual diff (±3 lines around changed `(symbol ...)` properties only) with per-component checkboxes for selective sync (updates live at `0 ms`), clickable `.probio.bak` path pill, and a 10-second `[Restore Backup]` undo pill on the bottom status rail after write.
- **Model Picker & `.lib` Importer (`Plane 3`):** Arrow/hover live preview of key electrical ratings + compact `120×50px` static `Id–Vds` curve; fuzzy spec search (`"nmos 60v 2a"`, `"schottky 40v"`) alongside MPN search; hovering `.subckt` node names highlights matching `.lib` lines and pulses corresponding Pin-Mapper nodes.
- **Interactive Visual Pin-Mapper (`Subplane 1B`):** Magnetic emerald bezier latching (`16px` radius), click-to-swap / drop-to-swap (zero dangling pins), and column-header hover peeking the raw vendor `.SUBCKT` pin-order comment block.
- **Inline Visual Stimulus Editor (`Plane 3`):** Direct-manipulation waveform vertices inside the `260×90px` `PULSE`/`SIN`/`PWL` preview (drag `V_on`, `t_rise`, period live), `Freq ↔ Period` linked pair, and paste-friendly two-column CSV PWL table with row-to-vertex spotlighting.
- **Netlist & Scratch Deck Tab (`Plane 0`):** Bidirectional line ↔ schematic highlight + click-net highlighting, auto-folded multi-line `.subckt` model blocks (`▸ .subckt ... (142 lines)`), and explicit amber `Scratch Mode (Detached)` pill with 1-click `[Reset to KiCad Netlist]`.
- **Living Lab Notebook (`Plane 0`):** `{{` live metric autocomplete chips updating after every run (hover spotlights Schematic & Scope), plus `/plot` embedded live vector mini-charts carried intact into HTML Review Bundles.
- **Datasheet Curve Digitizer (`Plane 3/4`):** `84px` circular `4×` pixel loupe tracking cursor for axis/point calibration + live fitted emerald curve overlay with real-time RMS error (`Fit err: 0.8%`) and draggable control points.
- **Universal Microelements:** Sliding `100 ms` GPU `translateX` segmented pills (instant in Reduced Motion); custom `14×14px` obsidian checkboxes (with `−` tri-state) eliminating OS checkboxes; `6px` ghost scrollbars visible only on dock hover/scroll; middle-ellipsis truncation (`/power…gate_drv_hs`) preserving signal suffixes with inline hover expansion; unified `18px` pill anatomy (`10%` fill / `30%` border); strictly toast-free feedback (single quiet `22px` status-rail slot + inline `✓ Copied` flashes).

### 3.9 Quick-Change, Drag-and-Drop & Hover Timing Matrices

#### 3.9.1 Quick-Change Values on the Fly (`< 1 s`, Zero Dialogs)
1. **`⌥ + Scroll` Directly Over Schematic Value Text:** Steps cleanly through E24 standard values (`⌥⇧ + Scroll` jumps full decades) and triggers warm-worker live re-sim (`< 50 ms`).
2. **Double-Click Schematic Value Text:** Borderless inline editor (`4.7k` or `5V/20mA`; `↵` local sim + amber `●` unsynced dot; `⌥↵` sync to KiCad).
3. **Horizontal Drag-Scrub on Any Numeric Label:** `1%` default, `⇧` `10×` coarse, `⌥` `0.1×` fine vernier, tap `E` for E24/E96 snap.
4. **Pinned Multi-Part Bench Knob Strip (`Plane 2`):** Pin 1–4 knobs over the Scope to tune multiple components simultaneously with magnetic nominal detents.
5. **Fast Command-Bar Override (`⌘K`):** `⌘K` → `R1 4.7k` → `↵` edits and re-sims without touching the mouse.

#### 3.9.2 Drag-and-Drop Matrix
| Drag Source | Drop Target | Action & Preview |
|---|---|---|
| OS `.kicad_pro` / `.kicad_sch` | Anywhere on Probio window | Translucent emerald overlay → opens project |
| OS `.lib` / `.mod` / `.cir` | Component (Schematic) or Inspector | Imports model & opens pre-loaded visual Pin-Mapper |
| OS `.csv` (bench) / `.wav` | Any Oscilloscope Pane | Auto-aligns trigger edge & overlays dashed bench trace |
| OS Datasheet `.png` / `.jpg` | Inspector Model Card or Digitizer | Opens Datasheet Curve Digitizer with `4×` loupe |
| Document Tab | Right half of Center Canvas | Translucent 50% emerald drop zone → snaps 50/50 Split View |
| Document Tab | Tab Bar | Reorders document tabs |
| Waveform Trace Chip | Middle of another Scope Pane | Moves trace & auto-rescales Y |
| Waveform Trace Chip | Right edge (`24px` strip) of Pane | Attaches color-coded Secondary Right Y-Axis |
| Waveform Trace Chip | Onto another Trace Chip | Compact `× − / +` chooser → unit-aware derived math trace |
| Probe Row (Dashboard Step 2) | Probes List | Reorders probe & matching Scope legend |
| Component (Schematic/Inspector) | Bench Knob Strip (`Plane 2`) | Pins live logarithmic tuning knob |
| Component (Schematic/Dashboard) | Substitute Shootout Card | Adds part as side-by-side comparison baseline |
| KiCad Pin (Pin-Mapper) | SPICE Node (Pin-Mapper) | Magnetic `16px` bezier latch; drop on occupied node swaps cleanly |
| Measurement Metric | Top Watch Strip (`Plane 2`) | Pins tabular readout + `40px` sparkline |
| Measurement Metric / Scope Pane | Living Lab Notebook | Inserts live `{{metric}}` chip or `/plot` vector chart |
| Stimulus Preview Vertex | Inside `260×90px` Stimulus preview | Direct-manipulates `V_on`, `t_rise`, or period |
| Cursor Rail `A`/`B` or Dock Sash | Horizontal / Vertical | Magnetic peak/edge snap (`⌥` free); sash `< 160px` snap-collapses to `28px` edge tab |

#### 3.9.3 Hover Properties & 3-Tier Timing Matrix (`CLS = 0`)
| Hover Target | Timing | Response |
|---|---|---|
| Schematic Wire / Net | `0 ms` · `180 ms` | `2px` emerald net glow + Scope legend highlight + `10px` pill (`VIN · 5.00 V`); at `180 ms` reveals `96×28px` sparkline |
| Schematic Component | `0 ms` · `120 ms` | `1px` emerald outline; at `120 ms` Single-Focus Card opens in clearest quadrant (`150 ms` aiming-triangle corridor) |
| Schematic Pin | `0 ms` | Dot grows `3px → 5px` emerald ring + pin name, SPICE node, `+ → −` branch current |
| Schematic Value Text | `0 ms` | `1px` dotted emerald underline signaling inline edit / `⌥+Scroll` E24 stepping |
| Probe Badge (`V`/`I`/`ΔV`) | `0 ms` · `120 ms` | Scope curve thickens (`2px`), others dim (`25%`); quiet `×` appears after `120 ms` |
| Scope Plot Area / Trace Curve | `0 ms` | Synchronized crosshair across all panes + curve dots; within `6px` thickens curve (`2px`) + inline tag |
| Scope Legend Chip | `0 ms` | Isolates trace (`100%` vs `25%`), glows schematic net, reveals `S`/`M`/`×` in reserved width (`CLS = 0`) |
| Axis Gutters (Y / X) | `0 ms` | `ns-resize` / `ew-resize` cursor + `+3%` gutter luminance lift |
| Step 1 Warning / SOA Row | `0 ms` | Spotlights schematic component & pulses Scope peak timestamp marker |
| Step 3 Analysis Card | `0 ms` | Reveals single-analysis `▶` micro-button; `Stop/Step` hover shows cycle/MB estimate |
| Step 4 Past Run Row | `100 ms` debounce | Temporarily ghost-overlays run curves on live Scope; clears on mouse-off |
| Inspector Numeric Label | `0 ms` | `ew-resize` cursor + scrub micro-arrows |
| Pin-Mapper Node / Model Row | `0 ms` | Highlights matching `.subckt` node in `.lib` preview & illuminates bezier wire |
| Dock Resize Sash (`4px` hit zone) | `120 ms` intent | `1px` seam brightens to subtle `2px` emerald glow |
| Collapsed Header / Truncated Path | `0 ms` | `+4%` lift; middle-ellipsis path expands full path inline |
| Lab Notebook `{{metric}}` Pill | `0 ms` | Spotlights source component/net on Schematic & peak timestamp on Scope |
| Toolbar Icon Buttons | `450 ms` cold · `0 ms` warm | `Title · hint · [Kbd]` tooltip with instant warm-cascade across neighbors |
| Empty Space / Idle | — | Strictly `0%` CPU, zero timers, zero repaints |

### 3.10 Edge-Case Ergonomics & Deep Bench-Instrument Craft
- **Multi-Select Bulk Editing (`⇧+Click` / Marquee Box):** Selecting multiple components switches the Inspector cleanly to `N <Class> selected` (shared values displayed, differing fields shown as subtle italic `Mixed`); editing Tolerance, Rating, or ESR updates all selected parts in one atomic `⌘Z` Undo step and one grouped KiCad Diff hunk.
- **External KiCad Conflict Resolution Banner:** If a locally unsynced Probio edit (`R1 = 4.7 kΩ ●`) collides with an external KiCad save (`R1 = 6.8 kΩ`), Probio never silently overwrites either side — a non-blocking `28px` top banner offers `[Use KiCad] [Keep Probio] [Diff]`.
- **Active Plane Keyboard Focus Indicator:** A subtle `1px` emerald top hairline marks whichever plane currently owns keyboard focus (`Schematic` vs. `Scope` vs. `Inspector`); typing inside text inputs never triggers single-key canvas shortcuts, and `Esc` returns focus cleanly to the canvas.
- **Context-Scoped Floating Find (`⌘F`):** Drops a sleek `28px` find bar anchored to the top-right of the active plane (`Plane 2`) — finds and pans to components/nets in Schematic (`3 / 7`, `↵`/`⇧↵`), filters traces live in Scope, and searches Netlist/Console lines.
- **Minimal 4-Section Settings (`⌘,`) + Visual Keybinding Remapper:** Four focused tabs (`Engine & KiCad`, `Defaults & E-Series`, `Density & Motion [Compact | Cozy | Reduced Motion]`, `Keybindings`) with click-to-record shortcut binding and instant conflict detection.
- **DAW-Style Waveform Overview Navigator (`14px` Subplane 0A Strip):** Full-timebase silhouette of the primary trace directly above the X-ruler with a draggable emerald viewport window (drag body = pan, drag edges = stretch zoom) plus `2px` red tick marks pinpointing SOA spikes and spec failures across the entire run.
- **Fullscreen Scope "Schematic Peek" (`350 ms` Legend Hover):** In fullscreen Scope (`3` / Zen mode), hovering a legend trace chip for `350 ms` opens a `180×120px` cropped schematic cutout beside the chip with that exact net glowing emerald — zero tab switching required.
- **1–2–5 Engineering Grid Choreography:** Waveform axes strictly snap to clean `1 · 2 · 5` steps (`100 mV`, `200 mV`, `500 mV`) with `#1C2621` major hairlines and `#111714` minor subdivisions fading in cleanly as zoom deepens.
- **Before/After Wipe Curtain (`W` Key):** With a baseline run pinned, `W` activates a draggable vertical emerald wipe bar across Waveforms or Bode (`Left = Baseline`, `Right = New Run`).
- **Zero-Travel Selection Micro-Bar (`Plane 2`):** Selecting a component on the schematic floats a `20px` action pill `8px` above its bounding box (`[V] [I] [W] [Knob] [Fault]`) right next to the cursor.
- **Multi-Marker X-Ruler Pins (`M1`, `M2`, `M3`):** Clicking the X-ruler drops named event pins (`Turn-On`, `Peak`, `Settled`) with live `Δt` bridges drawn cleanly between adjacent markers along the ruler.
- **Reactive Trace Change Cue & Git Branch Pill:** Scrubbing a Bench Knob applies a crisp 1-frame highlight cue to traces shifting `> 0.5%` (omitted in Reduced Motion); when the KiCad folder is a Git repo, a quiet `18px` branch badge (`⎇ main`) sits beside the top project breadcrumb.
- **Physical Red/Black Lead Drag-to-Differential-Probe:** In Voltage Probe mode, pressing and holding on Net A (red `+` lead), dragging directly to Net B (black `−` lead), and releasing drops a paired `V(A) − V(B)` differential trace in one gesture without switching modes.
- **Sweep / Monte Carlo Step Spotlight Scrubber:** Pressing `↑`/`↓` or dragging the compact `Step k / N · R1 = 4.7 kΩ` pill on the Scope spotlights one single curve at a time while dimming the remaining family curves to `15%`, locking cursors and measurements to that exact step.
- **One-Click Align Edges to `t = 0` & `Zoom A↔B`:** Aligns multi-run or bench-scope traces to their `50%` rising/falling edge at `t = 0` for nanosecond rise/overshoot comparison; a micro-button on the `Δt` cursor bridge (`[Zoom A↔B]`) snaps the viewport tightly to `[t_A .. t_B]`.
- **Saved Scope View Presets (`probio.toml`) & 2D Shmoo Cross-Section Slicer:** Persist named multi-pane layouts, axis scales, math expressions, and cursor sets (*"Startup Inrush"*, *"Switching Ringing"*, *"Loop Bode"*) cleanly in `probio.toml`; hovering or clicking any cell on a 2D `Temp × Vdd` heatmap draws live horizontal and vertical 1D slice curves along its edges.

### 3.11 Probium Cohesion Architecture (The 10 Unifying Laws)
Every interaction across §§3.1–3.10 is governed by ten shared primitives and laws so the entire workbench feels milled from one design system:
1. **Universal `SignalChip` Primitive:** Probe badges, Scope legend items, Dashboard rows, Watch Strip tiles, SOA BOM rows, Spec rows, Run Diff entries, and Lab Notebook `{{metric}}` pills are all instances of one `SignalChip` primitive with identical physics everywhere: left `6px` color dot (click recolors across all planes), middle identity (hover isolates/highlights across all planes, click selects in Inspector), right `tabular-nums` value (click copies with inline `✓ Copied`, `⌥+Scroll` steps E24 on component chips), and whole-chip dragging onto any valid target.
2. **Unified `CoordinateSpine` (`Subplane 0A`):** Playhead, `A`/`B` cursors, `M1..M3` event markers, auto-bookmarks (`[Startup]`, `[SOA Peak]`), the `14px` DAW Overview Navigator, SOA red ticks, and Before/After **Wipe Curtain (`W`)** share one coordinate spine and one MVU focus command (`FocusTimestamp + SnapCursorA + SpotlightComponent`). The Wipe Curtain (`W`) operates uniformly across Transient Waveforms, Bode, FFT, and the Schematic Thermal/Bias Map (baseline on left, new run on right).
3. **"Rule of One" Morphing Focus Card (`Plane 2`):** At most **one** floating `Plane 2` card exists on the canvas at any instant. Hover (`120 ms`) opens the compact read-only Focus Card; clicking the component locks that *exact* card and unfurls its `22px` bottom action strip (`[V] [I] [W] [Knob] [Fault]`) in place; clicking `[Knob]` expands the inline logarithmic slider inside that same card; `Esc` peels back one stage at a time (`Knob → Locked Card → Dismissed`).
4. **Strict 4-Color Semantic Grammar:** Across all 5 planes with zero exceptions: **Surgical Emerald (`#00E676`)** = Live / Active Focus / PASS / Synced; **Warm Amber (`#F59E0B`)** = Diverged from KiCad / Experimental / Assumed / Caution (`SOA 80–99%`); **Crisp Crimson (`#EF4444`)** = Hard Fault / Blocking / FAIL / `SOA ≥ 100%`; **Dashed Ghost Slate (`45%`)** = Pinned Reference Baseline / KiCad Nominal.
5. **Left → Center → Right → Bottom Gravity Flow:** Left (`Dashboard`) controls intent & setup and focuses Center + Right; Center (`Canvas`) drives visual exploration and updates Right + Bottom; Right (`Inspector`) tunes values/models and updates Center immediately (non-blanking `55%` dim) plus PASS/FAIL in Left & Bottom; Bottom (`Drawer`) holds verification tables/console and jumps Center + Right directly to any failing spec, peak SOA timestamp, or convergence node.
6. **Unified Motion Rhythm ("Damped Instrument Physics"):** Every UI transition across all 5 planes shares strictly three quantized durations (snapping to `0 ms` in Reduced Motion): `50 ms` Snap (hover lift, press settle, border focus, Layer-1 net glow, crosshair), `110 ms` Glide (`cubic-bezier(0.2, 0, 0, 1)` — segmented pill slide, Focus Card `[Knob]` unfurl, collapse chevron, sash emerald glow), and `180 ms` Camera (schematic pan-to-spotlight). Zero bouncy/springy easing anywhere.
7. **Universal `EngineeringInput` Primitive:** Every editable value box (Schematic inline editor, Inspector Value/Tol/Rating, Transient Stop/Step, Stimulus Amp/Freq, Spec Min/Max, Cursor timestamp handle, Sweep values) is one shared primitive natively supporting SI suffixes (`4.7u`, `2.2Meg`), inline math (`5V/20mA`), horizontal label drag-scrub (`1%` / `⇧ 10×` / `⌥ 0.1×`), `↑`/`↓` stepping, `E` E24/E96 snap, quiet `10M → 10 Meg` pitfall pills, `Esc` revert, and amber `●` unsynced dots.
8. **Architectural Seam Alignment (`4px` Optical Grid):** Top unified titlebar = `38px`; Left Dock header, Center Document Tab strip, and Right Inspector sticky header share an identical `32px` height so a single unbroken `1px` hairline seam spans the entire window without stair-steps; Top Watch Strip and Bottom Status Rail match at `22px`; all list/table rows share a uniform `26px` (`Compact`) or `30px` (`Cozy`) cadence.
9. **Seamless Mode Continuity:** Switching Companion ↔ Standalone, Workspace Presets `1`–`4`, or `⌘\` Zen Mode preserves selection, probes, cursors, Bench Knobs, and center viewport anchor (resizing or splitting keeps canvas center points pinned).
10. **Universal `⌥`-Hover Formula X-Ray:** Holding `⌥` while hovering any derived or assumed metric (`[Assumed]`, `SOA 94%`, `PM 62.4°`, `Spec Margin 68%`, `THD 0.04%`, `{{Vpp(/vout)}}`) peeks a crisp 1-line monospace X-Ray pill showing the exact formula, inputs, and timestamp behind the number.

### 3.12 Flagship Instrument & Verification Micro-Interaction Choreography
- **Switching-Circuit Time-Domain FRA (`FR-SIM-09`):** Drop inline `⟳ FRA Probe` on feedback loop wire without mutating `.kicad_sch`; parallel worker points plot live left-to-right on Bode (`14 / 24 pts`); clicking any Bode dot opens a `Plane 3` sine-correlation mini-scope (`V_a(t)` vs. `V_b(t)`) to verify linearity; points with `> 10%` THD or `< 15 dB` SNR flag amber with 1-click single-point retry (`[Retry @ 5 mV ↵]`); supports stepped `Vinj(f)` tables via `EngineeringInput`.
- **Electro-Thermal `Tj(t)` (`FR-SIM-10`):** Inspector Thermal card (`Off | RθJA | Foster/Cauer Z_th(t)`) with package presets (`SOT-23`, `SO-8`, `DPAK`, `TO-220 + Heatsink`) and scrubbable `T_ambient`; probing `T(M1)` opens a coupled `°C` Scope sub-pane with dashed crimson `Tj_max` ceiling and live `P / Tj / Rds(on)` crosshair readout; `dTj/dt > 0` runaway flags crimson and pushes `Tj_peak` to KiCad PCB via `probio-kicad-plugin`; `⌥`-hover X-Ray breaks down `Tamb + ΔTj-c + ΔTc-s + ΔTs-a`.
- **PVT Corner Matrix (`FR-SIM-11`):** Tag-chip corner builder (`Process × Supply × Temp`) with live corner count & runtime estimate and per-cell mute toggle; interactive Pass/Fail Grid (`Specs × Corners`) with `★ Worst` badges; hover cell (`0 ms`) isolates that corner's Scope curve; click cell pins corner waveforms & Inspector operating point; click spec row header opens sorted best→worst bar ranking.
- **Measurement-vs-Parameter Plotting (`FR-DSP-02`):** Create via `+ Plot Metric vs. Param` or drag any Measurement row onto a Sweep tab; hover point shows readout + `100 ms` ghost-preview of underlying transient waveform; click point jumps Scope straight to that exact sweep step; auto-pins peak sweet-spot diamond, shades spec bands, overlays baseline ghost curves, and supports `W` Wipe Curtain.
- **Magnetic `B–H` Core Hysteresis (`FR-SIM-12`):** Inspector Core card (`Ideal | Nonlinear Chan/J-A`) with ferrite/powdered-iron presets and live air-gap (`lg`) Bench Knob; `B–H` canvas renders directional arrowheads, cycle-age shading (amber startup excursion → emerald steady-state minor loop), crimson `±B_sat` ceilings, synchronized Scope playhead dot orbiting the loop, and loop-area `P_core` readout (`⌥`-hover X-Ray: `f_sw × V_core × ∮ H dB`).
- **IBIS `.ibs` & Compliance Eye/Jitter (`FR-SIM-13`):** Drop `.ibs` onto IC/pin → `Plane 3` selector (`Component → Pin → Model`, `Typ | Slow | Fast`) with live `I–V` and `V–t` previews; cached emerald heat-density Eye canvas with compliance mask library (`USB 2.0`, `CAN-FD`, `100BASE-TX`, draggable `Custom` polygon), crimson violation markers + hit count, expandable Jitter strip (`Eye H/W`, `Tj @ 1e-12`, `Rj`/`Dj`), and trajectory hover highlighting offending bit patterns on the transient Scope.
- **`.meas` & Domain Measurement Templates (`FR-DSP-02`):** Template pack picker (*Buck*, *Op-Amp*, *MOSFET Switching*, *Audio*, *Digital*) with hover metric preview and auto net binding; typing `.meas` rules immediately draws translucent emerald `TRIG` and `TARG` pins directly on the live Oscilloscope trace; failed rules highlight the failing clause crimson with actual signal `[min .. max]` inline.
- **Live Interactive Bench Mode (`FR-SIM-14`):** Clean `Batch Sim | ⚡ Live Bench` mode pill; single-click hinged `SW` toggle (optional `[1]..[9]` hotkeys), hold-to-close `PB` pushbuttons, direct on-schematic potentiometer wiper drag (`0% → 100%` with live `R_top / R_bot`), true-color LED glow (crimson `OVERCURRENT` halo if `I_f > I_max`), crisp `H`/`L`/`Z` logic-probe badges, and rolling/triggered Scope with `Space` freeze (`0%` CPU when paused or exited).

### 3.13 Full-Layer Interaction Completeness (Resizers, Context Menus, Pop-Outs & Multi-Select)
- **Complete Internal Resizers:**
  - *Stacked Scope Sub-Panes:* Drag `1px` inter-pane horizontal seam (`4px` hit zone); double-click equalizes heights; drag `< 56px` snap-minimizes pane into a `24px` live sparkline strip (click to restore).
  - *Bottom Drawer:* Drag top seam (`22px` → `75%`); double-click rail or chevron cycles `Collapsed (22px) ↔ Comfort (240px) ↔ Full Table Review (75%)`.
  - *Scope Legend Column:* Drag seam (`120px–320px`; `< 90px` snap-collapses to `28px` color-swatch pills).
  - *Split-View Center Sash:* Drag `25/75..75/25`; double-click resets `50/50`; `120 ms` center hover reveals `⇄` swap-sides micro-button.
- **Complete Right-Click Context Menus (7 Additional Surfaces):**
  - *Document Tab:* `Split Right (◫)`, `Pop Out to New Window`, `Close`, `Close Others`, `Copy Path`, `Reveal in File Manager`.
  - *Scope Plot Area:* `Auto-Fit All (F)`, `Pop Zoom History`, `Add Pane Above/Below`, `Align Edges to t = 0`, `Trigger Lock`, `Drop Annotation Pin`, `Copy Plot PNG (Dark/Paper)`, `Save View Preset…`.
  - *Y-Axis Gutter:* `Auto-Fit Axis`, `Linear / Log`, `Lock Scale Decade`, `Set Min/Max…`, `Add Spec Band…`, `Move Traces to Primary Axis`.
  - *X-Ruler:* `Drop Event Marker`, `Zoom A ↔ B`, `Reset Full Timebase`, `Change X-Axis (Time/Freq/XY…)`.
  - *Any `SignalChip`:* `Solo (S)`, `Mute (M)`, `Recolor ▸`, `Move to New Pane`, `Attach Right Y-Axis`, `Math (d/dt · ∫ · FFT)`, `Copy Value`, `Pin to Watch Strip`, `Remove`.
  - *Table Column Header:* `Sort Asc/Desc`, `Choose Columns`, `Auto-Fit Column`, `Reset Widths`, `Copy Table As (Markdown/LaTeX/CSV)`.
  - *Past Run Row (Step 4):* `Pin as Baseline`, `Compare Wipe Curtain (W)`, `Rename`, `Inspect Diff vs. Active`, `Export HTML Review Bundle`, `Duplicate Snapshot`, `Delete`.
- **Expand/Collapse & Multi-Monitor Pop-Outs:** Drag any tab outside the window (or right-click `Pop Out`) to open a synced secondary Tauri window sharing `probio-app-core` (`0 ms` cross-monitor hover highlight); `⌥+Click` any dock section header or tree node expands/collapses all siblings/sub-trees; double-clicking a Scope pane header (or `⇧+Z`) maximizes that single pane to `100%` height (`⇧+Z`/`Esc` restores).
- **Direct Plot & HUD Dragging:** Drag horizontal Spec Pass/Fail ceiling/floor lines directly on plots (live `probio.toml` & margin update); drag existing circular Probe badges onto neighboring wires to retarget without losing color/pane/math; drag Annotation Pin callout tails; grab the `6px` grip on floating `Plane 2` HUDs (PiP Scope, Pinned Bench Knob strip) to dock cleanly in any of the 4 canvas corners (`12px` magnetic inset); drag Watch Strip tiles & table columns to reorder (double-click column edge auto-fits width).
- **Scroll, Multi-Select & Keyboard Polish:** `⇧+Scroll` horizontal glide across overflowed Tab Bars, Watch Strips, PVT Matrices, and wide tables; `⌘+Click`/`⇧+Click`/`⌘A` multi-select in Scope Legend & Probes lists for batch mute/move/delete; `F6`/`⇧F6` cycles active keyboard focus across all 4 zones; `⌃Tab` MRU tab flipper; Undo/Redo hover & `⌘K` entries display exact reversible command names (`Undo: R1 10 kΩ → 4.7 kΩ [⌘Z]`).

---

## 4. Functional Requirements

### 4.1 KiCad First-Class Integration (`FR-KICAD`)
- **FR-KICAD-01 (Native S-Expression Parsing):** Parse KiCad 8, 9, and 10+ `.kicad_pro` and `.kicad_sch` files natively in Rust without requiring KiCad to be open. Emit non-fatal forward-compatibility warnings for newer schema revisions.
- **FR-KICAD-02 (Embedded `(lib_symbols ...)` Vector Geometry):** Parse and render exact embedded symbol graphics (`polyline`, `rectangle`, `circle`, `arc`, `pin`, transforms, rotation, mirror, multi-unit symbols) from `.kicad_sch` so schematics match KiCad Eeschema with `0.00 mm` pin-to-wire connectivity.
- **FR-KICAD-03 (Hierarchical Multi-Sheet Projects):** Recursively load `(sheet ...)` sub-sheets with cycle detection, canonical path-traversal guards, tab/breadcrumb navigation, and cross-sheet net resolution.
- **FR-KICAD-04 (Lossless CST Surgical Write-Back):** Parse `.kicad_sch` into a span-preserving Concrete Syntax Tree (CST) preserving original whitespace, comments, and ordering. Writing back simulation parameters (`Value`, `Tolerance`, `Power_Rating`, `Sim.Model`, `Sim.Pins`, `Sim.Params`, `Sim.Device`) MUST patch only the targeted symbol UUID block, create a `.probio.bak` backup, write atomically via temp-file rename, pass round-trip parse validation, and display a diff preview before committing.
- **FR-KICAD-05 (Two-Tier Live Sync):**
  - *Tier 1 (Default, Offline-Safe):* Debounced (`~250 ms`) filesystem watcher (`notify`) with self-write suppression so KiCad edits reload cleanly and Probio write-backs never trigger spurious reloads.
  - *Tier 2 (Optional KiCad 9+ Live IPC):* Adapter behind `KicadIpcPort` supporting KiCad 9's official Protobuf IPC socket for live cross-probing and selection sync when KiCad is open.
- **FR-KICAD-06 (Post-Layout `.kicad_pcb` Parasitic Extraction):** Parse `.kicad_pcb` board stackups, copper tracks, and vias to compute trace resistance, inductance, via parasitics, and characteristic impedance (`Z0`), injectable into simulation decks via a single Dashboard toggle.
- **FR-KICAD-07 (Netlist & Topology Reconciliation):** Support `kicad-cli sch export netlist --format spice`, normalize power nets (`GND`, `AGND`, `DGND`, `0`), and reconcile schematic symbols/nets against SPICE nodes and solver vectors.
- **FR-KICAD-08 (Ultra-Thin KiCad PCM Companion Extension — `probio-kicad-plugin`):** Provide a lightweight (`< 250 LOC`) KiCad Plugin and Content Manager extension with zero simulation/parsing logic that adds a 1-click **"Simulate in Probio"** launcher, bridges local IPC selection/probe/tune events (`KiCad 9+ IPC` ↔ `probio.sock`), and renders **Pcbnew SOA/Thermal Stress Highlighting** directly onto KiCad PCB footprints from Probio simulation results.
- **FR-KICAD-09 (Clean Ownership Separation via `probio.toml`):** Persist all simulation-only configuration (analyses, stimulus sources, probes, Virtual Bench elements, spec bounds, pinned baselines, Lab Notes) in a Git-friendly `probio.toml` alongside `.kicad_pro`, keeping `.kicad_sch` clean of transient simulation/UI state.

### 4.2 Component Parameter Enforcement, Models & Real-World Physics (`FR-PARAM`)
- **FR-PARAM-01 (Declarative Per-Class Schema):** Enforce readiness across all 16+ device classes (`R`, `C`, `L`, `D`, `Zener`, `LED`, `BJT`, `MOSFET`, `JFET`, `OpAmp`, `Comparator`, `Regulator`, `Switch`, `Transformer`, `Source`, `Subcircuit`, `DNP/Mechanical`) with `REQUIRED_BEFORE_RUN`, `REQUIRED_FOR_MC_SOA`, and `OPTIONAL_PARASITIC` severities.
- **FR-PARAM-02 (SI & SPICE Pitfall Guards):** Reject placeholder values (`~`, `R`, `C`, `TBD`, `?`), flag the classic SPICE `10M` (= `10 milli`, not `10 Meg`) hazard with 1-click correction, and validate engineering units strictly.
- **FR-PARAM-03 (Curated Model Library & Vendor `.lib` Importer):** Bundle a verified library of common diodes, BJTs, MOSFETs, op-amps, and regulators with datasheet ratings; support vendor `.lib`/`.mod`/`.cir` import with automatic `.model`/`.subckt` pin extraction and an interactive visual **KiCad Pin ↔ SPICE Node Pin-Mapper**.
- **FR-PARAM-04 (Assumed Defaults Transparency):** Allow 1-click E24/typical default population explicitly badged `Assumed` until verified and synced back to KiCad.
- **FR-PARAM-05 (Real-World Component Physics — MLCC DC-Bias & Saturation):** Map KiCad `MPN` / `Package` / `Dielectric` fields to real-world derating models: MLCC DC-bias capacitance collapse (e.g., X5R/X7R voltage coefficient), inductor soft `Isat` saturation curves, ESR/DCR parasitics, and thermal `RθJA` temperature rise.
- **FR-PARAM-06 (Offline Datasheet Curve Digitizer — PNG → SPICE):** Import a datasheet curve image (`Id vs Vds`, `C_MLCC vs Vdc`, `L vs Idc`), calibrate two axis points, trace the curve interactively, and generate a clean behavioral SPICE `TABLE` / `.model` automatically when no vendor SPICE model exists.

### 4.3 Simulation Engine, Virtual Bench & Advanced Analyses (`FR-SIM`)
- **FR-SIM-01 (Engine Discovery & `probio doctor`):** Auto-discover KiCad-bundled `libngspice`, system `ngspice`, XSPICE codemodels, OpenVAF/OSDI libraries, and `kicad-cli`.
- **FR-SIM-02 (Pluggable Multi-Engine Architecture):** Abstract `SimEngine` trait supporting `libngspice` (default), OpenVAF/OSDI Verilog-A compact device models (GaN HEMT, SiC MOSFET, BSIM-CMG), and optional parallel `Xyce` backends.
- **FR-SIM-03 (Core Analyses):** `.op`, `.dc`, `.ac`, `.tran` (with intelligent timestep suggestion), `.noise`, `.tf`, `.pz`, and `.temp` sweeps.
- **FR-SIM-04 (Warm-Worker "Bench Knobs"):** Interactive logarithmic parameter sliders / scroll-wheel tuning on any component value backed by warm pooled `probio-sim-worker` instances (`< 50 ms` re-sim for small/medium circuits), with 1-click E12/E24/E96 snapping and KiCad write-back.
- **FR-SIM-05 (Zero-Mutation Virtual Bench Elements):** Non-destructive schematic overlay elements (temporary net cut, jumper, parasitic scope-probe load `10 pF // 10 MΩ`, per-component `OPEN`/`SHORT` faults, and **Tian / Middlebrook AC loop-gain injection probes** for 2-click closed-loop Gain/Phase Margin) that modify only the generated simulation deck without touching `.kicad_sch`.
- **FR-SIM-06 (Statistical, Reliability & Device Suites):**
  - Parallel Monte Carlo (harvesting tolerances from KiCad), OAT Tornado Sensitivity, Extreme Value Worst-Case Analysis (WCA), and **Manufacturing Yield & `Cp`/`Cpk`/PPM Analysis** identifying the single highest-leverage BOM tolerance upgrade to hit target yield.
  - Timestamped Transient Safe Operating Area (SOA) Stress Auditor (V, I, P peak & RMS vs. derated limits) + Stress BOM CSV export.
  - **Drop-In Part "Substitute Shootout" Matrix:** Run 2–6 candidate replacement parts (MOSFETs, diodes, op-amps) in parallel across workers and present a side-by-side scorecard (`Switching Loss`, `SOA Margin`, `Overshoot`, `Efficiency`) with overlaid traces.
  - Parallel Automated FMEA (`OPEN` / `SHORT` fault sweep).
  - MOSFET & BJT Curve Tracer (`Id vs Vds`, `Id vs Vgs`, `Ic vs Vce`).
  - 2-Port RF S-Parameters (`S11`, `S21`, `S12`, `S22`), Smith Chart, and stability factor.
  - **Root-Cause SPICE Convergence Pinpointer & Rescue:** Map cryptic solver convergence failures (`Timestep too small; node ...`) directly back to the offending KiCad symbol & pin, spotlight it on the schematic with a plain-English cause diagnosis, and offer 1-click non-destructive fixes (`gmin`, `reltol`, source stepping, transition rise time, snubber, `uic`).
- **FR-SIM-07 (Automated Goal-Seek & E-Series Optimizer):** Parallel derivative-free optimizer (Nelder-Mead / Differential Evolution across workers) solving for component values (optionally snapped to E12/E24/E96) meeting multi-objective design targets (cutoff frequency, phase margin, quiescent current, ripple).
- **FR-SIM-08 (Mixed-Signal Digital Co-Simulation):** Tightly coupled digital/analog co-simulation supporting Verilog (via Verilator) and native Rust behavioral blocks (PWM controllers, SPI/I2C masters, digital state machines) alongside SPICE analog subcircuits.
- **FR-SIM-09 (Switching-Circuit Time-Domain FRA):** Inject small-signal sinusoidal perturbations across 20–40 frequencies in parallel worker runs via the Tian/Middlebrook virtual probe directly on real switching `.tran` circuits to extract true closed-loop Gain/Phase Margin Bode plots without averaged models.
- **FR-SIM-10 (Electro-Thermal Co-Simulation — Dynamic `Tj(t)`):** Couple instantaneous component power `P(t)` into Foster/Cauer `Z_th(t)` RC thermal networks (+ heatsink `RθSA`) to simulate dynamic junction temperature `Tj(t)` with temperature feedback into `Rds(on)(Tj)` and `Vbe(Tj)` to catch pulsed SOA violations and thermal runaway.
- **FR-SIM-11 (PVT Corner Matrix):** Define structured `Process × Voltage × Temperature` corner tables (`TT/FF/SS/FS/SF × Vdd × Temp`) executed across parallel workers and presented as a single Corner Pass/Fail Matrix pinpointing the worst-case corner per spec.
- **FR-SIM-12 (Nonlinear Magnetic Core Hysteresis & `B–H` Loop Viewer):** Support Chan / Jiles-Atherton nonlinear magnetic core models for inductors and transformers with a dedicated `B` vs. `H` hysteresis loop canvas to detect startup or load-step core saturation.
- **FR-SIM-13 (IBIS `.ibs` Buffer Import & Compliance Eye/Jitter):** Parse IBIS driver/receiver buffer models for high-speed digital I/O simulation alongside compliance eye-mask polygons and Random/Deterministic Jitter (`Rj`/`Dj`) decomposition.
- **FR-SIM-14 (Live Interactive Bench Mode):** Support interactive toggleable switches (`SPST`/`SPDT`), momentary pushbuttons, live potentiometers, and visual indicators (LED brightness / logic state) during stepped/streaming transient runs for rapid prototyping.

### 4.4 DSP, Measurements, Bench Correlation & Hardware CI (`FR-DSP`)
- **FR-DSP-01 (Streaming Rawfile Reader):** Stream binary and ASCII SPICE `.raw` files from disk with O(screen_buckets) memory regardless of file size.
- **FR-DSP-02 (Expression Calculator, Measurements & `.meas` Compatibility):** Unit-aware expression engine (`V(a)-V(b)`, `V(x)*I(x)`, `d/dt`, `integ`, `fft`, `db20`, `phase`), full SPICE `.meas` (`TRIG`/`TARG`/`FIND`/`WHEN`) compatibility, reusable 1-click **Domain Measurement Templates** (*Buck Converter*, *Op-Amp Stability*, *Audio Stage*), automatic **Derived Scalar Measurement-vs-Parameter Plotting** (e.g., `Efficiency (%) vs. Load Current`, `Ripple vs. Inductance`, `THD vs. Amplitude`), live `Vpp`/`Vrms`/`Mean`/`Max`/`Min`/`Freq`/`Duty`/`Rise`/`Fall`/`Overshoot`, `A`/`B` cursors with `ΔX`/`ΔY`/`1/ΔX`, peak/trough snapping, and `▲/▼` baseline deltas.
- **FR-DSP-03 (Domain Analyzers):**
  - FFT Spectrum (`Hann`/`Blackman-Harris`/`Flat-Top`), THD, THD+N, SFDR, SNR, ENOB.
  - SMPS / Power Electronics: efficiency, ripple, switching vs. conduction loss, inductor saturation margin, and **Interactive Power Tree & Thermal Sankey Waterfall** aggregating supply-to-load power budgets with click-to-highlight on schematic & KiCad PCB.
  - **PDN (Power Distribution Network) Target Impedance Analyzer:** Sweep `Z_PDN(f)` across `100 Hz – 100 MHz` with capacitor ESR/ESL + PCB trace inductance against a target mask (`Z_target = ΔV_max / ΔI_max`) to detect parallel decoupling anti-resonance peaks.
  - Filter & Loop Stability: `-3 dB` cutoff, passband ripple, group delay, GM/PM, port impedance `Z(f) = V / (-I)`.
  - **Differential Pair & Common-Mode Intelligence:** Probing differential pairs (`IN+`/`IN−`, shunts) provides 1-click paired `V_dm = V+ − V−` and `V_cm = (V+ + V−)/2` traces plus automatic **CMRR** calculation.
  - Audio & Bench Correlation: 16-bit PCM `.wav` read/write, **Real-Time Dry/Wet A/B Audio Audition** with synchronized THD/FFT, 2-tone IMD, bench oscilloscope `.csv` auto-align overlay.
  - Digital & SI: parallel bus & 8N1 UART decoding, eye diagram, setup/hold timing, TDR `Z(t)`.
- **FR-DSP-04 (Live Bench Oscilloscope Integration — SCPI):** Optional `BenchInstrumentPort` adapter supporting SCPI over USBTMC/LAN (and CSV fallback) to capture real physical PCB waveforms and overlay them directly against simulated waveforms.
- **FR-DSP-05 (Plain-English Circuit Linter & Operating-Point Diagnostics):** Automated plain-English anomaly detection after `.op`/`.tran` (e.g., MOSFET stuck in cutoff, op-amp output rail saturation, floating gate, excessive MLCC DC-bias loss, reversed polarized capacitor).
- **FR-DSP-06 (Git-Native Hardware CI Gate & Scriptable Data Export — `probio.toml` & `probio verify`):** Declarative `probio.toml` testbench & spec manifest stored alongside `.kicad_pro`. `probio verify [--markdown pr-report.md]` runs parameter audit, ERC, simulation, SOA, and numeric spec assertions with deterministic CI exit codes and Markdown PR regression tables. Support structured CLI data exports (`--json`, `--csv`, `--parquet`) for Python/Jupyter/Makefile automation.
- **FR-DSP-07 (Self-Contained Interactive HTML Design Review Bundles):** One-click export of a single offline `.html` bundle containing crisp SVG schematic, interactive zoomable waveforms, spec pass/fail summary, SOA Stress BOM, and Living Lab Notes (`{{metric}}` tokens).

---

## 5. Non-Functional Requirements & Engineering Budgets

### 5.1 Performance Budgets (Enforced Across Modest & High-Spec Hardware)
- **NFR-PERF-01 (Idle CPU):** `0%` CPU utilization when idle. Zero always-on background repaint or animation timers.
- **NFR-PERF-02 (Cold Start):** Desktop UI interactive in `< 500 ms` warm / `< 1.0 s` cold; CLI `probio doctor` in `< 150 ms`.
- **NFR-PERF-03 (Interactive Frame Time):** Hover, cursor scrub, and playhead overlay redraw MUST complete in `< 2 ms` (target `< 0.5 ms`) via two-layer cached rendering.
- **NFR-PERF-04 (Large Dataset Decimation):** 1,000,000-point `f64` min/max envelope decimation MUST preserve 1-sample glitches with zero loss and complete in `< 2 ms` native Rust release (`< 8 ms` debug).
- **NFR-PERF-05 (Memory Footprint):** Idle desktop app `< 80 MB` RSS; streaming `.raw` decimation bounded to O(screen_width).
- **NFR-PERF-06 (Reduced Motion Mode):** Built-in `Reduced Motion` setting disabling non-essential transitions without sacrificing clarity.

### 5.2 Correctness, Precision & Reliability
- **NFR-ACC-01 (Double-Precision Invariant):** All electrical quantities, waveform storage, expressions, FFT bins, and measurements MUST use IEEE 754 `f64`. `f32` is permitted strictly at final screen-space rasterization.
- **NFR-REL-01 (Crash Isolation):** Native SPICE execution MUST run inside isolated worker processes (`probio-sim-worker`).
- **NFR-REL-02 (Data Safety):** `.kicad_sch` writes MUST be backed up (`.probio.bak`), written atomically, and validated via round-trip re-parse.

### 5.3 Security & Privacy
- **NFR-SEC-01 (SPICE Deck Injection Hardening):** Reject or neutralize `.control`, `shell`, `sys`, `wrdata`, and arbitrary file-write directives injected via schematic properties or untrusted values.
- **NFR-SEC-02 (Path Traversal Guard):** Sub-sheet `.kicad_sch` and `.include`/`.lib` resolution MUST canonicalize paths and block directory escapes unless explicitly authorized.
- **NFR-SEC-03 (Offline-First Zero Telemetry):** Zero analytics, zero background network traffic; any optional update check must be opt-in.

### 5.4 Brand & Accessibility
- **NFR-UX-01 (Visual Identity):** Stealth Matte Obsidian surfaces (`#070908`, `#0E1210`, `#151B18`), Surgical Emerald primary accent (`#00E676`, `#10B981`), colorblind-safe high-contrast jewel trace palette, tabular numerals (`tabular-nums`) for all numeric readouts, and the **Silicon Monolith** brand icon.
- **NFR-UX-02 (Accessibility):** Full keyboard navigation, WCAG AA+ contrast, high-contrast preset, and clean light/paper export mode for datasheets and publications.

---

## 6. Phased Delivery Roadmap

- **Phase 1 — Foundation (`v0.1–v0.3`):** `probio-core` (`f64` SI parser, streaming `.raw`, `< 2 ms` envelope decimation, FFT/measurements), `probio-kicad` (S-expr CST parser/writer, `(lib_symbols)` geometry, 16-class parameter schema, curated model library, `notify` watcher), `probio-sim` + crash-isolated `probio-sim-worker` (`libngspice` C FFI), `probio-cli` (`doctor`, `check`, `run`, `verify` + `probio.toml`).
- **Phase 2 — Probium UI & Core Verification (`v0.4–v0.6`):** Tauri v2 **Probium UI** (4-zone layout, 4-step Simulation Dashboard, full-bleed KiCad schematic & Multi-Pane GPU Scope tabs + 1-click Split View, Context Properties Inspector + Pin-Mapper + KiCad write-back), warm-worker Bench Knobs, Virtual Bench probes (cut/jumper/Tian-Middlebrook loop gain), Circuit Linter, `.meas` & Domain Measurement Templates, Measurement-vs-Parameter plots, PVT Corner Matrix, parallel Monte Carlo / Tornado / WCA, SOA Stress BOM, and FMEA.
- **Phase 3 — Flagship Capabilities (`v0.7–v1.0+`):** Switching-Circuit Time-Domain FRA, Electro-Thermal `Tj(t)` co-simulation, Magnetic `B–H` Core Hysteresis viewer, IBIS `.ibs` + compliance eye/jitter, Live Interactive Bench Controls, post-layout `.kicad_pcb` trace parasitics, MLCC DC-bias & inductor `Isat` physics, E-series Goal-Seek Optimizer, Self-Contained Interactive HTML Review Bundles, Git PR Markdown regression reports, KiCad 9+ live IPC adapter, OpenVAF/OSDI & optional `Xyce` backend, SCPI live bench oscilloscope capture, and Verilator/Rust mixed-signal co-simulation.

---

## 7. Verification & Quality Gates

1. **Automated CI (`macOS`, `Linux`, `Windows`):** `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --all-targets`.
2. **Boundary & Invariant Tests:** Automated verification that domain crates have zero UI dependencies, CST write-back preserves unmodified bytes identically, SPICE deck sanitizer blocks all injection vectors, and `f64` decimation never drops 1-sample glitches.
3. **Performance Benchmarks:** Automated benchmarks enforcing `< 2 ms` 1M-point decimation and `< 0.1 ms` spatial hit-testing.
4. **Golden KiCad Corpus:** End-to-end verification against real KiCad 8/9 multi-sheet schematics and diverse semiconductor models.
