# ADR-0003: Crash-Isolated `libngspice` Worker & Lossless KiCad CST Write-Back

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Two high-risk failure modes in KiCad-coupled SPICE workbenches are:
1. **In-Process Native Solver Faults:** `libngspice` is a large C library with global mutable state. Linking it directly into the GUI process means a bad vendor `.lib` model, stack overflow, or convergence segfault terminates the entire application — and prevents true multi-core parallel Monte Carlo/FMEA execution.
2. **Destructive Schematic Editing:** Re-serializing an entire `.kicad_sch` AST often reformats whitespace, reorders properties, or strips unfamiliar fields from newer KiCad versions, creating noisy Git diffs and risking schematic corruption.

## Decision

1. **Out-of-Process `probio-sim-worker`:** Load `libngspice` dynamically via Rust `libloading` C FFI (resolving `SPICE_SCRIPTS` and XSPICE `*.cm` codemodels before `ngSpice_Init`) inside isolated child binaries (`apps/probio-sim-worker`) managed by `probio-sim`.
   - Protects the desktop UI from C-level crashes; updates a **parent-owned `mmap` heartbeat slot** (anonymous temp file / `memfd`) so crash attribution (`Suspect: M1 @ t = 1.4 ms`) survives `SIGSEGV`/`SIGABRT`/`SIGKILL`.
   - Keeps **1 warm interactive worker** idle (`alter`/`alterparam` + run-count/RSS recycle cap) for `< 50 ms` Bench Knob updates, and spawns batch workers lazily for multi-core Monte Carlo, PVT Corners, FRA, and FMEA. Cancellation tries `bg_halt` before `SIGKILL` + instant background pre-warm.
2. **Span-Preserving KiCad CST Write-Back:** Parse `.kicad_sch` into a Concrete Syntax Tree recording exact byte spans (preserving `CRLF`/BOM, whitespace, comments, and escaping S-expr quotes/backslashes/newlines). Parameter write-backs target KiCad's native properties (`Value`, `Tolerance`, `Power_Rating`, `Sim.Library`, `Sim.Name`, `Sim.Device`, `Sim.Pins`, `Sim.Params`, `exclude_from_sim`), verify file hash/`mtime`, warn on multi-instance sub-sheet blast radius, store timestamped backups in `.probio/backups/`, perform atomic replacement (with Windows sharing-lock retry), validate via round-trip re-parse, and suppress the next local watcher event.
3. **Embedded `(lib_symbols ...)` Rendering:** Parse KiCad's embedded vector graphics inside `.kicad_sch` directly so schematic symbols and pin locations match Eeschema with `0.00 mm` accuracy.

## Consequences

- **Positive:** Crash-proof simulation, true multi-core statistical throughput, minimal 1-line Git diffs in user KiCad repos, and visually faithful schematic rendering.
- **Negative:** Adds a small binary IPC framing layer between `probio-sim` and `probio-sim-worker` (~1–2 ms spawn/reuse overhead, amortized via pooled workers).
