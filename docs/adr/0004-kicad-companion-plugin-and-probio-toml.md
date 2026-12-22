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
2. **Persistent Contract (`probio.toml` + Surgical CST Write-Back):**
   - Store all simulation-only configuration (active analyses, stimulus sources, probes, Virtual Bench elements, spec pass/fail assertions, pinned reference runs, Lab Notes) in a human-readable, Git-friendly `probio.toml` beside `.kicad_pro`.
   - Patch `.kicad_sch` **only** when the user explicitly confirms **`Sync to KiCad`** for component-intrinsic electrical parameters (`Value`, `Tolerance`, `Power_Rating`, `Sim.Model`, `Sim.Pins`, `Sim.Params`).
3. **Ultra-Thin KiCad PCM Companion Extension (`probio-kicad-plugin`, `< 250 LOC`):**
   - Distributed via KiCad's Plugin and Content Manager (PCM) with **zero simulation, parsing, or heavy UI code**.
   - Responsibilities are strictly:
     1. 1-click emerald Silicon Monolith **"Simulate in Probio"** toolbar launcher (opens or focuses Probio on the active `.kicad_pro`).
     2. Local IPC handshake (`KiCad 9+ IPC` ↔ `probio.sock`) for live bidirectional selection, probe/tune triggers, and ERC/SOA cross-highlighting.
     3. **Pcbnew SOA/Thermal Highlight Bridge:** Pulls per-component power dissipation and SOA stress percentages from Probio to highlight thermally stressed footprints directly on the user's KiCad PCB layout.
4. **Dual Probium UI Workspace Modes:**
   - **Companion Mode (KiCad Open Side-by-Side):** Focuses Probio on the 4-Step Simulation Dashboard, Full-Bleed Multi-Pane GPU Scope, and Context Properties Inspector while KiCad Eeschema stays open alongside it.
   - **Standalone Mode (KiCad Closed / Single-Screen / PR Review):** Includes Probio's built-in read-only KiCad `(lib_symbols)` Interactive Probe Canvas in the Center Tabs (and 1-click Split View `◫`).

## Consequences

- **Positive:** Works 100% standalone without the plugin and becomes seamless with it; clean Git diffs in hardware repos; plugin survives KiCad upgrades easily due to tiny surface area; unlocks unique PCB-level thermal/SOA visualization right inside KiCad Pcbnew.
- **Negative:** Requires maintaining a small, versioned local IPC message schema between `probio-kicad-plugin` and `probio-app-core`.
