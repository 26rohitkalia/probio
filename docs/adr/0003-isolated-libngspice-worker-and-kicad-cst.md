# ADR-0003: Crash-Isolated `libngspice` Worker & Lossless KiCad CST Write-Back

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Two high-risk failure modes in KiCad-coupled SPICE workbenches are:
1. **In-Process Native Solver Faults:** `libngspice` is a large C library with global mutable state. Linking it directly into the GUI process means a bad vendor `.lib` model, stack overflow, or convergence segfault terminates the entire application — and prevents true multi-core parallel Monte Carlo/FMEA execution.
2. **Destructive Schematic Editing:** Re-serializing an entire `.kicad_sch` AST often reformats whitespace, reorders properties, or strips unfamiliar fields from newer KiCad versions, creating noisy Git diffs and risking schematic corruption.

## Decision

1. **Out-of-Process `probio-sim-worker` (Packaged as Tauri `externalBin` Sidecar):** Spawned in an isolated empty temp `cwd` with trusted `SPICE_SCRIPTS` (blocking untrusted project-local `.spiceinit` execution) by an OS process-pool adapter kept strictly outside pure `probio-sim`/`probio-app-core`. Loads `libngspice` via Rust `libloading` C FFI (resolving XSPICE `*.cm` codemodels before `ngSpice_Init`).
   - Updates a cross-platform **parent-owned `mmap` heartbeat slot** (anonymous temp file / Windows `CreateFileMappingW` using atomic seqlock `AtomicU32`/`AtomicU64`) so crash attribution (`Suspect: M1 @ t = 1.4 ms`) survives `SIGSEGV`/`SIGABRT`/`SIGKILL`.
   - Keeps **1 warm interactive worker** idle (`alterparam` + `reset` + `destroy all`, non-blocking pthread callbacks wrapped in `catch_unwind`, automatic run-count/RSS recycle cap) and spawns batch workers lazily. Cancellation tries `bg_halt` before `SIGKILL` + instant background pre-warm.
2. **Span-Preserving KiCad CST Write-Back:** Parse `.kicad_sch` into a Concrete Syntax Tree recording exact byte spans (preserving `CRLF`/BOM, Unix mode bits, whitespace, comments, and escaping S-expr quotes/backslashes/newlines). Parameter write-backs target KiCad's native `(property ...)` allow-list (`Value`, `Tolerance`, `Power_Rating`, `Sim.Library`, `Sim.Name`, `Sim.Device`, `Sim.Pins`, `Sim.Params`) and the boolean symbol node `(exclude_from_sim yes|no)`, verify file hash/`mtime`, resolve multi-instance sub-sheet conflicts explicitly, store timestamped backups in `.probio/backups/`, create atomic temp files in the **same directory** (avoiding `EXDEV`, with Windows sharing-lock retry), validate via round-trip re-parse, and suppress watcher events for both temp and target filenames.
3. **Embedded `(lib_symbols ...)` Rendering:** Parse KiCad's embedded vector graphics inside `.kicad_sch` directly so schematic symbols and pin locations match Eeschema with `0.00 mm` accuracy.

## Consequences

- **Positive:** Crash-proof simulation, true multi-core statistical throughput, minimal 1-line Git diffs in user KiCad repos, and visually faithful schematic rendering.
- **Negative:** Adds a small binary IPC framing layer between `probio-sim` and `probio-sim-worker` (~1–2 ms spawn/reuse overhead, amortized via pooled workers).
