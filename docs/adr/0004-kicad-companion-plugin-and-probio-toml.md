# ADR-0004: KiCad PCM Companion Plugin, Ownership Boundary & `probio.toml`

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Tight KiCad integration requires avoiding two opposite failure modes:
1. **Forking or Hacking KiCad's UI:** KiCad does not allow external plugins to embed custom multi-pane GPU oscilloscopes or full docked verification workbenches inside Eeschema's wxWidgets frame. Forking KiCad would create unsustainable upstream maintenance burden.
2. **Split-Brain Ownership:** Allowing both KiCad and Probio to mutate schematic topology or pollute `.kicad_sch` files with transient UI state causes merge conflicts, noisy Git diffs, and stale netlists.

## Decision

1. **Single Ownership Law:**
   - **KiCad** owns circuit topology, wiring, symbol libraries, hierarchical sheets, footprints, and PCB layout (`.kicad_pro`, `.kicad_sch`, `.kicad_pcb`).
   - **Probio** owns simulation intent, solver execution, analysis setup, and verification (`probio.toml`, isolated `probio-sim-worker`, `probio-desktop`, `probio-cli`).
2. **Persistent Contract (`probio.toml` + `probio-notes.md` + `.probio/` + Surgical CST Write-Back):**
   - Store all Git-portable simulation configuration (`schema_version = 1`, preserving unknown fields, keying components by hierarchical UUID path + readable refdes hint: analyses, stimulus sources, probes, Virtual Bench elements, spec pass/fail assertions, Scope View Presets, On-Waveform Annotation Pins, Measurement Templates) in `probio.toml` beside `.kicad_pro`, and Lab Notes in a clean sibling `probio-notes.md`.
   - Keep transient local state (`.probio/backups/`, cached `.raw` runs, starred snapshot payloads, `ui-state.json`) strictly inside gitignored `.probio/` with configurable disk-cap cleanup so `git clone` works cleanly and `.probio.bak` files never dirty user Git repos.
   - Batch-debounce `notify` events across `.kicad_sch` and `probio.toml` together for clean `git checkout` transitions.
   - Patch `.kicad_sch` **only** when the user explicitly confirms **`Diff & Sync`** for KiCad's native `(property ...)` allow-list (`Value`, `Tolerance`, `Power_Rating`, `Sim.Library`, `Sim.Name`, `Sim.Device`, `Sim.Pins`, `Sim.Params` [including `ESR`/`DCR`/`Rser`]) and boolean symbol flag `(exclude_from_sim yes|no)`, guarded by a pre-write file-hash/`mtime` check and multi-instance sub-sheet conflict resolution.
3. **Ultra-Thin KiCad PCM Companion Extension (`probio-kicad-plugin`, `< 250 LOC`):**
   - Distributed via KiCad's Plugin and Content Manager (PCM) with **zero simulation, parsing, or heavy UI code**, communicating over a **per-project authenticated local IPC endpoint** (`0600` Unix socket / Windows named pipe with explicit current-user-SID SDDL + random session token exchanged via `0600` file, never CLI `argv`).
   - Uses explicit KiCad IPC capability negotiation (KiCad 9's official IPC API targets Pcbnew first while Eeschema lacks general Python ActionPlugins and stages IPC later — Eeschema hooks activate automatically when supported, with seamless Tier-1 file-watch fallback):
     1. 1-click emerald **Manta Glider** **"Simulate in Probio"** launcher (`assets/brand/probio-kicad-toolbar-24.png`, opens or focuses Probio on the active `.kicad_pro`).
     2. Live IPC handshake for selection, probe/tune triggers, unsaved-buffer warnings, and ERC/SOA cross-highlighting where exposed.
     3. **Pcbnew SOA/Thermal Highlight Bridge:** Pulls per-component power dissipation, `Tj_peak`, and SOA stress percentages from Probio to highlight thermally stressed footprints directly on the user's KiCad PCB layout (marking highlights `Stale` once schematic edits invalidate the run).
4. **Dual Probium UI Workspace Modes:**
   - **Companion Mode (KiCad Open Side-by-Side):** Focuses Probio on the 4-Step Simulation Dashboard, Full-Bleed Multi-Pane GPU Scope, and Context Properties Inspector while KiCad Eeschema stays open alongside it (Probio's Schematic tab stays parked in memory so toggling back preserves viewport & selection).
   - **Standalone Mode (KiCad Closed / Single-Screen / PR Review):** Includes Probio's built-in read-only KiCad `(lib_symbols)` Interactive Probe Canvas in the Center Tabs (and 1-click Split View `◫`).

## Consequences

- **Positive:** Works 100% standalone without the plugin and becomes seamless with it; clean Git diffs in hardware repos; plugin survives KiCad upgrades easily due to tiny surface area; unlocks unique PCB-level thermal/SOA visualization right inside KiCad Pcbnew.
- **Negative:** Requires maintaining a small, versioned local IPC message schema between `probio-kicad-plugin` and `probio-app-core`.
