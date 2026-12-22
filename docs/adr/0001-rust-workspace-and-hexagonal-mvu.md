# ADR-0001: Rust Workspace, Hexagonal Core, Data-Oriented IDs & MVU Command Bus

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

Circuit simulation workbenches combine compute-heavy numerical DSP (`f64` waveforms, FFT, Monte Carlo), intricate CAD file manipulation (KiCad S-expressions), stateful interactive canvases (schematic probing, multi-pane oscilloscope), and headless CLI automation.

Earlier prototype experience with a JVM + imperative SWT workbench highlighted three structural failure modes:
1. Imperative UI controllers entangling widget state, simulation lifecycles, and background timers led to layout regressions and high idle/animation CPU usage.
2. Stringly-typed component/net references scattered across parsers, renderers, and trace resolvers created subtle synchronization bugs.
3. Bundling a JVM + JNA added memory overhead and GC/JIT latency on modest hardware.

## Decision

1. **Pure Rust Cargo Workspace:** Split the codebase into strict domain crates (`probio-core`, `probio-kicad`, `probio-sim`, `probio-app-core`) and thin binary shells (`probio-sim-worker`, `probio-cli`, `probio-desktop`).
2. **Hexagonal Architecture (Ports & Adapters):** All domain crates are pure functional cores communicating with external I/O (`libngspice`, `kicad-cli`, filesystem, `notify`, KiCad IPC) exclusively through Rust traits.
3. **Data-Oriented Design with Typed IDs:** Represent schematic and waveform entities in flat contiguous arenas indexed by newtype IDs (`ComponentId`, `NetId`, `WireId`, `PinId`, `TraceId`), backed by a 2D spatial index for hover/click hit-testing.
4. **MVU Command Bus + Memoized Selectors (`probio-app-core`):** Route every state mutation (GUI buttons, shortcuts, `⌘K`, CLI, KiCad IPC) through a single typed `Command` enum and pure `reduce(&mut AppState, Command) -> Vec<Effect>`. Expose read-only state exclusively via dirty-tracked Selectors.

## Consequences

- **Positive:** Single code path for GUI/CLI/Undo/Redo (strict DRY); 100% headless unit testing of all user workflows; natural Rust ownership without two-way binding borrow-checker friction; tiny native memory footprint and `< 2 ms` 1M-point decimation.
- **Negative:** Requires disciplined upfront modeling of `Command` and `Effect` types before adding UI controls.
