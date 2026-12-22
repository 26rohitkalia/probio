# Probio — Software Requirements Specification (SRS)

- **Document Version:** 2.0.0-clean
- **Status:** Audited Baseline Architecture, Probium 10-Law UI & Complete Edge-State Spec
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
   - `apps/probio-sim-worker` executes `libngspice` via direct Rust C FFI inside isolated child processes communicating over length-prefixed binary IPC / shared memory. A segfault or infinite convergence hang inside C solver code cannot crash the desktop UI, can be cancelled instantaneously, and enables both a reserved low-latency interactive worker (`< 50 ms` Bench Knob tuning) and multi-core parallel batch execution (Monte Carlo, PVT Corners, FRA, FMEA, Optimization).
   - `apps/probio-desktop` hosts a **pure-Cargo Tauri v2** OS-native WebView (`WKWebView` / `WebView2` / `WebKitGTK`) serving zero-build native ES modules + `tokens.css` (zero Node.js, zero Bun, zero `node_modules`) to render **Probium UI** with two-layer GPU-accelerated Canvas2D/WebGL canvases.

---

## 3. Probium UI Architecture & Interaction Specification

### 3.1 4-Zone Docked Workbench Layout
**Probium UI** organizes the workbench into four calm, predictable zones with KiCad documents at the center:

```text
┌──────────────────────────────────────────────────────────────────────────────┐
│ [Project ▸ sheet.kicad_sch ⎇ main]  [V|I|D|P|Virt]  [Split ◫] [⌘K] [▶ Run ▾] │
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
│   ☑ Transient     │      Schematic ◫ Multi-Chart Scope) │ [Sync to KiCad ⌥↵] │
│   ☐ AC / Bode     │                                     │                    │
│   ☐ Monte Carlo   │                                     │                    │
│   [ Run Setup ]   │                                     │                    │
│                   │                                     │                    │
│ ▸ 4. Results      │                                     │                    │
├───────────────────┴─────────────────────────────────────┴────────────────────┤
│ ▸ Problems (2) | Specs (PASS) | Console | Scrub ······· [Zoom 100%] [4 warm] │
└──────────────────────────────────────────────────────────────────────────────┘
```

- **Minimal Top Chrome (`38px`, Unified Native Titlebar):** Respects macOS left traffic-light inset and Windows right caption inset cleanly. Contains strictly 5 calm clusters:
  1. Project / hierarchical sheet breadcrumb (with active sheet-instance selector & subtle `18px` `⎇ branch` pill when in a Git repo)
  2. Probe mode strip (`Select | V | I | D | P | Virtual Bench ▾`, active button shows a dot of the next trace color; `Virtual Bench ▾` selects `Net Cut`, `Jumper`, `10 pF // 10 MΩ Scope Load`, `⟳ FRA Probe`, or `OPEN`/`SHORT` fault)
  3. 1-click Split View (`◫`)
  4. Command Palette (`⌘K`)
  5. **Single primary emerald beacon** (`[ ▶ Run | ▾ ]`) — left click (`F5` / `⌘↵`) runs enabled analyses and morphs in-place (`CLS = 0`) into crimson-bordered `■ Stop` with inner progress fill; right `16px` chevron menu contains `Run Active Analyses`, `Run Last Single Analysis`, `Run & Verify Specs`, `Mode: Batch Sim | ⚡ Live Bench`, `Auto-Run on KiCad Save [✓]`, `Stop All Workers`, and `Restart Worker Pool`.
- **Left Dock — 4-Step Guided Simulation Dashboard (Collapsible):**
  1. **Verification:** Live checklist (`Parameters`, `Models`, `ERC`, `Circuit Linter`). Single-click highlights the part and focuses its Inspector `Value` box pre-selected (**Zero-Mouse Fix Chain**: type value + `↵` auto-advances to the next missing part); double-click opens inline edit/model picker directly.
  2. **Preparation:** Unified editor for stimulus sources (each with a clickable `36×14px` live vector waveform glyph popping a `Plane 3` visual editor), Virtual Bench elements, and placed probes.
  3. **Analysis Setup:** Clean collapsible analysis cards (`OP`, `DC`, `AC/Bode`, `FRA`, `Transient`, `Noise`, `Monte Carlo`, `Tornado/WCA`, `PVT Corners`, `SOA/Thermal`, `FMEA`, `Curve Tracer`, `B–H`, `RF S-Params`, `Optimizer`) with toggles for **Real-World Parasitics** and **PCB Trace Parasitics**, a secondary outline Run trigger (keeping Top Bar as the single solid emerald beacon), per-card hover `▶` single-analysis run, and Transient cycle/point/MB estimates with `Auto` (`min_edge / 20`) step pill.
  4. **Results:** Unified chronological Run History. A **Design Snapshot (`⌘⇧S`)** is simply a *named, starred Run* in this list (not a separate store). A **Pinned Baseline** is the single active comparison target feeding ghost traces, `▲/▼` deltas, automatic 1-line "What Changed?" diff captions, and the `W` Wipe Curtain. Hovering any past run (`100 ms` debounce) temporarily ghost-overlays its curves on the live Scope; double-click renames inline.
- **Center Stage — Full-Bleed Document Tabs + Grouped `Instruments ▾` Launcher + 1-Click Split (`◫`):**
  - Keeps Center Tab Bar calm (3–5 tabs typical): active KiCad sheet(s), `Waveforms`, and a clean grouped **`Instruments ▾` / `+` launcher** organized into 4 groups (`Loop & Freq`: Bode, FRA, FFT, PDN, Smith · `Device & Stress`: SOA, Thermal `Tj`, Curve Tracer, `B–H`, Power Tree · `Statistical`: MC/Tornado, PVT Matrix, Substitute Shootout, FMEA · `Digital & Lab`: Eye/Jitter, Digital Bus, Audio Audition, Netlist, Lab Notebook, Digitizer).
  - Drag any tab onto the right half of `Plane 0` to snap 50/50 Split View; drag outside the window to tear off into a synced multi-monitor window; middle-click closes; double-click italic preview tab pins; `4px` live status dot per tab.
- **Right Dock — Context-Sensitive Properties Inspector (Collapsible):**
  - Sticky `32px` identity header (`M1 [NMOS] 2N7002 ●`) during scroll. Adapts cleanly to Component, Multi-Select (`N Capacitors selected` with italic `Mixed` fields), Probe, Waveform Trace/Axis, or Project (`probio.toml`) selection.
  - Auto-hiding `32px` amber-rimmed `Sync to KiCad` footer appears *only* when local edits diverge from `.kicad_sch` (`● 2 unsynced  [Revert]  [Diff & Sync ⌥↵]`).
- **Unified Bottom Drawer & Status Rail (`22px` Collapsed):**
  - **Single merged `22px` bottom bar** when collapsed (not two stacked bars): left holds clickable drawer tabs (`Problems (N)`, `Specs & Meas`, `Console`, `Scrubber`), center shows a single priority slot (live cursor gesture hint at rest, or high-priority transient pills like `Synced · [Restore Backup 10s]`, `Worker Crashed`, or `Read-Only`), and right holds compact `[Zoom 100%]`, pre-run size estimate, `Companion/Standalone` pill, `Reduced Motion` pill, and live worker pool status (`4 warm`).
  - Clicking any tab or dragging the top seam expands the drawer (`240px` Comfort / `75%` Full Table Review); never auto-expands uninvited on errors (lights `Problems (N)` red politely instead).

### 3.2 Dual Workspace Modes (Companion & Standalone)
- **Companion Mode (KiCad Open Side-by-Side):** Dedicates Center Stage to Waveforms and Instruments while KiCad Eeschema stays open beside Probio. The Schematic tab stays **parked in memory (not destroyed)** so toggling back to Standalone preserves exact zoom, selection, and viewport anchor (`Law 9`).
- **Standalone Mode (KiCad Closed / Single-Screen / PR Review):** Displays Probio's built-in read-only KiCad `(lib_symbols)` Interactive Probe Canvas in the Center Tabs (or 1-click Split View `◫`).

### 3.3 Authoritative Design Tokens (`tokens.css`) & 5-Plane Altitude System
Every surface, spacing, color, opacity, and duration in Probium UI MUST reference this single canonical token table (zero magic hex codes or ad-hoc timings anywhere):

| Token Group | Canonical Values |
|---|---|
| **Planes (`Plane 0–4`)** | `Plane 0` Void Canvas `#070908` · `Plane 1` Primary Docks `#0D110F` · `Subplane 1A` Section Cards `#111714` · `Subplane 1B` Rows/Inputs `#151C19` · `Subplane 1C` Micro-Controls `#1B231F` · `Plane 2` Floating HUDs `#121815` @ `92%` · `Plane 3` Popovers/Radial `#161D1A` · `Plane 4` High-Focus Gates `#18201C` + `35%` scrim |
| **Borders & Grids** | Structural seam `#1B2420` · Elevated rim `#24302A` · Top inner rim highlight `rgba(255,255,255,0.04)` · Canvas grid dot `#141A17` · Major plot grid `#1C2621` · Minor plot grid `#111714` |
| **4-Color Semantic Grammar** | **Surgical Emerald** `#00E676` (muted wire/tint `#10B981`) = Live / Active Focus / PASS / Synced · **Warm Amber** `#F59E0B` = Diverged from KiCad / Experimental / Assumed / Caution (`SOA 80–99%`) · **Crisp Crimson** `#EF4444` = Hard Fault / Blocking / FAIL / `SOA ≥ 100%` · **Ghost Slate** `45%` dashed = Pinned Baseline / KiCad Nominal |
| **Dimming Opacities (2 Levels Only)** | **Dimmed** = `20%` (unselected sweep curves, unhovered traces, non-spotlight subcircuits, phosphor persistence tail) · **Ghost Baseline** = `45%` dashed |
| **Quantized Motion (`0 ms` in Reduced Motion)** | **Snap** `50 ms` (hover lift, press settle, border focus, Layer-1 net glow, crosshair) · **Glide** `110 ms` `cubic-bezier(0.2, 0, 0, 1)` (segmented pill slide, Focus Card `[Knob]` unfurl, collapse chevron, sash glow, reactive trace cue) · **Camera** `180 ms` (schematic pan-to-spotlight). Zero bounce. |
| **Optical Grid (`4px` base / `2px` micro)** | Titlebar `38px` · Dock/Tab/Inspector header rail `32px` (unbroken `1px` full-window horizontal seam) · Watch Strip `22px` · Merged Bottom Drawer/Status Rail `22px` · Micro-controls `22px` (`4px` radius) · Pills `18px` (`10%` tint / `30%` border) · List/table rows `26px` (`Compact`) or `30px` (`Cozy`) |
| **Typography** | Chrome: `SF Pro` / `Inter` (`11–13px`) · Data: `JetBrains Mono` / `SF Mono` with `font-variant-numeric: tabular-nums` · Authentic Unicode units (`µF`, `kΩ`, `±1%`, `180°`, `Δt`, `1/Δt`, true minus `−3.24 V`) with thin value-unit spacing |

**`Plane 2` Budgeted Anchor Slots (Prevents Canvas Crowding):**
- At most **one** docked `22px` top sub-strip below tabs (External KiCad Conflict Banner temporarily shares/replaces Watch Strip cleanly).
- At most **one** contextual Focus/Inspection Card on the canvas at any instant (`Law 3`).
- Zoom/Fit lives inside the `22px` bottom rail (not a floating canvas pill).
- PiP Scope and Pinned Bench Knob Strip auto-collapse to `20px` corner chips whenever canvas width drops below `560px`; clicking `[Pin]` on the Focus Card's `[Knob]` promotes that exact slider into the shared Knob Strip (no duplicate knob controls).

### 3.4 Probium Cohesion Architecture (The 10 Unifying Laws)
1. **Universal `SignalChip` Primitive:** Probe badges, Scope legend items, Dashboard rows, Watch Strip tiles, SOA BOM rows, Spec rows, Run Diff entries, and Lab Notebook `{{metric}}` pills are instances of one `SignalChip` primitive (`4px` drag threshold): left `6px` color dot (click recolors across all planes), middle identity (hover highlights across planes with `60 ms` list debounce, click selects in Inspector), right `tabular-nums` value (click copies with inline `✓ Copied` beside the control, `⌥+Scroll` steps E24 on component chips), and whole-chip drag (inter-row line = reorder; chip-center ring = math compose). `S`/`M`/`×` hover buttons render strictly on Probe/Scope chips inside reserved fixed width (`CLS = 0`).
2. **Unified `CoordinateSpine` (`Subplane 0A`):** Splits cleanly into **two calm tracks**: Track 1 (`14px`) = full-timebase DAW Overview silhouette, draggable emerald viewport window, `2px` red SOA/spec ticks, and passive marker hairlines; Track 2 (`22px`) = `1–2–5` engineering ticks and `A`/`B` cursor drag handles (`[Zoom A↔B]` appears on hover/right-click of the `Δt` bridge). Auto-bookmarks (`[Startup]`, `[SOA Peak]`) and user pins (`M1..M3`) share **one Marker primitive** (auto-detected markers render as muted dashed pins you can promote, rename, or dismiss). The **Wipe Curtain (`W`)** operates uniformly across Transient Waveforms, Bode, FFT, and the Schematic Thermal/Bias Map (tracks screen-% cleanly during pan/zoom; shows disabled explanation if no baseline is pinned).
3. **"Rule of One" Morphing Focus Card (`Plane 2`):** At most **one** contextual Focus Card exists on the canvas at any instant. Hover (`120 ms`, stays alive when moving from component body onto its own pins) opens the compact read-only card in the clearest open quadrant; clicking locks that *exact* card and unfurls its `22px` bottom action strip (`[V] [I] [P] [Knob] [Fault]`); clicking `[Knob]` expands the inline logarithmic slider (with `[Pin]` to promote to Knob Strip and magnetic nominal detent) in place; `Esc` peels back one stage at a time (`Knob → Locked Card → Dismissed`).
4. **Strict 4-Color Semantic Grammar:** Emerald (`#00E676`), Amber (`#F59E0B`), Crimson (`#EF4444`), Dashed Ghost Slate (`45%`) — zero exceptions across all 5 planes.
5. **Left → Center → Right → Bottom Gravity Flow:** Left (`Dashboard`) controls intent and focuses Center + Right; Center (`Canvas`) drives exploration and updates Right + Bottom; Right (`Inspector`) tunes and updates Center (`55%` non-blanking dim) plus Left & Bottom PASS/FAIL; Bottom (`Drawer`) jumps Center + Right straight to any failing spec, SOA peak, or convergence node.
6. **Unified Motion Rhythm:** Strictly `50 ms` Snap / `110 ms` Glide / `180 ms` Camera (`0 ms` Reduced Motion), zero bounce.
7. **Universal `EngineeringInput` Primitive:** Every editable value box natively supports SI suffixes (`4.7u`, `2.2Meg`), inline math (`5V/20mA`), horizontal label drag-scrub (`1%` / `⇧ 10×` / `⌥ 0.1×`), `↑`/`↓` stepping, `E` E24/E96 snap, quiet `10M → 10 Meg` pitfall pills (with `[Keep 10 mΩ · Ignore]` for intentional shunts), `Esc` revert, and amber `●` unsynced dots (hovering `●` peeks `KiCad: 10 kΩ → Local: 4.7 kΩ`).
8. **Architectural Seam Alignment:** Unbroken `32px` horizontal header seam across Left Dock, Center Tabs, and Right Inspector; matching `22px` Watch Strip and Bottom Rail; uniform `26px`/`30px` row rhythm.
9. **Seamless Mode Continuity:** Switching Companion ↔ Standalone, Workspace Presets `⌘1–⌘4`, or `⌘\` Zen Mode preserves selection, probes, cursors, Bench Knobs, and center viewport anchor cleanly.
10. **Universal `⌥`-Hover Formula X-Ray:** Holding `⌥` while hovering any derived/assumed number peeks a 1-line monospace X-Ray pill showing exact formula, inputs, and timestamp. Clicking while X-Raying pins the pill read-only rather than triggering probe/edit actions.

### 3.5 Canonical Keymap, Modifiers & 9-Level `Esc` Precedence Stack
*(Cross-platform mapping: `⌘` = `Cmd` on macOS / `Ctrl` on Windows & Linux; `⌥` = `Option` / `Alt` with native OS menu mnemonics suppressed via `preventDefault()`; WebView `⌘R` reload is explicitly suppressed. Single-key canvas shortcuts NEVER fire while typing inside any text input.)*

| Shortcut | Universal Meaning (Collision-Free) |
|---|---|
| `F5` / `⌘↵` | **Run Active Analyses** (single primary Run shortcut) |
| `⇧+Esc` / `⌘.` | **Stop Running Simulation** (`< 10 ms` worker kill; never bare `Esc`) |
| `V` / `I` / `D` / `P` | **Probes:** Voltage (`Click = V(A)`, `Press-Drag A→B = V(A)−V(B)`), Current (`I`), Diff 2-Click Alias (`D`), Power (`P`). Tap toggles persistently; hold `> 200 ms` + act + release snaps back to `Select`. |
| `R` / `B` / `L` | **Tools:** Measure Ruler (`R`, tap/hold), DC Bias Map (`B`, tap/hold), Signal-Flow & High-`di/dt` Loop Spotlight (`L`, tap/hold). |
| `F` | **Universal Fit View** (fits Schematic or all Scope axes cleanly) |
| `W` | **Before/After Wipe Curtain** (Scope, Bode, FFT, and Schematic Thermal/Bias Map) |
| `S` / `M` | **Solo (`S`) / Mute (`M`)** selected trace(s) or probe(s) |
| `Q` | **Radial Probe Wheel** (8 wedges: `V`, `I`, `ΔV`, `P`, `Virtual Bench`, `Bias Map`, `Signal Flow`, `Cancel` — supports press-hold-flick-release or tap; on Scope switches to `Fit`, `Cursors`, `Ruler`, `Wipe`, `Align t=0`, `Trigger Lock`, `Annotate`, `Cancel`) |
| `Space` | **Tap (`< 200 ms`, no drag):** Play/Pause Scrubber or Freeze Live Bench · **Hold + Drag:** Pan any canvas |
| `⇧ + Scroll` | **Horizontal Scroll / X-Pan** everywhere (Tab Bar, Watch Strip, PVT Matrix, wide tables, Scope X-pan) |
| `⌘1`–`⌘4` / `⌘\` | **Workspace Presets:** `⌘1` Schematic, `⌘2` Split Lab (`50/50`), `⌘3` Scope Focus, `⌘4` Verification Matrix · `⌘\` Zen Mode |
| `1`–`9` | **Live Interactive Bench Switch Hotkeys** (strictly active when Live Bench mode is armed) |
| `Backspace` / `Alt+←` | **Pop Zoom History Stack** (on canvas focus; deletes selected probe/fault when a probe/fault is selected) |
| `⌘K` / `⌘F` / `⌘⇧S` / `⌘,` / `?` | Command Palette / Context-Scoped Find / Starred Design Snapshot / Settings / Context Shortcut Sheet |
| `F6` / `⇧F6` / `⌃Tab` / `⇧+Z` | Cycle focus across active visible panes (including both Split View panes, skipping collapsed drawers) / MRU Tab Flip / Maximize Single Scope Pane |
| `⌘Z` / `⇧⌘Z` | **Universal Undo/Redo** (Bench Knob drags coalesce into 1 Undo entry per gesture; zoom uses its separate zoom stack; Undo never silently reverts external `.kicad_sch` writes — use the explicit 10-second `[Restore Backup]` action) |

**Canonical 9-Level `Esc` Peel Stack (Strictly One Level Per Press):**
1. Abort active **drag / hold gesture** (also triggered on OS `pointercancel`, leaving zero ghost artifacts or Undo entries)
2. Revert & exit active `EngineeringInput` / inline editor (returning focus cleanly to parent canvas)
3. Close `Plane 4` Gate (`⌘K` / KiCad Diff / Pre-Flight Parameter Gate) and restore prior focus
4. Close `Plane 3` Popover / Context Menu / `Q` Radial Wheel
5. Close `⌘F` Floating Find Bar
6. Collapse Focus Card one stage (`Inline Knob → Locked Card → Dismissed`)
7. Exit active transient canvas mode (`Probe / Ruler / Wipe Curtain → Select`)
8. Restore `⇧+Z` single-pane Scope maximize
9. Clear active selection / trace isolation

### 3.6 Gesture Arbitration, Quick-Change, Drag-and-Drop & Hover Matrices
- **Schematic Hit-Target Drag Priority (Select Mode):** `Control Grip / Pot Wiper / Probe Badge / Value Label > Space+Drag Pan > Component Body (drag starts after 4px only toward Bench Knob / Shootout drop zones, or Alt+Drag) > Empty Canvas Marquee Box-Select`. (`⌘+Drag` on Schematic provides Box-Zoom.)
- **Oscilloscope Hit-Target Drag Priority:** `Plane 2 HUD Corner Grip > Horizontal Spec Band Line > Annotation Pin Tail > Cursor A/B Rail > Wipe Curtain > Measure Ruler > Box Zoom`.
- **Quick-Change Values (`< 1 s`):** (1) `⌥+Scroll` directly over schematic value text or any component `SignalChip` (`⌥⇧+Scroll` jumps decades, `< 50 ms` warm-worker live re-sim); (2) Double-click schematic value text for borderless inline editor (`↵` local sim + amber `●`, `⌥↵` sync to KiCad); (3) Horizontal drag-scrub on any `EngineeringInput` label; (4) Pinned multi-part Bench Knob Strip (`Plane 2`); (5) `⌘K` → `R1 4.7k` → `↵`.
- **Drag-and-Drop Bindings:**
  - OS `.kicad_pro`/`.kicad_sch` → open project; `.lib`/`.mod`/`.cir` onto component/Inspector → import & open visual Pin-Mapper; `.ibs` onto IC/pin → IBIS picker; bench `.csv`/`.wav` onto Scope pane → trigger-aligned bench overlay; datasheet `.png`/`.jpg` onto Model Card/Digitizer → `4×` loupe Curve Digitizer.
  - Document Tab → right half of `Plane 0` (50/50 Split View), along Tab Bar (reorder), or outside window (synced multi-monitor tear-off window).
  - `SignalChip` (Scope Legend / Dashboard / Watch Strip / Bottom Drawer) → middle of another Scope pane (move), right `24px` edge of pane (Secondary Right Y-Axis, max 2 axes per pane), center of another chip (`× − / +` unit-checked math compose), Watch Strip (pin), Sweep tab (plot `Metric vs. Param`), or Lab Notebook (`{{metric}}` / `/plot`).
  - KiCad Pin → SPICE Node in Pin-Mapper (`16px` magnetic bezier latch, swap-safe); Spec ceiling/floor lines on plot; Probe badges onto neighboring wires (retarget keeping color/math); Annotation pin callout tails; `Plane 2` HUD corner grips (`12px` magnetic corner snap); Watch Strip tiles & table columns (reorder).
- **3-Tier Hover Timing (`CLS = 0`, `0%` Idle CPU):**
  - *Instant (`0 ms` Layer 1):* Pin ring expand (`3px → 5px`), schematic value dotted underline, synchronized Scope crosshair + curve dots, axis gutter resize cursors (`ns-resize`/`ew-resize`), Step 3 card `▶` reveal, collapsed header `+4%` lift, unique-segment truncated path reveal, `⌥`-hover Formula X-Ray, and unsynced `●` inline diff peek.
  - *Intent-Debounced (`60–180 ms`):* `60 ms` debounce on Scope Legend / Schematic Net / Step 1 Warning / Probe Badge isolation (prevents strobing while sweeping lists); `100 ms` on Step 4 Past Run ghost overlay & Metric-vs-Param waveform preview; `120 ms` on Resize Sash emerald glow, Split-View `⇄` swap reveal, and Single-Focus Component Card (`150 ms` aiming-triangle diagonal grace corridor); `180 ms` stationary wire hover reveals `96×28px` sparkline; `350 ms` legend chip hover in fullscreen Scope opens `180×120px` **Schematic Peek** cutout.
  - *Warm-Cascade Tooltips:* `450 ms` cold delay (`Title · hint · [Shortcut]`), `0 ms` instant switch across neighboring toolbar buttons.

### 3.7 Complete Internal Resizers, Right-Click Menus & Optical Invariants
- **All Resizers:** Left/Right dock sashes (`4px` hit zone, `< 160px` magnetic snap-collapse to `28px` edge tab, double-click resets default); Stacked Scope sub-pane horizontal seams (double-click equalizes; `< 56px` snap-minimizes to `24px` sparkline strip); Bottom Drawer top seam (`22px` → `75%`; double-click rail cycles `22px ↔ 240px ↔ 75%`); Scope Legend rail (`120px–320px`; `< 90px` snap-collapses to `28px` swatches); Split-View center sash (`25/75..75/25`, double-click `50/50`, `120 ms` hover `⇄` swap); Table column dividers (double-click auto-fits).
- **Complete Object-Aware Right-Click Context Menus:** Defined across all 10 interactive surfaces — Schematic Wire, Schematic Component, Schematic Empty Space, Document Tab (`Split`, `Pop Out`, `Reveal`), Scope Plot Area (`Auto-Fit`, `Pop Zoom`, `Add Pane`, `Align t=0`, `Trigger Lock`, `Annotate`, `Copy PNG`, `Save View Preset`), Y-Axis Gutter (`Fit`, `Lin/Log`, `Lock Decade`, `Manual Min/Max`, `Add Spec Band`), X-Ruler (`Drop Marker`, `Zoom A↔B`, `Reset Timebase`, `Change X-Axis`), any `SignalChip`, Table Column Header (`Sort`, `Columns`, `Copy As Markdown/LaTeX/CSV`), and Past Run Row (`Pin Baseline`, `Wipe`, `Rename`, `Diff`, `Export HTML`, `Delete`).
- **Optical & Hardware Polish:** Native trackpad (two-finger pan + pinch) vs. external mouse-wheel (zoom-under-cursor) detection; `dpr` half-pixel snapped hairlines (`round(x * dpr) + 0.5`); zoom-adaptive schematic LOD (`< 35%`, `35–140%`, `> 140%`); `< 0.2 ms` greedy label collision solver with `1px` leader ticks; custom `14×14px` machined obsidian checkboxes (tri-state `−`); `6px` ghost scrollbars on hover/scroll; **unique-segment-preserving truncation** (never collapsing `/pwr/ch1/vfb` and `/pwr/ch2/vfb` identically); `⌥+Click` expand/collapse all siblings/sub-trees; `⌘+Click`/`⇧+Click`/`⌘A` multi-select in Legend & Probes; smart `⌘V` context paste (`.model`/`.subckt` → Pin-Mapper; comma-separated sweep values → chips); zero `"Are you sure?"` modals for `⌘Z`-reversible actions; toast-free status rail (`✓ Copied` stays strictly inline beside clicked values).

### 3.8 Per-Subscreen & Flagship Instrument Choreography
- **Pre-Flight Parameter Resolution Gate (`Plane 4`):** Blocking table of missing required parameters with `[Populate All Assumed E24]`, skip-optional toggle, live error count, inline `EngineeringInput`/Model Picker, and direct `Continue → Run`.
- **KiCad Diff & Sync Gate (`Plane 4`):** Contextual ±3-line diff of modified `(symbol ...)` blocks, per-component selective sync checkboxes (`0 ms` diff update), **pre-write file-hash/`mtime` check** (locks `[Write]` with `[Refresh Diff]` if KiCad saved externally while gate was open), clickable `.probio.bak` path, and 10-second `[Restore Backup]` rail action.
- **Model Picker, Pin-Mapper & Digitizer:** Model Picker shows ratings + `120×50px` static `Id–Vds` preview on arrow/hover and supports spec search (`"nmos 60v 2a"`); Pin-Mapper handles **pin-count mismatches** (thermal pads, hidden substrates, NC pins) via explicit `Tie to GND/0`, `Leave NC`, or `Tie to Pin X`, plus header hover peeking raw `.SUBCKT` comments; Digitizer provides an `84px` `4×` circular loupe + live fitted curve with RMS error.
- **Stimulus Editor, Netlist & Lab Notebook:** Direct-drag `260×90px` `PULSE`/`SIN`/`PWL` preview vertices + linked `Freq ↔ Period`; Netlist auto-folds `.subckt` blocks, cross-highlights schematic lines/nets, and uses an explicit amber `Scratch Mode (Detached)` pill with `[Reset to KiCad Netlist]`; Lab Notebook supports `{{metric}}` live chips and `/plot` embedded vector charts.
- **Flagship Instruments:**
  - *Switching FRA:* Progressive live Bode dots (`14 / 24 pts`), click dot → `Plane 3` sine-correlation mini-scope, amber THD/SNR guard with 1-click single-point retry.
  - *Electro-Thermal `Tj(t)`:* Package presets (`SOT-23`..`TO-220`), coupled `°C` Scope pane with crimson `Tj_max`, runaway alert pushing `Tj_peak` to KiCad PCB via `probio-kicad-plugin`.
  - *PVT Corner Matrix:* Tag-chip builder (`Process × Supply × Temp`) with corner-count/time estimate, interactive Pass/Fail grid with `★ Worst` badges, hover isolates Scope curve, click spec row opens sorted best→worst ranking.
  - *Measurement-vs-Parameter:* Drag Measurement onto Sweep tab, click point jumps Scope straight to that step, auto-pins peak diamond, supports spec shading & `W` Wipe Curtain.
  - *Magnetic `B–H` Loop:* Nonlinear core presets + live `lg` air-gap knob, directional arrowheads, startup amber → steady-state emerald loop, synchronized Scope playhead orbiting the loop, loop-area `P_core`.
  - *IBIS & Compliance Eye/Jitter:* `.ibs` corner picker with `I–V`/`V–t` previews, cached emerald heat-density Eye, compliance masks (`USB 2.0`, `CAN-FD`, `100BASE-TX`, draggable `Custom`), crimson violation count, `Rj`/`Dj` strip, trajectory hover highlighting bit sequence on Scope.
  - *`.meas` & Templates:* Starter packs (*Buck*, *Op-Amp*, *MOSFET*, *Audio*, *Digital*) with auto net binding; typing `.meas` rules renders live translucent `TRIG`/`TARG` pins directly on the Scope; failed clauses show actual signal `[min .. max]` inline.
  - *Live Interactive Bench:* Hinged `SW` click toggle (`[1]..[9]` hotkeys), hold-to-close `PB`, direct schematic `RV` wiper drag, true-color LED glow (`OVERCURRENT` halo), `H`/`L`/`Z` logic badges, rolling Scope with `Space` freeze (`0%` CPU paused/exited).
  - *Optimizer, PDN, Power Sankey, FMEA, Smith & Audio/SCPI:* Optimizer shows live convergence curve + `[Stop & Accept Best]` + E-series delta; PDN features draggable `Z_target` line + anti-resonance contributor hover; Power Sankey links nodes to schematic/PCB; FMEA sorts by severity with 1-click fault application; Smith Chart reads `R + jX Ω`, VSWR circles, `K`-factor, and `.s2p` drop; **Audio Dry/Wet Audition** includes master volume, **mandatory soft output limiter / clip guard**, loop markers, and transport; **SCPI Bench Capture** provides connection pill, device/timeout/reconnect controls, channel map, and trigger-arm strip.

### 3.9 Scale, Failure, Concurrency & Multi-Window Edge States
- **Small Laptop (`1280×720`) Responsive Rules:** Below `500px` Scope pane width, Legend auto-compacts to `28px` swatch pills; below `1360px` total width during Split View, side docks offer automatic overlay-drawer collapse so plot width never starves below `360px`; Watch Strip shows `+N` overflow badge; crowded pins cluster badges (`+3`).
- **Large Schematics & Multi-Instance KiCad Sub-Sheets:** When one `.kicad_sch` file is instantiated multiple times (`Ch 1..Ch 4`), the sheet tab/breadcrumb exposes an **Active Sheet Instance Selector** keyed by full hierarchical UUID path, and Signal-Flow Spotlight (`L`) renders clickable sheet-edge jump portals. Lists (Verification, Probes, Find) virtualize smoothly for 1,000+ components with grouping (`By Sheet`, `Missing`, `By Class`); `[Auto-Probe Outputs]` caps initial selection sensibly (max 6 key output nets).
- **20+ Traces & Numerical Safety:** Beyond 8 jewel colors, trace #9+ pairs extended high-contrast hues with clean secondary stroke patterns; stacked Scope panes scroll cleanly above 4 panes; **mid-run divergence** retains valid prefix with dashed crimson termination marker and clamps auto-fit against `1e308` blowups; `NaN`/`±Inf` break strokes cleanly with dot markers; flat DC enforces `±5%` (min `±10 mV`) Y span; **Log-scale `≤ 0`** masks non-positive points with an inline amber pill (`Log: N pts ≤ 0 hidden · [|x|]`); incompatible unit math (`V + A`) or cross-domain drops (`.ac` onto `.tran`) show a clean inline refusal hint.
- **Worker Crash & Concurrency Resilience:** A `probio-sim-worker` crash (`SIGSEGV`/`SIGABRT`/OOM) displays a structured **Crash Recovery Card** in the Console & Status Rail (`Worker crashed · t = 1.4 ms · Suspect: M1 · [Show Deck] [Safe Retry] [Copy Report]`) while keeping the UI 100% responsive. Bench Knob scrubbing runs on a reserved interactive worker slot so it never deadlocks behind a background Monte Carlo batch.
- **External KiCad Saves, Ownership & Portability:** External `.kicad_sch` reloads are **buffered while pointer is down** (applied on `pointerup`); via `KicadIpcPort`, an amber `KiCad has unsaved edits` dot warns before simulating stale on-disk schematics; deleted/re-annotated KiCad UUIDs transition probes/edits into an explicit `Orphaned` state (`⚠ M1 missing · [Remap] [Remove]`) rather than vanishing silently. `probio.toml` (committed to Git) stores testbenches, specs, View Presets, Annotation Pins, Measurement Templates, and Lab Notes; `.probio/` (local/gitignored, with configurable disk-cap cleanup in `⌘,`) stores cached `.raw` runs, starred snapshot payloads, and `ui-state.json` — after a fresh `git clone`, Probio opens cleanly from `probio.toml` with zero broken references. Read-only directories fall back to temp sessions (`Read-Only` pill); malformed config shows a non-blocking recovery banner.
- **Multi-Window Pop-Out Lifecycle & First-Run Recovery:** Closing a popped-out tab offers 1-click re-dock or close; closing the main window closes synced pop-outs cleanly after any pending save check; live monitor unplug clamps both main *and* popped-out windows onto connected displays; `⌘K`/`?`/Diff Gate open on the currently focused window. On first run with missing `libngspice`/`kicad-cli`, Probio opens an actionable **Environment Recovery View** (`Browse…` + auto-detect + clear degraded-mode note that schematic & `.raw` inspection still work). Multi-GB `.raw` or large multi-sheet loads show non-blocking cancellable progress skeletons.
- **Minimal 4-Section Settings (`⌘,`):** `Engine & KiCad` (paths, `.probio/` cache cap), `Defaults & E-Series` (E24/E96, Temp, Derating), `Density & Appearance` (`Compact | Cozy`, `Reduced Motion`, `High Contrast`), and `Keybindings` (click-to-record + conflict warnings).

---

## 4. Functional Requirements

### 4.1 KiCad First-Class Integration (`FR-KICAD`)
- **FR-KICAD-01 (Native S-Expression Parsing):** Parse KiCad 8, 9, and 10+ `.kicad_pro` and `.kicad_sch` files natively in Rust without requiring KiCad to be open. Emit non-fatal forward-compatibility warnings for newer schema revisions and clear guidance for unsupported legacy KiCad 5 `.sch` files.
- **FR-KICAD-02 (Embedded `(lib_symbols ...)` Vector Geometry):** Parse and render exact embedded symbol graphics (`polyline`, `rectangle`, `circle`, `arc`, `pin`, transforms, rotation, mirror, multi-unit symbols) from `.kicad_sch` so schematics match KiCad Eeschema with `0.00 mm` pin-to-wire connectivity.
- **FR-KICAD-03 (Hierarchical & Multi-Instance Sheets):** Recursively load `(sheet ...)` sub-sheets with cycle detection, canonical path-traversal guards, multi-instance UUID resolution (`Ch 1..Ch 4`), tab/breadcrumb navigation, and cross-sheet net resolution.
- **FR-KICAD-04 (Lossless CST Surgical Write-Back):** Parse `.kicad_sch` into a span-preserving Concrete Syntax Tree (CST) preserving original whitespace, comments, and ordering. Writing back the canonical component-intrinsic allow-list (`Value`, `Tolerance`, `Power_Rating`, `Sim.Model`, `Sim.Pins`, `Sim.Params` [including `ESR`/`DCR`/`Rser`], `Sim.Device`) MUST verify file hash/`mtime`, patch only the targeted symbol UUID block, create a `.probio.bak` backup, write atomically via temp-file rename, pass round-trip parse validation, and display a selective diff preview before committing.
- **FR-KICAD-05 (Two-Tier Live Sync):**
  - *Tier 1 (Default, Offline-Safe):* Debounced (`~250 ms`) filesystem watcher (`notify`) with self-write suppression and mid-drag reload buffering.
  - *Tier 2 (Optional KiCad 9+ Live IPC):* Adapter behind `KicadIpcPort` supporting KiCad 9's official Protobuf IPC socket for live cross-probing, selection sync, and unsaved-buffer status when KiCad is open.
- **FR-KICAD-06 (Post-Layout `.kicad_pcb` Parasitic Extraction):** Parse `.kicad_pcb` board stackups, copper tracks, and vias to compute trace resistance, inductance, via parasitics, and characteristic impedance (`Z0`), injectable into simulation decks via a single Dashboard toggle.
- **FR-KICAD-07 (Netlist & Topology Reconciliation):** Support `kicad-cli sch export netlist --format spice`, normalize power nets (`GND`, `AGND`, `DGND`, `0`), and reconcile schematic symbols/nets against SPICE nodes and solver vectors.
- **FR-KICAD-08 (Ultra-Thin KiCad PCM Companion Extension — `probio-kicad-plugin`):** Lightweight (`< 250 LOC`) KiCad PCM extension with zero simulation/parsing logic providing a 1-click **"Simulate in Probio"** launcher, local IPC selection/probe/tune bridging (`KiCad 9+ IPC` ↔ `probio.sock`), and **Pcbnew SOA/Thermal Stress Highlighting** directly onto KiCad PCB footprints.
- **FR-KICAD-09 (Clean Ownership Separation via `probio.toml`):** Persist all Git-portable simulation configuration (analyses, stimulus sources, probes, Virtual Bench elements, spec bounds, View Presets, Annotation Pins, Measurement Templates, Lab Notes) in `probio.toml` alongside `.kicad_pro`, keeping `.kicad_sch` clean of transient simulation/UI state.

### 4.2 Component Parameter Enforcement, Models & Real-World Physics (`FR-PARAM`)
- **FR-PARAM-01 (Declarative Per-Class Schema):** Enforce readiness across all 16+ device classes (`R`, `C`, `L`, `D`, `Zener`, `LED`, `BJT`, `MOSFET`, `JFET`, `OpAmp`, `Comparator`, `Regulator`, `Switch`, `Transformer`, `Source`, `Subcircuit`, `DNP/Mechanical`) with `REQUIRED_BEFORE_RUN`, `REQUIRED_FOR_MC_SOA`, and `OPTIONAL_PARASITIC` severities.
- **FR-PARAM-02 (SI & SPICE Pitfall Guards):** Reject placeholder values (`~`, `R`, `C`, `TBD`, `?`), flag the classic SPICE `10M` (= `10 milli`, not `10 Meg`) hazard with 1-click correction and `[Keep 10 mΩ · Ignore]` override for intentional shunts, and validate engineering units strictly.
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
  - Parallel Monte Carlo (harvesting tolerances from KiCad), OAT Tornado Sensitivity, Extreme Value Worst-Case Analysis (WCA), and Manufacturing Yield / `Cp`/`Cpk`/PPM Analysis identifying the single highest-leverage BOM tolerance upgrade.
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
- **FR-SIM-12 (Nonlinear Magnetic Core Hysteresis & `B–H` Loop Viewer):** Chan / Jiles-Atherton core models with synchronized `B` vs. `H` loop canvas and loop-area core loss.
- **FR-SIM-13 (IBIS `.ibs` Buffer Import & Compliance Eye/Jitter):** IBIS I/O buffer models with cached heat-density compliance eye masks and `Rj`/`Dj` jitter decomposition.
- **FR-SIM-14 (Live Interactive Bench Mode):** Toggleable switches (`SPST`/`SPDT`), momentary pushbuttons, live schematic potentiometers, LED/logic indicators, and rolling/triggered Scope.

### 4.4 DSP, Measurements, Bench Correlation & Hardware CI (`FR-DSP`)
- **FR-DSP-01 (Streaming Rawfile Reader):** Stream binary and ASCII SPICE `.raw` files from disk with O(screen_buckets) memory regardless of file size.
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
- **FR-DSP-07 (Self-Contained Interactive HTML Design Review Bundles):** Single offline `.html` export containing crisp SVG schematic, interactive zoomable waveforms, spec pass/fail summary, SOA Stress BOM, Annotation Pins, and Living Lab Notes.

---

## 5. Non-Functional Requirements & Engineering Budgets

### 5.1 Performance Budgets (Modest & High-Spec Hardware)
- **NFR-PERF-01 (Idle CPU):** `0%` CPU utilization when idle. Zero always-on background repaint or animation timers.
- **NFR-PERF-02 (Cold Start):** Desktop UI interactive in `< 500 ms` warm / `< 1.0 s` cold; CLI `probio doctor` in `< 150 ms`.
- **NFR-PERF-03 (Interactive Frame Time):** Hover, cursor scrub, and playhead overlay redraw MUST complete in `< 2 ms` (target `< 0.5 ms`) via two-layer cached rendering.
- **NFR-PERF-04 (Large Dataset Decimation):** 1,000,000-point `f64` min/max envelope decimation MUST preserve 1-sample glitches with zero loss and complete in `< 2 ms` native Rust release (`< 8 ms` debug).
- **NFR-PERF-05 (Memory Footprint):** Idle desktop app `< 80 MB` RSS; streaming `.raw` decimation bounded to O(screen_width).
- **NFR-PERF-06 (Reduced Motion Mode):** Built-in `Reduced Motion` setting collapsing all `50 / 110 / 180 ms` transitions to `0 ms`.

### 5.2 Correctness, Precision & Reliability
- **NFR-ACC-01 (Double-Precision Invariant):** All electrical quantities, waveform storage, expressions, FFT bins, and measurements MUST use IEEE 754 `f64`. `f32` is permitted strictly at final screen-space rasterization.
- **NFR-REL-01 (Crash Isolation):** Native SPICE execution MUST run inside isolated worker processes (`probio-sim-worker`) with structured crash recovery in UI & CLI.
- **NFR-REL-02 (Data Safety):** `.kicad_sch` writes MUST check file hash/`mtime`, create `.probio.bak`, write atomically, and pass round-trip parse validation.

### 5.3 Security & Privacy
- **NFR-SEC-01 (SPICE Deck Injection Hardening):** Reject or neutralize `.control`, `shell`, `sys`, `wrdata`, and arbitrary file-write directives injected via schematic properties or untrusted values.
- **NFR-SEC-02 (Path Traversal Guard):** Sub-sheet `.kicad_sch` and `.include`/`.lib` resolution MUST canonicalize paths and block directory escapes unless explicitly authorized.
- **NFR-SEC-03 (Offline-First Zero Telemetry):** Zero analytics, zero background network traffic; any optional update check must be opt-in.

### 5.4 Visual Identity & Ergonomics
- **NFR-UX-01 (Visual Identity):** Canonical Stealth Matte Obsidian palette (`#070908`, `#0D110F`, `#111714`, `#151C19`, `#1B231F`), Surgical Emerald primary accent (`#00E676`), strict 4-color semantic grammar, `tabular-nums` for all numeric readouts, and the **Silicon Monolith** brand icon.
- **NFR-UX-02 (Keyboard & Export Polish):** Full keyboard navigation (`F6`, `⌘K`, `⌘F`, `⌘1–⌘4`, canonical `Esc` peel stack), High-Contrast theme preset in `⌘,`, and clean `Obsidian Dark` vs. `Crisp Paper White` vector exports.

---

## 6. Phased Delivery Roadmap

- **Phase 1 — Foundation (`v0.1–v0.3`):** `probio-core` (`f64` SI parser, streaming `.raw`, `< 2 ms` envelope decimation, FFT/measurements), `probio-kicad` (S-expr CST parser/writer, `(lib_symbols)` geometry, multi-instance hierarchical sheets, 16-class parameter schema, curated model library, `notify` watcher), `probio-sim` + crash-isolated `probio-sim-worker` (`libngspice` C FFI), `probio-cli` (`doctor`, `check`, `run`, `verify` + `probio.toml`).
- **Phase 2 — Probium UI & Core Verification (`v0.4–v0.6`):** Pure-Cargo Tauri v2 **Probium UI** (5-plane `tokens.css`, 10 Cohesion Laws, 4-Step Dashboard, full-bleed KiCad schematic & Multi-Pane GPU Scope + 1-click Split View + synced multi-monitor pop-outs, Context Properties Inspector + Pin-Mapper + KiCad write-back), warm-worker Bench Knobs, Virtual Bench probes, Circuit Linter, `.meas` & Domain Measurement Templates, Measurement-vs-Parameter plots, PVT Corner Matrix, parallel Monte Carlo / Tornado / WCA, SOA Stress BOM, and FMEA.
- **Phase 3 — Flagship Capabilities (`v0.7–v1.0+`):** Switching-Circuit Time-Domain FRA, Electro-Thermal `Tj(t)` co-simulation, Magnetic `B–H` Core Hysteresis viewer, IBIS `.ibs` + compliance eye/jitter, Live Interactive Bench Controls, post-layout `.kicad_pcb` trace parasitics, MLCC DC-bias & inductor `Isat` physics, E-series Goal-Seek Optimizer, Self-Contained Interactive HTML Review Bundles, Git PR Markdown regression reports, KiCad 9+ live IPC adapter & `probio-kicad-plugin`, OpenVAF/OSDI & optional `Xyce` backend, SCPI live bench oscilloscope capture, and Verilator/Rust mixed-signal co-simulation.

---

## 7. Verification & Quality Gates

1. **Automated CI (`macOS`, `Linux`, `Windows`):** `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --all-targets`.
2. **Boundary & Invariant Tests:** Automated verification that domain crates have zero UI dependencies, CST write-back preserves unmodified bytes identically, SPICE deck sanitizer blocks all injection vectors, and `f64` decimation never drops 1-sample glitches.
3. **Performance Benchmarks:** Automated benchmarks enforcing `< 2 ms` 1M-point decimation and `< 0.1 ms` spatial hit-testing.
4. **Golden KiCad Corpus:** End-to-end verification against real KiCad 8/9 multi-sheet & multi-instance schematics and diverse semiconductor models.
