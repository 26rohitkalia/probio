# Probio — Software Requirements Specification (SRS)

- **Document Version:** 2.3.0
- **Status:** Converged, Implementation-Ready Specification (Canvas-First Chrome, Manual-Armed Live Bench, Kinematics & Local MCP)
- **License:** GNU General Public License v3.0 or later (`GPL-3.0-or-later`)
- **Maintainer:** Rohit Kalia (`26rohitkalia@gmail.com`)

---

## 1. Purpose & Product Vision

**Probio** is an open-source, KiCad-native analog and mixed-signal SPICE simulation, waveform analysis, and hardware verification workbench engineered in Rust.

Probio delivers enterprise-grade circuit simulation, statistical/reliability verification, post-layout parasitic modeling, and bench-instrument ergonomics as free, fast, cross-platform open-source software — built from the ground up with KiCad as a first-class citizen.

### 1.1 Non-Goals
- Probio is **not** a schematic capture editor or PCB layout tool. KiCad remains the undisputed CAD source of truth for wiring, symbol placement, ERC/DRC, and PCB layout.
- Probio does **not** ship a bundled Chromium browser runtime, a JVM, or require Node.js/Bun/`node_modules` to build or run.
- Probio does **not** require cloud accounts, telemetry, or internet access for simulation or verification.

---

## 2. System Architecture

Probio enforces a four-part architecture designed for maximum DRYness, strict separation of concerns, testability, and effortless speed on modest hardware:

1. **Hexagonal Architecture (Ports & Adapters) + Functional Core, Imperative Shell**
   - Domain crates (`probio-core`, `probio-kicad`, `probio-sim`) consist of pure deterministic functions, data structures, and Port traits with zero UI or OS process-spawning imports (`probio-app-core` depends only on these pure crates).
   - External I/O and process management (`probio-sim-worker` process pool, `libngspice` loader, `kicad-cli`, filesystem, `notify`, `KicadIpcPort`, `BenchInstrumentPort`) live strictly in dedicated adapter modules/crates outside the pure core.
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
   - `apps/probio-sim-worker` (packaged as a Tauri `externalBin` sidecar) spawns in an **isolated empty temp `cwd`** with trusted `SPICE_SCRIPTS` (blocking project-local `.spiceinit` execution before deck sanitization), loads `libngspice` via Rust `libloading` C FFI, and updates a **cross-platform parent-owned `mmap` heartbeat slot** (anonymous temp file / Windows `CreateFileMappingW` with atomic seqlock `AtomicU32`/`AtomicU64`) so crash attribution (`Suspect: M1 @ t = 1.4 ms`) survives `SIGSEGV`/`SIGABRT`/`SIGKILL`.
   - Keeps **1 warm interactive worker** idle (`alterparam` + `reset` + `destroy all` between runs, non-blocking `SendData`/`SendChar`/`ControlledExit` pthread callbacks wrapped in `catch_unwind`, automatic run-count/RSS recycle cap) and spawns batch workers lazily. Cancellation tries `bg_halt` with a short timeout before `SIGKILL` + instant background pre-warm.
   - `apps/probio-desktop` hosts a **pure-Cargo Tauri v2** OS-native WebView (`WKWebView` / `WebView2` / `WebKitGTK`) under a strict **Tauri v2 CSP** (`default-src 'self'`, no `unsafe-eval`, scoped Capabilities, strict escaping of untrusted schematic/note text), serving zero-build ES modules + `tokens.css` to render **Probium UI** on **two-layer hardware-accelerated Canvas2D** with **viewport-sized** offscreen backing buffers (re-sized cleanly via `matchMedia('(resolution: ...)')` on `1× ↔ 2×` monitor moves) and pull-based binary `tauri::ipc::Response` / `Channel` buffers (`f32` display vertices; `f64` Rust Selectors; never JSON `app.emit` for waveforms).

---

## 3. Probium UI Architecture & Interaction Specification

### 3.1 4-Zone Docked Workbench Layout
**Probium UI** organizes the workbench into four calm, predictable zones with KiCad documents at the center:

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│ [Project ▸ sheet.kicad_sch ⎇ main] [Sel|V|I|D|P|Virt▾] [◫] [⌘K] [▶ Run ▾]   │
├───────────────────┬─────────────────────────────────────┬────────────────────┤
│ SIMULATION        │ [root.kicad_sch] [Waveforms] [Inst▾]│ PROPERTIES         │
│ DASHBOARD         ├─────────────────────────────────────┤ (Context-Sensitive)│
│                   │                                     │                    │
│ ▾ 1. Verification │     Full-bleed Schematic Canvas     │ Selected: M1       │
│   ✓ ERC (0 err)   │   (KiCad lib_symbols vector art)    │ ────────────────── │
│   ! 2 missing     │                                     │ Value:   2N7002    │
│     models [Fix]  │   • Clean colored circular probes   │ Tol:     ±5%       │
│                   │     pinned on wires (V, I, ΔV, P)   │ Rating:  60V/300mW │
│ ▾ 2. Preparation  │   • Subtle .op voltage flags only   │ ────────────────── │
│   Sources (V1,VDD)│   • Single morphing Focus Card on   │ SPICE Model        │
│   Probes (3)      │     active component (zero clutter) │ [2N7002_NMOS  ▾]   │
│                   │                                     │ Pin Map: G-1 D-2…  │
│ ▾ 3. Analysis     │     (Or 1-click 50/50 Split View    │                    │
│   ☑ Transient     │      Schematic ◫ Multi-Chart Scope) │ [Diff & Sync ⌥↵]   │
│   ☐ AC / Bode     │                                     │                    │
│   ☐ Monte Carlo   │                                     │                    │
│   [ Run Setup ]   │                                     │                    │
│                   │                                     │                    │
│ ▸ 4. Results      │                                     │                    │
├───────────────────┴─────────────────────────────────────┴────────────────────┤
│ ▸ Problems (2) | Specs (PASS) | Console | Scrub ······· [Zoom 100%] [1 warm] │
└──────────────────────────────────────────────────────────────────────────────┘
```

- **Minimal Top Chrome (`38px`, Unified Native Titlebar):** Uses macOS `titleBarStyle: "Overlay"` with explicit traffic-light inset and clean Windows/Linux CSD controls (never swallowing clicks on interactive titlebar buttons via `data-tauri-drag-region`). Contains strictly 5 calm clusters:
  1. Project / hierarchical sheet breadcrumb (with active sheet-instance selector & subtle `18px` `⎇ branch` pill when in a Git repo)
  2. Probe mode strip (`Select | V | I | D | P | Virtual Bench ▾`, active button shows a dot of the next trace color; `Virtual Bench ▾` selects `Net Cut`, `Jumper`, `10 pF // 10 MΩ Scope Load`, `⟳ FRA Probe`, or `OPEN`/`SHORT` fault)
  3. 1-click Split View (`◫`)
  4. Command Palette (`⌘K`)
  5. **Single primary emerald beacon** (`[ ▶ Run | ▾ ]`) — left click (`F5` / `⌘↵`) runs enabled analyses and morphs in-place (`CLS = 0`) into crimson-bordered `■ Stop` with a hairline progress sweep; in `⚡ Live Bench` mode it is **strictly manually armed** (zero unsolicited auto-spin on project open) and morphs into **`⚡ Start Live` / `■ Stop Live`** (while `Space` tap freezes/resumes rolling traces at `0%` CPU and `⌘.` immediately halts and clears live overlays). Right `16px` chevron menu contains `Run Active Analyses`, `Run Last Single Analysis`, `Run & Verify Specs`, `Mode: Batch Sim | ⚡ Live Bench`, `Auto-Run on KiCad Save [✓]`, `Stop All Workers`, and `Restart Worker Pool`.
- **Left Dock — Canvas-First Mode Rail (`42px`) + Collapsible Guided Drawer (85% Viewport Rule):**
  - Instead of permanently stacking 4 boxed cards that squeeze the schematic, the Left Dock uses a slim `42px` vertical mode rail (`Review`, `Prep`, `Setup`, `Runs`) paired with **one** collapsible hairline-separated drawer (`248px`, zero nested box-in-box cards or numbered step circles) so the Schematic and Scope claim ~85% of viewport area. Canvas tool controls and sweep playback controls render as minimal translucent `Plane 2` corner pills that quiet to `55%` opacity when unhovered, eliminating stacked horizontal toolbar bars.
  1. **Physics Review & Readiness:** Unified hierarchical review tree (`Simulation Readiness` model-match report on project open, `Parameters`, `Models`, `ERC`, `Circuit Linter`, `SOA & Thermal`, `FMEA/PVT Failures`). Clicking any finding triggers a smooth `180 ms` **Spotlight + Dim** camera glide straight to the offending component/net while dimming unrelated geometry to `20%` opacity and focusing its Inspector field (**Zero-Mouse Fix Chain**: type value + `↵` auto-advances to the next missing part); double-click opens inline edit/model picker directly.
  2. **Preparation:** Unified hairline list for stimulus sources (each with a clickable `36×14px` live vector waveform glyph popping a `Plane 3` visual editor), Virtual Bench elements & bypassed parts, placed probes, and quick offline **Design Calculators**.
  3. **Analysis Setup:** Clean collapsible analysis sections (`OP`, `DC`, `AC/Bode`, `FRA`, `Transient`, `Noise`, `Monte Carlo`, `Tornado/WCA`, `PVT Corners`, `SOA/Thermal`, `FMEA`, `Curve Tracer`, `B–H`, `RF S-Params`, `Optimizer`) with toggles for **Real-World Parasitics** and **PCB Trace Parasitics**, a secondary outline Run trigger (keeping Top Bar as the single solid emerald beacon), per-row hover `▶` single-analysis run, and Transient cycle/point/MB estimates with `Auto` (`min_edge / 20`) step pill.
  4. **Results & Candidate Reviewer:** Unified chronological Run History and **Parallel Candidate Reviewer** cards (for saved **Design Snapshots (`⌘⇧S`)**, PVT corners, Monte Carlo outliers, Optimizer candidates, and Drop-In Substitute shootouts). Each card displays a compact Pass/Fail dot, key spec margin bar, and delta vs. baseline. Live Bench Knob / `⌥+Scroll` tweaks update the active run **in-place** (never flooding history); editing a component while a background batch is running stamps a `Stale · Config changed` badge on that batch. A **Pinned Baseline** is the single active comparison target feeding ghost traces, `▲/▼` deltas, automatic 1-line "What Changed?" captions, and `W` Wipe Curtain. Hovering any card (`100 ms` debounce) temporarily ghost-overlays its curves on the live Scope (refusing cross-domain `.ac`/`.tran` overlays with a quiet inline hint); double-click renames inline.
- **Center Stage — Full-Bleed Document Tabs + Grouped `Instruments ▾` Launcher + 1-Click Split (`◫`):**
  - Keeps Center Tab Bar calm (3–5 tabs typical): active KiCad sheet(s), `Waveforms`, and a clean grouped **`Instruments ▾` / `+` launcher** organized into 4 groups (`Loop & Freq`: Bode, FRA, FFT, PDN, Smith · `Device & Stress`: SOA, Thermal `Tj`, Curve Tracer, `B–H`, Power Tree · `Statistical`: MC/Tornado, PVT Matrix, Substitute Shootout, FMEA · `Digital & Lab`: Eye/Jitter, Digital Bus, Audio Audition, Netlist, Lab Notebook, Digitizer).
  - Drag any tab onto the right half of `Plane 0` to snap 50/50 Split View; tear off into a synced multi-monitor window (with explicit `[Re-dock]` button for Wayland/cross-platform reliability); middle-click closes; double-click italic preview tab pins; `4px` live status dot per tab.
- **Right Dock — Context-Sensitive Properties Inspector (Collapsible):**
  - Sticky `32px` identity header (`M1 [NMOS] 2N7002 ●`) during scroll. Adapts cleanly to Component, Multi-Select (`N Capacitors selected` or heterogeneous `N Components selected` exposing shared fields like `Tolerance`/`Fault`/`Rating`, where scrubbing `Mixed` sets an absolute value unless `⇧`-scrubbing applies a relative `%` step), Probe, Waveform Trace/Axis, or Project (`probio.toml`) selection.
  - When editing a symbol inside a reused multi-instance sub-sheet, displays a crisp amber **`Shared across N instances (Ch 1–N)`** warning badge in both Inspector and Diff & Sync Gate.
  - Auto-hiding `32px` amber-rimmed `Diff & Sync` footer appears *only* when local edits diverge from `.kicad_sch` (`● 2 unsynced  [Revert]  [Diff & Sync ⌥↵]`).
- **Unified Bottom Drawer & Status Rail (`22px` Collapsed):**
  - **Single merged `22px` bottom bar** when collapsed: left holds clickable drawer tabs (`Problems (N)`, `Specs & Meas`, `Console`, `Scrubber`), center holds the single priority slot (live cursor gesture hint at rest, Undo echo `Undid: R1 10 kΩ → 4.7 kΩ`, or high-priority pills like `Synced · [Restore Backup 10s]`, `Worker Crashed`, or `Read-Only`), and right holds compact status indicators (`[Zoom 100%]`, size estimate, `Companion/Standalone`, `Reduced Motion`, `1 warm`).
  - **Rail Overflow Priority (narrow / `1280px` windows):** Right-side secondary items collapse gracefully into a single `···` popover in order (`Size Estimate` → `Reduced Motion` → `Companion/Standalone` → `Worker Count`) so Left Drawer Tabs and Center Priority Actions **never** clip!
  - Clicking any tab or dragging the top seam expands the drawer (`240px` Comfort / `75%` Full Table Review); never auto-expands uninvited on errors (lights `Problems (N)` red politely instead).

### 3.2 Dual Workspace Modes (Companion & Standalone)
- **Companion Mode (KiCad Open Side-by-Side):** Dedicates Center Stage to Waveforms and Instruments while KiCad Eeschema stays open beside Probio. The Schematic tab stays **parked in memory (not destroyed)** so toggling back to Standalone preserves exact zoom, selection, and viewport anchor (`Law 9`). Opening/closing KiCad never yanks the user's layout unexpectedly — Probio offers a quiet rail pill (`KiCad detected · [Switch to Companion]`) instead. When schematic edits invalidate simulation results, Probio notifies `probio-kicad-plugin` to mark Pcbnew SOA/thermal highlights `Stale` or clear them.
- **Standalone Mode (KiCad Closed / Single-Screen / PR Review):** Displays Probio's built-in read-only KiCad `(lib_symbols)` Interactive Probe Canvas in the Center Tabs (or 1-click Split View `◫`).

### 3.3 Authoritative Design Tokens (`tokens.css`) & 5-Plane Altitude System
Every surface, spacing, color, opacity, and duration in Probium UI MUST reference this single canonical token table (zero magic hex codes or ad-hoc timings anywhere):

| Token Group | Canonical Values |
|---|---|
| **Planes (`Plane 0–4`)** | `Plane 0` Void Canvas `#070908` · `Subplane 0A` Reference Frame/Spine `#0A0E0C` · `Plane 1` Primary Docks `#0D110F` · `Subplane 1A` Section Cards `#111714` · `Subplane 1B` Rows/Inputs `#151C19` · `Subplane 1C` Micro-Controls `#1B231F` · `Plane 2` Floating HUDs `#121815` @ `92%` · `Plane 3` Popovers/Radial `#161D1A` · `Plane 4` High-Focus Gates `#18201C` + `35%` scrim (`#000000` @ `35%`) |
| **Borders & Grids** | Structural seam `#1B2420` · Elevated rim `#24302A` · Top inner rim highlight `rgba(255,255,255,0.04)` · Hover lift `+4%` luminance token · Canvas grid dot `#141A17` · Major plot grid `#1C2621` · Minor plot grid `#111714` |
| **4-Color UI Semantic Grammar** | **Surgical Emerald** `#00E676` (muted wire/tint `#10B981`) = Live / Active Focus / PASS / Synced · **Warm Amber** `#F59E0B` = Diverged from KiCad / Experimental / Assumed / Caution (`SOA 80–99%`) · **Crisp Crimson** `#EF4444` = Hard Fault / Blocking / FAIL / `SOA ≥ 100%` · **Ghost Slate** `45%` dashed = Pinned Baseline / KiCad Nominal |
| **8-Color Jewel Trace Palette (Data Only)** | Strictly distinct from Crimson FAIL `#EF4444` & Emerald UI Focus `#00E676`: `#38BDF8` Cyan · `#A78BFA` Violet · `#F472B6` Rose · `#FACC15` Gold · `#2DD4BF` Teal · `#FB923C` Coral · `#60A5FA` Cobalt · `#C084FC` Orchid (trace `#9+` pairs extended hues with subtle stroke dash patterns) |
| **Canonical Opacity Levels (3 Levels)** | **Dimmed** = `20%` (unselected sweep curves, unhovered traces, non-spotlight subcircuits, phosphor tail) · **Ghost Baseline** = `45%` dashed · **Non-Blanking Refresh** = `55%` (active curves while re-simulating) |
| **Quantized Motion (`0 ms` in Reduced Motion)** | **Snap** `50 ms` (hover lift, press settle, border focus, Layer-1 net glow, crosshair) · **Glide** `110 ms` `cubic-bezier(0.2, 0, 0, 1)` (segmented pill slide, Focus Card `[Knob]` unfurl, collapse chevron, sash glow, reactive trace cue) · **Camera** `180 ms` (schematic pan-to-spotlight). Zero bounce. |
| **Optical Grid (`4px` base / `2px` micro)** | Titlebar `38px` · Dock/Tab/Inspector header rail `32px` (unbroken `1px` full-window horizontal seam) · Watch Strip `22px` (`0px` when empty — expands cleanly on first pin) · Merged Bottom Drawer/Status Rail `22px` · Micro-controls `22px` (`4px` radius) · Pills `18px` (`10%` tint / `30%` border) · List/table rows `26px` (`Compact`) or `30px` (`Cozy`) |
| **Typography** | Chrome: `SF Pro` / `Inter` (`11–13px`) · Data: `JetBrains Mono` / `SF Mono` with `font-variant-numeric: tabular-nums` · Authentic Unicode units (`µF`, `kΩ`, `±1%`, `180°`, `Δt`, `1/Δt`, true minus `−3.24 V`) with thin value-unit spacing |

**`Plane 2` Budgeted Anchor Slots (Prevents Canvas Crowding):**
- At most **one** docked `22px` top sub-strip below tabs (Watch Strip collapses cleanly to `0px` when no metrics are pinned; External KiCad Conflict Banner temporarily supersedes Watch Strip with a compact `[+N Watch]` toggle so pinned tiles remain reachable).
- At most **one** contextual Focus/Inspection Card on the canvas at any instant (`Law 3`, strictly mutually exclusive with wire sparkline peeks), plus up to **6 explicitly user-pinned** compact live telemetry callout pills (`V`/`I`/`P`/`Tj`) anchored with magnetic hairline leaders beside chosen components (never auto-flooding the schematic).
- Floating canvas HUD pills (schematic tool pill, compact live playback scrubber) dock cleanly into canvas corners and fade to `55%` resting opacity when unhovered; Zoom/Fit lives inside the `22px` bottom rail.
- PiP Scope and Pinned Bench Knob Strip auto-collapse to `20px` corner chips whenever canvas width drops below `560px`; clicking `[Pin]` on the Focus Card's `[Knob]` promotes that exact slider into the shared Knob Strip (no duplicate knob controls).

**Precision Micro-Animation & Kinematic Grammar (`0 ms` in Reduced Motion, `0%` Idle CPU):**
Every animation is strictly GPU-composited (`transform`/`opacity` or Layer-1 Canvas2D), elastic-free (zero bounce), and tied to physical causality:
1. **Morphing Run / Live / Stop Beacon (`110 ms`, `CLS = 0`):** Fixed-width primary button cross-fades `▶ ↔ ■`, shifts emerald → crimson rim, and draws a crisp `2px` bottom-edge progress sweep without shifting adjacent titlebar controls.
2. **Camera Spotlight Glide + Ambient Dim (`180 ms`, `cubic-bezier(0.22, 1, 0.36, 1)`):** Clicking any Physics Review item, `⌘F` match, or failing spec smoothly pans/zooms the schematic to center the target while simultaneously cross-fading unrelated wires/symbols to `20%` opacity and illuminating the target net path.
3. **Opt-In Current-Flow Kinematics (Active Live / Playback / Hover Only):** Strictly while manually started in Live Bench, scrubbing/playing sweep states, or hovering a probed net, subtle directional chevrons glide along wires in exact `libngspice` branch current polarity (`sign(I_branch)`), with speed scaled logarithmically to `log10(|I|)` — halting immediately to `0%` CPU on Freeze (`Space`) or Stop (`⌘.`).
4. **Ghost-Trail Waveform Morph (`110 ms`):** During `⌥+Scroll` E24 tuning or Bench Knob drags, the prior waveform lingers as a `45%` dashed ghost while the updated curve settles cleanly to `100%` ink so engineers immediately perceive magnitude and direction of shift without harsh flicker.
5. **Magnetic Probe Snap & Tether (`50 ms`):** Within `12px` of a wire or pin in Probe mode, the reticle snaps smoothly to exact centerline, emits a crisp `3px → 6px` confirmation ring on click, and renders a taut anti-aliased dashed bezier tether during `V(A)−V(B)` drag.
6. **Sliding Segmented Pill & Active Tab Indicator (`110 ms`):** Analysis selectors (`TRAN | AC | OP`) and active tab underlines glide smoothly across tracks via GPU `translateX`/`scaleX` rather than hard-jumping.
7. **Focus Card Unfurl & Callout Detach (`110 ms`):** Hover settles the Focus Card upward by `4px` with opacity fade; clicking locks it and unfurls `[V][I][P][Bypass][Knob][Pin]` in-place; clicking `[Pin]` detaches a compact live telemetry callout tag anchored to that component.
8. **Component Bypass Morph (`110 ms`):** Cycling `⌘⇧D` smoothly fades a bypassed symbol to `35%` dashed ghost with an `OPEN` break gap, or draws a taut emerald `SHORT` jumper arc across its terminals.
9. **Tabular Delta Pulse (`180 ms`):** Updated Watch Strip / Inspector metrics emit a subtle directional hairline tint (`+` emerald / `−` amber) fading cleanly over `180 ms` with zero horizontal reflow (`tabular-nums`).
10. **Wipe Curtain Knife-Edge (`50 ms`):** Dragging the `W` Wipe Curtain renders a crisp `1px` emerald knife-edge with locked `Baseline | Active` micro-labels flanking the split.

### 3.4 Probium Cohesion Architecture (The 10 Unifying Laws)
1. **Universal `SignalChip` Primitive:** Probe badges, Scope legend items, Dashboard rows, Watch Strip tiles, SOA BOM rows, Spec rows, Run Diff entries, and Lab Notebook `{{metric}}` pills are instances of one `SignalChip` primitive (`4px` drag threshold, **Pointer Events**): left `6px` color dot (click recolors across all planes), middle identity (hover highlights across planes with `60 ms` list debounce, click selects in Inspector), right `tabular-nums` value (click copies with inline `✓ Copied` beside the control, `⌥+Scroll` steps E24 on component chips), and whole-chip drag (inter-row line = reorder; chip-center ring = math compose). `S`/`M`/`×` hover buttons and `L`/`R` axis-affinity badges render strictly on Probe/Scope chips inside reserved fixed width (`CLS = 0`). Toggling `S` (Solo) off restores the prior Mute mask (DAW-style); when any traces are muted, the Legend header displays `N muted · [Unmute All]`.
2. **Unified `CoordinateSpine` (`Subplane 0A`):** Splits cleanly into **two calm tracks**: Track 1 (`14px`) = full-timebase DAW Overview silhouette, draggable emerald viewport window, `2px` red SOA/spec ticks, and passive marker hairlines; Track 2 (`22px`) = `1–2–5` engineering ticks and `A`/`B` cursor drag handles (`[Zoom A↔B]` and `[Clear Cursors]` live on hover/right-click of the `Δt` bridge; `Trigger Lock` displays a draggable level handle & source pill). Auto-bookmarks (`[Startup]`, `[SOA Peak]`) and user pins (`M1..M3`) share **one Marker primitive**. Stacked panes of different X-domains (`.tran` s vs. `.ac`/FFT Hz) automatically decouple X zoom/pan with independent spines. The **Wipe Curtain (`W`)** operates uniformly across Transient Waveforms, Bode, FFT, and the Schematic Thermal/Bias Map (tracks screen-% during pan/zoom; shows disabled explanation if no baseline is pinned).
3. **"Rule of One" Morphing Focus Card (`Plane 2`):** At most **one** contextual Focus Card exists on the canvas at any instant (mutually exclusive with wire sparkline peeks). Hover (`120 ms`, stays alive when moving from component body onto its own pins) opens the compact read-only card in the clearest open quadrant; clicking locks that *exact* card and unfurls its `22px` bottom action strip (`[V] [I] [P] [Knob] [Fault]`); clicking `[Knob]` expands the inline logarithmic slider (with editable min/max bounds, re-center, direct readout entry, `[Pin]` promotion, and magnetic nominal detent) in place; `Esc` peels back one stage (`Knob → Locked Card → Dismissed`). A locked Focus Card auto-dismisses cleanly if its component pans completely off-screen, and NEVER auto-opens during Dashboard/`⌘F` Zero-Mouse Fix Chains.
4. **Strict 4-Color UI Semantic Grammar:** Emerald (`#00E676`), Amber (`#F59E0B`), Crimson (`#EF4444`), Dashed Ghost Slate (`45%`) — strictly separated from the 8-Color Jewel Trace Palette.
5. **Left → Center → Right → Bottom Gravity Flow:** Left (`Dashboard`) controls intent and focuses Center + Right; Center (`Canvas`) drives exploration and updates Right + Bottom; Right (`Inspector`) tunes and updates Center (`55%` non-blanking refresh dim) plus Left & Bottom PASS/FAIL; Bottom (`Drawer`) jumps Center + Right straight to any failing spec, SOA peak, or convergence node.
6. **Unified Motion Rhythm:** Strictly `50 ms` Snap / `110 ms` Glide / `180 ms` Camera (`0 ms` Reduced Motion), zero bounce.
7. **Universal `EngineeringInput` Primitive:** Every editable value box natively supports SI suffixes (`4.7u`, `2.2Meg`), inline math (`5V/20mA`), Unicode paste normalization (`µ`/`μ` → `u`, `Ω`/`Ω` → strip, `−` → `-`, NBSP → strip), horizontal label drag-scrub (`1%` / `⇧ 10×` / `⌥ 0.1×`), `↑`/`↓` stepping, **`⌘E`** E24/E96 snap (never bare `E` or dead-key `⌥E`!), quiet `10M → 10 Meg` pitfall pills (with `[Keep 10 mΩ · Ignore]` for shunts), invalid draft preservation with crimson rim (never wiping typed text), `Esc` revert, and amber `●` unsynced dots (hover peeks `KiCad: 10 kΩ → Local: 4.7 kΩ`).
8. **Architectural Seam Alignment:** Unbroken `32px` horizontal header seam across Left Dock, Center Tabs, and Right Inspector; matching `22px` Watch Strip (when populated) and Bottom Rail; uniform `26px`/`30px` row rhythm; `overscroll-behavior: contain` on all docks so panel scrolling never leaks into canvas zoom or input stepping.
9. **Seamless Mode Continuity:** Switching Companion ↔ Standalone, Workspace Presets `⌘1–⌘4`, or `⌘\` Zen Mode preserves selection, probes, cursors, Bench Knobs, and center viewport anchor cleanly.
10. **Universal `⌥`-Hover Formula X-Ray:** Holding `⌥` while hovering any derived/assumed number peeks a 1-line monospace X-Ray pill showing exact formula, inputs, and timestamp. Clicking while X-Raying pins the pill read-only rather than triggering probe/edit actions (takes priority over `⌥+Click` header expand when directly over a numeric badge; suspended during active `EngineeringInput` typing or `⌥+Scroll` stepping).

### 3.5 Canonical Keymap, WebView Guards & 9-Level `Esc` Precedence Stack
*(Cross-platform rules: `⌘` = `Cmd` on macOS / `Ctrl` on Windows & Linux; `⌥` = `Option` / `Alt` with `keydown` + `keyup` `preventDefault()` suppressing native OS menu focus; physical keys bind via `event.code`, ignore `event.repeat` on tap-vs-hold tools, reset held states on `window.blur`/`visibilitychange`, and guard `event.isComposing` for IME safety; collapsed docks and layers behind `Plane 4` scrims carry HTML `inert`. On macOS, Tauri's Rust menu removes/rebinds native `⌘W`/`⌘R`/`⌘P`/`⌘Q`/`⌘Z` intercepts alongside JS suppression of `⌘+/−/0`, `⌘S`, History Back/Forward swipes, `ctrlKey+wheel` DOM zoom, and release DevTools; top-bar buttons blur back to canvas after click so `Space` freezes Live Bench rather than re-clicking `Stop Live`. No canvas shortcut fires while typing in any text input.)*

| Shortcut | Universal Meaning (Collision-Free) |
|---|---|
| `F5` / `⌘↵` | **Run Active Analyses** (or manual **`Start / Stop Live`** in Live Bench mode — never auto-spins on open) |
| `⌘.` | **Stop Running Simulation / Live Session** (`bg_halt` → `SIGKILL` + pre-warm, smoothly fading live overlays back to `0%` CPU calm state; primary Stop across all OSes, avoiding WebView2's `Shift+Esc` Task Manager trap) |
| `⌘⇧D` | **Non-Destructive Component Bypass:** Cycle selected component(s) through `Active → OPEN (Cutout) → SHORT (Jumper) → Active` in the SPICE deck only (animated schematic overlay, `⌘Z`-reversible, zero `.kicad_sch` mutation) |
| `V` / `I` / `D` / `P` | **Probes:** Voltage (`Click = V(A)`, `Press-Drag A→B` with magnetic wire-snap & rubber-band = `V(A)−V(B)`), Current (`I`), Diff 2-Click Alias (`D`), Power (`P`). Tap toggles persistently; hold `> 200 ms` + act + release snaps back to `Select`. |
| `R` / `B` / `L` | **Tools:** Measure Ruler (`R`, tap/hold), DC Bias Map (`B`, tap/hold), Signal-Flow & High-`di/dt` Loop Spotlight (`L`, tap/hold). |
| `F` | **Universal Fit View** (fits Schematic or all Scope axes cleanly) |
| `W` | **Before/After Wipe Curtain** (Scope, Bode, FFT, and Schematic Thermal/Bias Map) |
| `S` / `M` | **Solo (`S`, restoring prior Mute mask on exit) / Mute (`M`)** selected trace(s) or probe(s) |
| `Q` | **Radial Probe Wheel** (8 wedges on Schematic: `V`, `I`, `ΔV`, `P`, `Virtual Bench`, `Bias Map`, `Signal Flow`, `Cancel`; on Scope: `Fit`, `Cursors`, `Ruler`, `Wipe`, `Align t=0`, `Trigger Lock`, `Annotate`, `Cancel` — supports press-hold-flick-release or tap) |
| `Space` | **On focused button/checkbox:** native activation · **On Canvas Tap (`< 200 ms`, no drag):** Play/Pause Scrubber or Freeze Live Bench · **Hold + Drag:** Pan any canvas (shows grab cursor immediately on hold) |
| `⇧ + Scroll` | **Horizontal Scroll / X-Pan** everywhere (inspects both `deltaX` & `deltaY` since macOS converts `Shift+wheel` to `deltaX`) |
| `⌘1`–`⌘4` / `⌘\` | **Workspace Presets:** `⌘1` Schematic, `⌘2` Split Lab (`50/50`), `⌘3` Scope Focus, `⌘4` Verification Matrix · `⌘\` Zen Mode |
| `1`–`9` | **Live Interactive Bench Switch Hotkeys** (strictly active when Live Bench mode is armed) |
| `[` | **Pop Zoom History Stack** (never collides with deletion!) |
| `Backspace` / `Delete` | **Delete Selected** probe, fault, Virtual Bench element, marker, or annotation pin (never pops zoom) |
| `⌘E` | **E24/E96 Snap** inside `EngineeringInput` (never bare `E` or macOS/EU dead-key `⌥E`) |
| `⌥↵` | **Open KiCad Diff & Sync Gate** (never bypasses diff preview to write disk directly) |
| `⌘K` / `⌘F` / `⌘⇧S` / `⌘,` / `?` | Command Palette (disambiguating multi-instance `Ch 1/R1`) / Scoped Find (matching RefDes, Value, Model, Failed-Spec) / Starred Snapshot / Settings / Context Shortcut Sheet |
| `F6` / `⇧F6` / `⌃Tab` / `⇧⌃Tab` / `⇧+Z` | Cycle focus across active visible panes (including both Split View panes, skipping collapsed drawers) / MRU Tab Forward & Reverse / Maximize Single Scope Pane |
| `⌘Z` / `⇧⌘Z` | **Universal Undo/Redo** (focused text inputs / Lab Notebook retain local character undo; outside text inputs dispatches MVU Undo; Bench Knob drags and `⌥+Scroll` coalesce on `400 ms` idle / `Alt` keyup into 1 entry; re-evaluates dirty state against current `kicad_baseline_value`, echoes `Undid: ...` in status rail, and never silently reverts `.kicad_sch` writes) |

**Canonical 9-Level `Esc` Peel Stack (Strictly One Level Per Press, guarded by `!event.isComposing`):**
1. Abort active **drag / hold gesture** (also triggered on OS `pointercancel`, zero ghost artifacts or Undo entries)
2. Revert & exit active `EngineeringInput` / inline editor (returning focus cleanly to parent canvas)
3. Close `Plane 4` Gate (`⌘K` / KiCad Diff / Pre-Flight Parameter Gate) and restore prior focus
4. Close `Plane 3` Popover / Context Menu / `Q` Radial Wheel
5. Close `⌘F` Floating Find Bar
6. Collapse Focus Card one stage (`Inline Knob → Locked Card → Dismissed`)
7. Exit active transient canvas mode (`Probe / Ruler / Wipe Curtain → Select`)
8. Restore `⇧+Z` single-pane Scope maximize
9. Clear active selection / trace isolation

### 3.6 Gesture Arbitration, Quick-Change, Drag-and-Drop & Hover Matrices
- **Schematic Hit-Target Drag Priority (Select Mode):** `Control Grip / Pot Wiper / Probe Badge / Value Label > Space+Drag Pan > Component Body (pointer drag > 4px toward Bench Knob / Shootout drop zones — avoids Linux WM Alt+Drag interception!) > Empty Canvas Marquee Box-Select`. (`⌘+Drag` on Schematic provides Box-Zoom.) Dragging a `ΔV` probe badge grabs the specific `+` or `−` leg handle hovered; right-clicking any `ΔV` or `I` probe offers **Flip Polarity**.
- **Oscilloscope Hit-Target Drag Priority:** `Plane 2 HUD Corner Grip > Horizontal Spec Band Line > Annotation Pin Tail > Cursor A/B Rail (⇧ snaps to peak/zero-crossing) > Wipe Curtain > Measure Ruler > Box Zoom`.
- **Quick-Change Values (`< 1 s`):** (1) `⌥+Scroll` directly over schematic value text or any component `SignalChip` (`⌥⇧+Scroll` jumps decades, `< 50 ms` warm-worker live re-sim); (2) Double-click schematic value text for borderless inline editor (`↵` local sim + amber `●`, `⌥↵` opens Diff & Sync Gate); (3) Horizontal drag-scrub on any `EngineeringInput` label; (4) Pinned multi-part Bench Knob Strip (`Plane 2`); (5) `⌘K` → `R1 4.7k` → `↵`.
- **Drag-and-Drop Bindings (Tauri Native `onDragDropEvent` for OS Files; Pointer Events for Internal UI):**
  - OS `.kicad_pro`/`.kicad_sch` → open project; `.lib`/`.mod`/`.cir` onto component/Inspector → import & open top-level multi-model selector + visual Pin-Mapper; `.ibs` onto IC/pin → IBIS picker; bench `.csv`/`.wav` onto Scope pane → trigger-aligned bench overlay; datasheet `.png`/`.jpg` onto Model Card/Digitizer → `4×` loupe Curve Digitizer.
  - Document Tab → right half of `Plane 0` (50/50 Split View), along Tab Bar (reorder), or outside window (synced multi-monitor tear-off with explicit `[Re-dock]` button).
  - `SignalChip` → middle of another Scope pane (move), left/right `24px` edge of pane (Primary Left / Secondary Right Y-Axis, max 2 axes per pane), center of another chip (`× − / +` unit-checked math compose), Watch Strip (pin), Sweep tab (plot `Metric vs. Param`), or Lab Notebook (`{{metric}}` / `/plot`).
  - KiCad Pin → SPICE Node in Pin-Mapper (`16px` magnetic bezier latch, swap-safe); Spec ceiling/floor lines on plot; Probe badges onto neighboring wires; Annotation pin callout tails; `Plane 2` HUD corner grips (`12px` magnetic corner snap); Watch Strip tiles & table columns (reorder).
- **3-Tier Hover Timing (`CLS = 0`, `0%` Idle CPU; bounded one-shot timers like `10s` Restore and active progress are exempt):**
  - *Instant (`0 ms` Layer 1):* Pin ring expand (`3px → 5px`), schematic value dotted underline, synchronized Scope crosshair + curve dots, axis gutter resize cursors (`ns-resize`/`ew-resize`), Step 3 card `▶` reveal, collapsed header `+4%` lift, unique-segment truncated path reveal, `⌥`-hover Formula X-Ray, and unsynced `●` inline diff peek.
  - *Intent-Debounced (`60–180 ms`):* `60 ms` debounce on Scope Legend / Schematic Net / Step 1 Warning / Probe Badge isolation; `100 ms` on Step 4 Past Run ghost overlay & Metric-vs-Param waveform preview; `120 ms` on Resize Sash emerald glow, Split-View `⇄` swap reveal, and Single-Focus Component Card (`150 ms` aiming-triangle corridor); `180 ms` stationary wire hover reveals `96×28px` sparkline (mutually exclusive with Focus Card); `350 ms` legend chip hover in fullscreen Scope opens `180×120px` **Schematic Peek** cutout.
  - *Warm-Cascade Tooltips:* `450 ms` cold delay (`Title · hint · [Shortcut]`), `0 ms` instant switch across neighboring toolbar buttons.

### 3.7 Complete Internal Resizers, Right-Click Menus & Optical Invariants
- **All Resizers:** Left/Right dock sashes (`4px` hit zone, `< 160px` snap-collapse to `28px` edge tab, double-click resets default); Stacked Scope sub-pane horizontal seams (double-click equalizes; `< 56px` snap-minimizes to `24px` sparkline strip); Bottom Drawer top seam (`22px` → `75%`; double-click rail cycles `22px ↔ 240px ↔ 75%`); Scope Legend rail (`120px–320px`; `< 90px` snap-collapses to `28px` swatches); Split-View center sash (`25/75..75/25`, double-click `50/50`, `120 ms` hover `⇄` swap); Table column dividers (double-click auto-fits).
- **Complete Object-Aware Right-Click Context Menus (10 Surfaces):** Schematic Wire, Schematic Component, Schematic Empty Space, Document Tab (`Split`, `Pop Out`, `Reveal`), Scope Plot Area (`Auto-Fit`, `Pop Zoom`, `Add Pane`, `Align t=0`, `Trigger Lock`, `Annotate`, `Copy PNG 2× [Dark/Paper + Legend/Cursors]`, `Save View Preset`), Y-Axis Gutter (`Fit`, `Lin/Log`, `Lock Decade`, `Manual Min/Max`, `Add Spec Band`), X-Ruler (`Drop Marker`, `Zoom A↔B`, `Reset Timebase`, `Change X-Axis`), any `SignalChip` (incl. `Flip Polarity` on `ΔV`/`I` and `Move to Left/Right Y-Axis`), Table Column Header (`Sort`, `Columns`, `Copy As Markdown/LaTeX/CSV`), and Past Run Row (`Pin Baseline`, `Wipe`, `Rename`, `Diff`, `Export HTML`, `Delete`).
- **Optical & Hardware Polish:** Native trackpad (two-finger pan + pinch) vs. external mouse-wheel (zoom-under-cursor) detection; `dpr` half-pixel snapped hairlines (`round(x * dpr) + 0.5`); **viewport-sized** Canvas2D backing buffers + cached `Path2D` symbols (zero zoom-OOM); zoom-adaptive schematic LOD (`< 35%`, `35–140%`, `> 140%`); `< 0.2 ms` greedy label collision solver with `1px` leader ticks; custom `14×14px` machined obsidian checkboxes (tri-state `−`); `6px` ghost scrollbars on hover/scroll; unique-segment-preserving truncation; `⌥+Click` expand/collapse all siblings/sub-trees; `⌘+Click`/`⇧+Click`/`⌘A` multi-select in Legend & Probes; smart `⌘V` context paste (`.model`/`.subckt` → Pin-Mapper; comma-separated sweep values → chips); zero `"Are you sure?"` modals for `⌘Z`-reversible actions; toast-free status rail (`✓ Copied` stays strictly inline beside clicked controls).

### 3.8 Per-Subscreen & Flagship Instrument Choreography
- **Pre-Flight Parameter Resolution Gate (`Plane 4`):** Blocking table of missing required parameters with `[Populate All Assumed E24]`, skip-optional toggle, live error count, inline `EngineeringInput`/Model Picker, and direct `Continue → Run`.
- **KiCad Diff & Sync Gate (`Plane 4`):** Contextual ±3-line diff of modified `(symbol ...)` blocks, per-component selective sync checkboxes (`0 ms` diff update), multi-instance `Shared across N instances` warnings (if two local instances of the same reused sub-sheet hold conflicting local edits, blocks auto-merge and displays an explicit per-instance radio chooser before writing), **pre-write file-hash/`mtime` check** (locks `[Write]` with `[Refresh Diff]` if KiCad saved externally while gate was open), clickable `.probio/backups/` path, and 10-second `[Restore Backup]` rail action.
- **Model Picker, Pin-Mapper & Digitizer:** Model Picker shows ratings + `120×50px` static `Id–Vds` preview on arrow/hover, spec search (`"nmos 60v 2a"`), and a top-level multi-model selector when importing multi-`.subckt` vendor `.lib` files; Pin-Mapper handles pin-count mismatches via explicit `Tie to GND/0`, `Leave NC`, or `Tie to Pin X` (persisted cleanly in `Sim.Pins`/`Sim.Params`), plus header hover peeking raw `.SUBCKT` comments; Digitizer provides an `84px` `4×` circular loupe + live fitted curve with RMS error.
- **Stimulus Editor, Netlist & Lab Notebook:** Direct-drag `260×90px` `PULSE`/`SIN`/`PWL` preview vertices + linked `Freq ↔ Period`; Netlist auto-folds `.subckt` blocks, cross-highlights schematic lines/nets, and uses an explicit amber `Scratch Mode (Detached)` pill with `[Reset to KiCad Netlist]`; Lab Notebook persists in a clean sibling `probio-notes.md` referenced by `probio.toml`, supporting `{{metric}}` live chips and `/plot` embedded vector charts.
- **Flagship Instruments:**
  - *Switching FRA:* Progressive live Bode dots (`14 / 24 pts`), click dot → `Plane 3` sine-correlation mini-scope, amber THD/SNR guard with 1-click single-point retry.
  - *Electro-Thermal `Tj(t)`:* Package presets (`SOT-23`..`TO-220`), coupled `°C` Scope pane with crimson `Tj_max`, runaway alert pushing `Tj_peak` to KiCad PCB via `probio-kicad-plugin`.
  - *PVT Corner Matrix:* Tag-chip builder (`Process × Supply × Temp`) with corner-count/time estimate, interactive Pass/Fail grid with `★ Worst` badges, hover isolates Scope curve, click spec row opens sorted best→worst ranking.
  - *Measurement-vs-Parameter:* Drag Measurement onto Sweep tab, click point jumps Scope straight to that step, auto-pins peak diamond, supports spec shading & `W` Wipe Curtain.
  - *Magnetic Core:* Flux over one cycle against saturation, losses, temperature, and cores to try instead.
  - *IBIS & Compliance Eye/Jitter:* `.ibs` corner picker with `I–V`/`V–t` previews, cached emerald heat-density Eye, compliance masks (`USB 2.0`, `CAN-FD`, `100BASE-TX`, draggable `Custom`), crimson violation count, `Rj`/`Dj` strip, trajectory hover highlighting bit sequence on Scope.
  - *`.meas` & Templates:* Starter packs (*Buck*, *Op-Amp*, *MOSFET*, *Audio*, *Digital*) with auto net binding; typing `.meas` rules renders live translucent `TRIG`/`TARG` pins directly on the Scope; failed clauses show actual signal `[min .. max]` inline.
  - *Live Interactive Bench:* Hinged `SW` click toggle (`[1]..[9]` hotkeys), hold-to-close `PB`, direct schematic `RV` wiper drag, true-color LED glow (`OVERCURRENT` halo), `H`/`L`/`Z` logic badges, rolling Scope with `Space` freeze (`0%` CPU paused/exited).
  - *Optimizer, PDN, Power Sankey, FMEA, Smith & Audio/SCPI:* Optimizer shows live convergence curve + `[Stop & Accept Best]` + E-series delta; PDN features draggable `Z_target` line + anti-resonance contributor hover; Power Sankey links nodes to schematic/PCB; FMEA sorts by severity with 1-click fault application; Smith Chart reads `R + jX Ω`, VSWR circles, `K`-factor, and `.s2p` drop; **Audio Dry/Wet Audition** runs via native Rust `cpal` lock-free ringbuffer (or Web Audio `AudioWorklet`) with master volume, **mandatory soft output limiter / clip guard**, loop markers, and transport; **SCPI Bench Capture** provides connection pill, device/timeout/reconnect controls, channel map, and trigger-arm strip.

### 3.9 Scale, Failure, Concurrency & Multi-Window Edge States
- **Small Laptop (`1280×720`) Responsive Rules:** Below `500px` Scope pane width, Legend auto-compacts to `28px` swatch pills; below `1360px` total width during Split View, side docks offer automatic overlay-drawer collapse so plot width never starves below `360px`; Watch Strip shows `+N` overflow badge; crowded pins cluster badges (`+3`).
- **Large Schematics & Multi-Instance KiCad Sub-Sheets:** When one `.kicad_sch` file is instantiated multiple times (`Ch 1..Ch 4`), the sheet tab/breadcrumb exposes an **Active Sheet Instance Selector** keyed by full hierarchical UUID path, and Signal-Flow Spotlight (`L`) renders clickable sheet-edge jump portals. Lists (Verification, Probes, Find) virtualize smoothly for 1,000+ components with grouping (`By Sheet`, `Missing`, `By Class`); `[Auto-Probe Outputs]` caps initial selection sensibly (max 6 key output nets).
- **20+ Traces & Numerical Safety:** Beyond the 8-color jewel palette, trace `#9+` pairs extended high-contrast hues with clean secondary stroke patterns; stacked Scope panes scroll cleanly above 4 panes; **mid-run divergence** retains valid prefix with dashed crimson termination marker and clamps auto-fit against `1e308` blowups; `NaN`/`±Inf` break strokes cleanly with dot markers; flat DC enforces `±5%` (min `±10 mV`) Y span; **Log-scale `≤ 0`** masks non-positive points with an inline amber pill (`Log: N pts ≤ 0 hidden · [|x|]`); incompatible unit math (`V + A`) or cross-domain drops (`.ac` onto `.tran`) show a clean inline refusal hint.
- **Worker Crash & Concurrency Resilience:** A `probio-sim-worker` crash (`SIGSEGV`/`SIGABRT`/OOM) reads the parent-owned `mmap` heartbeat slot and displays a structured **Crash Recovery Card** in Console & Status Rail (`Worker crashed · t = 1.4 ms · Suspect: M1 · [Show Deck] [Safe Retry] [Copy Report]`) while keeping the UI 100% responsive. Bench Knob scrubbing runs on the reserved warm interactive worker slot so it never deadlocks behind a background batch.
- **External KiCad Saves, Ownership & Portability:** External `.kicad_sch` and `probio.toml` reloads are **batch-debounced together** (for clean `git checkout`s) and **buffered while pointer is down** (applied on `pointerup`); via `KicadIpcPort` (with capability negotiation), an amber `KiCad has unsaved edits` dot warns when available; deleted/re-annotated KiCad UUIDs transition probes/edits into an explicit `Orphaned` state (`⚠ M1 missing · [Remap] [Remove]`). `probio.toml` (`schema_version = 1`, preserving unknown fields, keying components by hierarchical UUID path + readable refdes hint) stores Git-portable testbenches, specs, View Presets, Annotation Pins, Measurement Templates, and reference to sibling `probio-notes.md`; `.probio/` (local/gitignored, with configurable disk-cap cleanup in `⌘,`) stores `.probio/backups/`, cached `.raw` runs, starred snapshot payloads, and `ui-state.json` — after `git clone`, Probio opens cleanly from `probio.toml` with zero broken references. Read-only directories fall back to temp sessions (`Read-Only` pill); malformed config shows a non-blocking recovery banner.
- **Multi-Window Pop-Out Lifecycle & First-Run Recovery:** Secondary `WebviewWindow` creation MUST execute inside an `async` Tauri command (preventing Windows WebView2 deadlocks); popped-out windows include an explicit `[Re-dock]` button (Wayland-safe); closing the main window closes synced pop-outs cleanly after pending save checks; live monitor unplug clamps both main *and* popped-out windows onto connected displays; `⌘K`/`?`/Diff Gate open on the currently focused window; Linux/Wayland/NVIDIA installs document the `WEBKIT_DISABLE_DMABUF_RENDERER=1` fallback. On first run with missing `libngspice`/`kicad-cli`, Probio opens an actionable **Environment Recovery View** (`Browse…` + auto-detect + clear degraded-mode note that schematic & `.raw` inspection still work; note whether `kicad-cli` or native netlist extraction is active). Multi-GB `.raw` or large multi-sheet loads show non-blocking cancellable progress skeletons.
- **Minimal 4-Section Settings (`⌘,`):** `Engine & KiCad` (paths, `.probio/` cache cap), `Defaults & E-Series` (E24/E96, Temp, Derating), `Density & Appearance` (`Compact | Cozy`, `Reduced Motion`, `High Contrast`), and `Keybindings` (click-to-record + conflict warnings).

---

## 4. Functional Requirements

### 4.1 KiCad First-Class Integration (`FR-KICAD`)
- **FR-KICAD-01 (Native S-Expression Parsing):** Parse KiCad 8, 9, and 10+ `.kicad_pro` and `.kicad_sch` files natively in Rust without requiring KiCad to be open. Emit non-fatal forward-compatibility warnings for newer schema revisions and clear guidance for unsupported legacy KiCad 5 `.sch` files.
- **FR-KICAD-02 (Embedded `(lib_symbols ...)` Vector Geometry):** Parse and render exact embedded symbol graphics (`polyline`, `rectangle`, `circle`, `arc`, `pin`, transforms, rotation, mirror, multi-unit symbols) from `.kicad_sch` so schematics match KiCad Eeschema with `0.00 mm` pin-to-wire connectivity.
- **FR-KICAD-03 (Hierarchical & Multi-Instance Sheets):** Recursively load `(sheet ...)` sub-sheets with cycle detection, canonical path-traversal guards, multi-instance UUID resolution (`Ch 1..Ch 4`), tab/breadcrumb navigation, and cross-sheet net resolution.
- **FR-KICAD-04 (Lossless CST Surgical Write-Back):** Parse `.kicad_sch` into a span-preserving Concrete Syntax Tree (CST) preserving original whitespace, `CRLF`/BOM, comments, ordering, Unix file mode bits, and properly escaping S-expression quotes/backslashes/newlines. Writing back KiCad's native `(property ...)` allow-list (`Value`, `Tolerance`, `Power_Rating`, `Sim.Library`, `Sim.Name`, `Sim.Device`, `Sim.Pins`, `Sim.Params`) and the native boolean symbol flag node `(exclude_from_sim yes|no)` MUST verify file hash/`mtime`, warn/resolve conflicting edits across multi-instance sub-sheets, patch only the targeted symbol UUID block, save a timestamped backup under `.probio/backups/`, create its atomic temp file in the **same directory** as `.kicad_sch` (avoiding `EXDEV`, with Windows sharing-lock retry), suppress watcher events for both temp and target filenames, pass round-trip parse validation, and display a selective diff preview before committing.
- **FR-KICAD-05 (Two-Tier Live Sync):**
  - *Tier 1 (Default, Offline-Safe):* Debounced (`~250 ms`) filesystem watcher (`notify`) batching `.kicad_sch` and `probio.toml` together (clean `git checkout`) with self-write suppression and mid-drag reload buffering.
  - *Tier 2 (Optional KiCad 9+ Live IPC):* Adapter behind `KicadIpcPort` with explicit capability negotiation (Pcbnew PCB highlighting available immediately; Eeschema selection/unsaved-buffer hooks enabled as supported by the installed KiCad IPC version, with graceful Tier-1 fallback).
- **FR-KICAD-06 (Post-Layout `.kicad_pcb` Parasitic Extraction):** Parse `.kicad_pcb` board stackups, copper tracks, and vias to compute trace resistance, inductance, via parasitics, and characteristic impedance (`Z0`), injectable into simulation decks via a single Dashboard toggle.
- **FR-KICAD-07 (Netlist & Topology Reconciliation):** Use `kicad-cli sch export netlist --format spice` writing to an isolated temp output path (so read-only project sessions succeed), with a native Rust connectivity fallback when `kicad-cli` is absent. Resolve `${KIPRJMOD}` / `${KICAD*_SYMBOL_DIR}` paths in `Sim.Library` alongside canonical path guards, explicitly expand `Sim.Params` parasitics (`ESR`/`DCR`/`Rser`) inside Probio's deck builder so `kicad-cli` and Probio runs agree, normalize power nets (`GND`, `AGND`, `DGND`, `0`), and reconcile symbols/nets against solver vectors.
- **FR-KICAD-08 (Side by Side with KiCad):** Through KiCad's own API (KiCad 9+, local socket or named pipe, off until the user turns it on in KiCad), Probio uses the open board including what is not saved, follows and sets its selection, and changes track widths as one step that KiCad can undo. It looks when its window gets the focus and never polls. Without the API everything works from the files. The plugin only adds an **"Open in Probio"** button to the board editor and is installed when the user asks for it.
- **FR-KICAD-09 (Clean Ownership Separation via `probio.toml` + `probio-notes.md`):** Persist all Git-portable simulation configuration (`schema_version = 1`, preserving unknown fields, keying components by hierarchical UUID path + readable refdes hint: analyses, stimulus sources, probes, Virtual Bench elements, spec bounds, View Presets, Annotation Pins, Measurement Templates) in `probio.toml` alongside `.kicad_pro`, and Lab Notes in a sibling `probio-notes.md`, keeping `.kicad_sch` clean of transient state.

### 4.2 Component Parameter Enforcement, Models & Real-World Physics (`FR-PARAM`)
- **FR-PARAM-01 (Declarative Per-Class Schema):** Enforce readiness across all 16+ device classes (`R`, `C`, `L`, `D`, `Zener`, `LED`, `BJT`, `MOSFET`, `JFET`, `OpAmp`, `Comparator`, `Regulator`, `Switch`, `Transformer`, `Source`, `Subcircuit`, `DNP/Mechanical`) with `REQUIRED_BEFORE_RUN`, `REQUIRED_FOR_MC_SOA`, and `OPTIONAL_PARASITIC` severities.
- **FR-PARAM-02 (SI & SPICE Pitfall Guards):** Reject placeholder values (`~`, `R`, `C`, `TBD`, `?`), read `10M` on a resistor as 10 megaohms, flag the classic SPICE `10M` (= `10 milli`, not `10 Meg`) hazard on other parts with 1-click correction and `[Keep 10 mΩ · Ignore]` override for intentional shunts, and validate engineering units strictly.
- **FR-PARAM-03 (Curated Model Library & Vendor `.lib` Importer):** Bundle a verified library of common diodes, BJTs, MOSFETs, op-amps, and regulators with datasheet ratings; support vendor `.lib`/`.mod`/`.cir` import with automatic `.model`/`.subckt` pin extraction and interactive visual Pin-Mapper (including mismatch handling).
- **FR-PARAM-04 (Assumed Defaults Transparency):** Allow 1-click E24/typical default population explicitly badged `Assumed` until verified and synced back to KiCad.
- **FR-PARAM-05 (Real-World Component Physics — MLCC DC-Bias & Saturation):** Map KiCad `MPN` / `Package` / `Dielectric` fields to real-world derating models: MLCC DC-bias capacitance collapse, inductor soft `Isat` saturation curves, ESR/DCR parasitics, and thermal `RθJA` rise.
- **FR-PARAM-06 (Offline Datasheet Curve Digitizer — PNG → SPICE):** Import a datasheet curve image (`Id vs Vds`, `C_MLCC vs Vdc`, `L vs Idc`), calibrate axes with `4×` loupe, trace interactively, and generate a behavioral SPICE `TABLE`/`.model`.

### 4.3 Simulation Engine, Virtual Bench & Advanced Analyses (`FR-SIM`)
- **FR-SIM-01 (Engine Discovery & `probio doctor`):** Auto-discover KiCad-bundled `libngspice`, system `ngspice`, XSPICE codemodels, OpenVAF/OSDI libraries, and `kicad-cli`.
- **FR-SIM-02 (Pluggable Multi-Engine Architecture):** Abstract `SimEngine` trait supporting `libngspice` (default), OpenVAF/OSDI Verilog-A compact device models (GaN HEMT, SiC MOSFET, BSIM-CMG), and optional parallel `Xyce` backends.
- **FR-SIM-03 (Core Analyses):** `.op`, `.dc`, `.ac`, `.tran` (with auto timestep suggestion), `.noise`, `.tf`, `.pz`, and `.temp` sweeps.
- **FR-SIM-04 (Warm-Worker Bench Knobs):** Interactive logarithmic sliders / `⌥+Scroll` E24 tuning backed by a reserved warm `probio-sim-worker` slot (`< 50 ms` re-sim for small/medium circuits) with E12/E24/E96 snapping and KiCad write-back.
- **FR-SIM-05 (Zero-Mutation Virtual Bench Elements):** Non-destructive schematic overlays (net cut, jumper, `10 pF // 10 MΩ` probe load, per-component `OPEN`/`SHORT` faults, and Tian/Middlebrook AC loop-gain injection probes) modifying only the generated deck.
- **FR-SIM-06 (Statistical, Reliability & Device Suites):**
  - Parallel yield study (tolerances from KiCad): failure odds with a 95 % confidence interval, rare failures by importance sampling, the worst case, `Cpk`, the share of the spread each part causes, and the tighter tolerances that would do.
  - Radiated emissions of the board and its cables: an upper bound for each repeating signal against CISPR 32 and FCC limits, the place on its track to blame, and changes with their effect.
  - Characteristic and differential impedance along tracks on any layer, from the cross-section of the board, with its delay, loss, the length from which it matters, and the width that meets a target.
  - Crosstalk between tracks on a layer: the peak voltage at the end of the disturbed net from coupled lines solved in time, the neighbour and place to blame, and changes with their effect.
  - Differential pairs (USB, PCI Express, HDMI, DisplayPort, SATA, MIPI, Ethernet, CAN, LVDS): impedance, length match, vias, branches and planes against published limits, and the worst-case eye of the tracks.
  - Assumptions about nets, parts and the board in `probio.toml` (`[[assumptions]]`), shared by all analyses, the command line and the MCP server.
  - Timestamped Transient SOA Stress Auditor + Stress BOM CSV export.
  - Parallel Drop-In Part Substitute Shootout Matrix (`2–6` candidate parts side-by-side).
  - Parallel Automated FMEA (`OPEN` / `SHORT` fault sweep).
  - MOSFET & BJT Curve Tracer (`Id vs Vds`, `Id vs Vgs`, `Ic vs Vce`) with Load Line & Q-Point.
  - 2-Port RF S-Parameters (`S11`, `S21`, `S12`, `S22`), Smith Chart, and stability factor.
  - Root-Cause SPICE Convergence Pinpointer & Rescue mapping failing nodes directly back to KiCad symbols & pins with 1-click non-destructive fixes.
- **FR-SIM-07 (Automated Goal-Seek & E-Series Optimizer):** Parallel derivative-free optimizer solving for E12/E24/E96 component values meeting multi-objective design targets.
- **FR-SIM-08 (Mixed-Signal Digital Co-Simulation):** Tightly coupled digital/analog co-simulation supporting Verilog (Verilator) and native Rust behavioral blocks alongside SPICE analog subcircuits.
- **FR-SIM-09 (Switching-Circuit Time-Domain FRA):** Parallel swept-sine small-signal perturbation via the Tian/Middlebrook virtual probe directly on real switching `.tran` decks for true closed-loop Gain/Phase Margin Bode plots.
- **FR-SIM-10 (Electro-Thermal Co-Simulation — Dynamic `Tj(t)`):** Foster/Cauer `Z_th(t)` RC thermal networks coupled with instantaneous `P(t)` and temperature-dependent `Rds(on)(Tj)` / `Vbe(Tj)`.
- **FR-SIM-11 (PVT Corner Matrix):** Structured `Process × Voltage × Temperature` corner sweeps across parallel workers with Pass/Fail Matrix and worst-case corner identification.
- **FR-SIM-12 (Magnetic Core):** Saturation, core loss (iGSE on measured losses of real ferrites), winding loss and temperature of an inductor from its simulated current, with the smallest cores, turns and gaps that would do.
- **FR-SIM-13 (IBIS `.ibs` Buffer Import & Compliance Eye/Jitter):** IBIS I/O buffer models with cached heat-density compliance eye masks and `Rj`/`Dj` jitter decomposition.
- **FR-SIM-14 (Manual-Armed Live Interactive Bench Mode):** Explicitly user-started (`▶ Start Live` / `F5`) and user-stopped (`■ Stop` / `⌘.`) live interactive simulation session with **zero unsolicited auto-run** when opening a project. Supports toggleable switches (`SPST`/`SPDT` via `1`–`9`), momentary pushbuttons, direct schematic potentiometers, LED/logic indicators, rolling/triggered Scope, **state-preserving live tweaks** (seeding `.ic` capacitor voltages and inductor currents across interactive component/switch edits so the circuit responds like powered bench hardware), instant `Space` Freeze/Scrub over the rolling ringbuffer (`0%` CPU while frozen or stopped), opt-in directional current-flow chevrons scaled to `log10(|I_branch|)`, and explicitly user-pinnable on-schematic `V`/`I`/`P`/`Tj` telemetry callout pills.
- **FR-SIM-15 (Non-Destructive Component Bypass & Quick-Fault Cycling):** Single-shortcut (`⌘⇧D`) and Focus Card cycling of any component through `Active → OPEN (Unpopulated Cutout) → SHORT (0 Ω Jumper)` strictly in the generated SPICE deck with crisp animated schematic overlays, full Undo/Redo integration, and zero `.kicad_sch` modification.
- **FR-SIM-16 (Offline Subcircuit Design Calculators):** Lightweight `Plane 3` / `⌘K` offline engineering calculators (RC/RLC filter cutoff, E24/E96 voltage divider solver, Buck/Boost inductor & ripple estimator, Op-Amp gain/bias resistor matcher, and copper trace current/impedance) capable of applying computed E-series values directly to selected schematic components for instant re-simulation and optional KiCad Diff & Sync.

### 4.4 DSP, Measurements, Bench Correlation & Hardware CI (`FR-DSP`)
- **FR-DSP-01 (Streaming Rawfile Reader & Uniform Resampling):** Stream binary and ASCII SPICE `.raw` files from disk — including interleaved complex `(Re, Im)` `.ac`/`.noise`/`.sp` vectors and concatenated multi-plot `.step`/MC `.raw` files — with O(screen_buckets) memory. Automatically apply uniform/interpolated resampling (with anti-aliasing for FFT) on variable-timestep `.tran` data before FFT, `.wav`, Baseline `V1 − V2`, or `W` Wipe Curtain operations.
- **FR-DSP-02 (Expression Calculator, Measurements & `.meas` Compatibility):** Unit-aware expression engine, full SPICE `.meas` (`TRIG`/`TARG`/`FIND`/`WHEN`) compatibility with live visual trigger pins, 1-click Domain Measurement Templates, automatic Derived Scalar Measurement-vs-Parameter plotting, live standard measurements, `A`/`B` cursors, and `▲/▼` baseline deltas.
- **FR-DSP-03 (Domain Analyzers):**
  - FFT (`Hann`/`Blackman-Harris`/`Flat-Top`), THD, THD+N, SFDR, SNR, ENOB, harmonic `-dBc` pins, CISPR/FCC EMC masks.
  - SMPS / Power Electronics: efficiency, ripple, switching/conduction loss, saturation margin, and Interactive Power Tree & Thermal Sankey Waterfall.
  - PDN Target Impedance Analyzer (`100 Hz – 100 MHz` with ESR/ESL + PCB inductance vs. draggable `Z_target` mask).
  - Filter & Loop Stability (`-3 dB`, ripple, group delay, GM/PM, port impedance `Z(f)`).
  - Differential Pair & Common-Mode Intelligence (`V_dm`, `V_cm`, CMRR).
  - Audio & Bench Correlation: 16-bit PCM `.wav` read/write, Real-Time Dry/Wet A/B Audition (with mandatory soft output limiter), 2-tone IMD, bench oscilloscope `.csv` auto-align overlay.
  - Digital & SI: parallel bus & 8N1 UART decoding, eye diagram, setup/hold timing, TDR `Z(t)`.
- **FR-DSP-04 (Live Bench Oscilloscope Integration — SCPI):** Optional `BenchInstrumentPort` adapter over USBTMC/LAN (and CSV fallback) to capture and overlay physical PCB waveforms.
- **FR-DSP-05 (Plain-English Circuit Linter & Operating-Point Diagnostics):** Automated plain-English anomaly detection after `.op`/`.tran` (cutoff, rail saturation, floating gate, MLCC DC-bias collapse, reversed polarity).
- **FR-DSP-06 (Git-Native Hardware CI Gate & Scriptable Export — `probio.toml` & `probio verify`):** Declarative `probio.toml` verification with deterministic CI exit codes, Markdown PR regression tables, and `--json`/`--csv`/`--parquet` CLI exports.
- **FR-DSP-07 (Self-Contained Interactive HTML Design Review Bundles):** Single offline `.html` export containing crisp SVG schematic, LOD-capped zoomable waveforms, spec pass/fail summary, SOA Stress BOM, Annotation Pins, and Living Lab Notes (`probio-notes.md`), with strict HTML/JS string escaping for XSS safety.
- **FR-DSP-08 (Unified Physics Review & Parallel Candidate Reviewer):** Present a calm **Simulation Readiness** model-match report on every KiCad project open, consolidate readiness, ERC/Linter, SOA/Thermal, PVT, and FMEA diagnostics into a single hierarchical **Physics Review** tree with click-to-spotlight (`180 ms` glide + `20%` ambient dim), and surface Run History, PVT corners, Monte Carlo outliers, Optimizer solutions, and Substitute Shootouts as scannable **Candidate Cards** (Pass/Fail dot, spec margin bar, baseline delta) with hover ghost-peek and 1-click Wipe Curtain comparison.
- **FR-DSP-09 (Local Model Context Protocol Server — `probio mcp`):** Pure-Rust, zero-Node, offline-first MCP server exposed via `probio-cli` (`probio mcp` over stdio or `0600` local socket) allowing local coding and hardware automation tools to inspect KiCad schematic connectivity/properties, execute `libngspice` simulations, query `f64` waveform measurements and `probio verify` spec gates, and propose reviewable lossless CST write-back diffs — strictly confined to authorized workspace paths with zero cloud dependency.

---

## 5. Non-Functional Requirements & Engineering Budgets

### 5.1 Performance Budgets (Modest & High-Spec Hardware)
- **NFR-PERF-01 (Idle CPU):** `0%` CPU utilization when idle. Zero always-on background repaint or animation timers.
- **NFR-PERF-02 (Cold Start):** Desktop UI interactive in `< 500 ms` warm / `< 1.0 s` cold; CLI `probio doctor` in `< 150 ms`.
- **NFR-PERF-03 (Interactive Frame Time):** Hover, cursor scrub, and playhead overlay redraw MUST complete in `< 2 ms` (target `< 0.5 ms`) via two-layer cached rendering.
- **NFR-PERF-04 (Large Dataset Decimation):** 1,000,000-point `f64` min/max envelope decimation MUST preserve 1-sample glitches with zero loss and complete in `< 2 ms` native Rust release (`< 8 ms` debug).
- **NFR-PERF-05 (Memory Footprint):** Host Rust process `< 80 MB` RSS idle (with 1 warm interactive worker and lazy batch workers; OS WebView helper memory tracked separately); streaming `.raw` decimation bounded to O(screen_width).
- **NFR-PERF-06 (Reduced Motion Mode):** Built-in `Reduced Motion` setting collapsing all `50 / 110 / 180 ms` transitions to `0 ms`.

### 5.2 Correctness, Precision & Reliability
- **NFR-ACC-01 (Double-Precision Invariant):** All electrical quantities, waveform storage, expressions, FFT bins, and measurements MUST use IEEE 754 `f64`. `f32` is permitted strictly at final screen-space rasterization.
- **NFR-REL-01 (Crash Isolation):** Native SPICE execution MUST run inside isolated worker processes (`probio-sim-worker`) with structured crash recovery in UI & CLI.
- **NFR-REL-02 (Data Safety):** `.kicad_sch` writes MUST check file hash/`mtime`, store timestamped backups in `.probio/backups/`, write atomically (with Windows lock retry), and pass round-trip parse validation.

### 5.3 Security & Privacy
- **NFR-SEC-01 (SPICE Deck, `.spiceinit` & OSDI Injection Hardening):** Spawn `probio-sim-worker` with `cwd` in an isolated empty temp directory and point `SPICE_SCRIPTS` strictly at a trusted KiCad/OS `spinit` path so project-local `.spiceinit` files cannot execute prior to sanitization. Reject or neutralize `.control`, `shell`, `sys`, `wrdata`, `write`, `source`, `compose`, `alias`, `echo >`, backtick expansion, untrusted `pre_osdi`/`codemodel` native `dlopen` directives, and `+` line-continuation / embedded-newline splits injected via schematic properties or untrusted values.
- **NFR-SEC-02 (Path Traversal Guard & WebView CSP):** Sub-sheet `.kicad_sch` and `.include`/`.lib` resolution MUST resolve KiCad variables (`${KIPRJMOD}`, `${KICAD*_SYMBOL_DIR}`), canonicalize paths, and block directory escapes unless explicitly authorized. `probio-desktop` MUST enforce a strict Tauri v2 CSP (`default-src 'self'`, zero `unsafe-eval`, zero external origins), minimal scoped Capabilities, and strict HTML/text escaping for all rendered `.kicad_sch`, `.SUBCKT`, and `probio-notes.md` content.
- **NFR-SEC-03 (Offline-First Zero Telemetry):** Zero analytics, zero background network traffic; any optional update check must be opt-in.

### 5.4 Visual Identity & Ergonomics
- **NFR-UX-01 (Visual Identity):** Canonical Stealth Matte Obsidian palette (`#070908`, `#0D110F`, `#111714`, `#151C19`, `#1B231F`), Surgical Emerald primary accent (`#00E676` / `#2CF296`), warm ivory ink (`#F7F4EC`), strict 4-color UI semantic grammar, `tabular-nums` for all numeric readouts, and the **Manta Glider** brand mark (`assets/brand/probio-mark.svg`).
- **NFR-UX-02 (Keyboard & Export Polish):** Full keyboard navigation (`F6`, `⌘K`, `⌘F`, `⌘1–⌘4`, canonical `Esc` peel stack), High-Contrast theme preset in `⌘,`, and clean `Obsidian Dark` vs. `Crisp Paper White` vector exports.

---

## 6. Phased Delivery Roadmap

- **Phase 1 — Foundation (`v0.1–v0.3`):** `probio-core` (`f64` SI parser, streaming `.raw`, `< 2 ms` envelope decimation, FFT/measurements), `probio-kicad` (S-expr CST parser/writer, `(lib_symbols)` geometry, multi-instance hierarchical sheets, 16-class parameter schema, curated model library, `notify` watcher), `probio-sim` + crash-isolated `probio-sim-worker` (`libngspice` C FFI), `probio-cli` (`doctor`, `check`, `run`, `verify` + `probio.toml`).
- **Phase 2 — Probium UI & Core Verification (`v0.4–v0.6`):** Pure-Cargo Tauri v2 **Probium UI** (5-plane `tokens.css`, 10 Cohesion Laws, Canvas-First `42px` Mode Rail + collapsible drawer, unified Physics Review with Spotlight+Dim camera glide, Parallel Candidate Reviewer cards, precision micro-animation grammar, full-bleed KiCad schematic & Multi-Pane GPU Scope + 1-click Split View + synced multi-monitor pop-outs, Context Properties Inspector + Pin-Mapper + KiCad write-back), warm-worker Bench Knobs with ghost-trail trace morphing, Virtual Bench probes & `⌘⇧D` Component Bypass, Offline Design Calculators, Circuit Linter, `.meas` & Domain Measurement Templates, Measurement-vs-Parameter plots, PVT Corner Matrix, parallel Monte Carlo / Tornado / WCA, SOA Stress BOM, and FMEA.
- **Phase 3 — Flagship Capabilities (`v0.7–v1.0+`):** Manual-Armed Live Interactive Bench Mode (with state-preserving `.ic` tweaks, `Space` freeze/scrub, opt-in current-flow chevrons, and user-pinnable schematic telemetry callouts), Switching-Circuit Time-Domain FRA, Electro-Thermal `Tj(t)` co-simulation, Magnetic `B–H` Core Hysteresis viewer, IBIS `.ibs` + compliance eye/jitter, post-layout `.kicad_pcb` trace parasitics, MLCC DC-bias & inductor `Isat` physics, E-series Goal-Seek Optimizer, Self-Contained Interactive HTML Review Bundles, Local `probio mcp` Server, Git PR Markdown regression reports, KiCad 9+ live IPC adapter & `probio-kicad-plugin`, OpenVAF/OSDI & optional `Xyce` backend, SCPI live bench oscilloscope capture, and Verilator/Rust mixed-signal co-simulation.

---

## 7. Verification & Quality Gates

1. **Automated CI (`macOS`, `Linux`, `Windows`):** `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --all-targets`.
2. **Boundary & Invariant Tests:** Automated verification that domain crates have zero UI dependencies, CST write-back preserves unmodified bytes identically, SPICE deck sanitizer blocks all injection vectors, and `f64` decimation never drops 1-sample glitches.
3. **Performance Benchmarks:** Automated benchmarks enforcing `< 2 ms` 1M-point decimation and `< 0.1 ms` spatial hit-testing.
4. **Golden KiCad Corpus:** End-to-end verification against real KiCad 8/9 multi-sheet & multi-instance schematics and diverse semiconductor models.
