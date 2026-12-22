# ADR-0003: Crash-Isolated `libngspice` Worker & Lossless KiCad CST Write-Back

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Two high-risk failure modes in KiCad-coupled SPICE workbenches are:
1. **In-Process Native Solver Faults:** `libngspice` is a large C library with global mutable state. Linking it directly into the GUI process means a bad vendor `.lib` model, stack overflow, or convergence segfault terminates the entire application — and prevents true multi-core parallel Monte Carlo/FMEA execution.
2. **Destructive Schematic Editing:** Re-serializing an entire `.kicad_sch` AST often reformats whitespace, reorders properties, or strips unfamiliar fields from newer KiCad versions, creating noisy Git diffs and risking schematic corruption.

## Decision

1. **Out-of-Process `probio-sim-worker`:** Execute `libngspice` via Rust `libloading` C FFI inside a tiny, stateless child binary (`apps/probio-sim-worker`) managed by `probio-sim`.
   - Protects the desktop UI from C-level crashes.
   - Enables instantaneous `SIGKILL` cancellation of stuck simulations.
   - Enables safe multi-core parallel Monte Carlo, corner sweeps, and FMEA via worker pools.
2. **Span-Preserving KiCad CST Write-Back:** Parse `.kicad_sch` into a Concrete Syntax Tree recording exact byte spans. Parameter write-backs patch only the target `(property ...)` span inside the matching `(symbol (uuid ...))` block, create a `.probio.bak` backup, perform atomic file replacement, validate via round-trip re-parse, and suppress the next local filesystem watcher event.
3. **Embedded `(lib_symbols ...)` Rendering:** Parse KiCad's embedded vector graphics inside `.kicad_sch` directly so schematic symbols and pin locations match Eeschema with `0.00 mm` accuracy.

## Consequences

- **Positive:** Crash-proof simulation, true multi-core statistical throughput, minimal 1-line Git diffs in user KiCad repos, and visually faithful schematic rendering.
- **Negative:** Adds a small binary IPC framing layer between `probio-sim` and `probio-sim-worker` (~1–2 ms spawn/reuse overhead, amortized via pooled workers).
