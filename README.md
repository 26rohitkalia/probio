<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/probio-wordmark-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/probio-wordmark-light.svg">
    <img alt="probio" src="assets/brand/probio-wordmark-dark.svg" height="64">
  </picture>
</p>

Probio is an open-source SPICE simulation, mixed-signal MCU co-simulation, and circuit verification workbench for KiCad, written in Rust.

Most circuit simulators either lock you into expensive Windows-only suites or force you to redraw your KiCad schematics in a separate tool. Probio reads your KiCad 8/9/10+ schematics directly, executes real `libngspice` physics in parallel crash-isolated worker processes, renders 1M-sample waveforms at 120 fps via zero-copy binary IPC, co-simulates AVR8, ARM Cortex-M0/M0+, and RISC-V RV32IMAC firmware in lockstep with analog circuitry, and writes verified simulation parameters losslessly back to `.kicad_sch`.

## What it does

- **Direct KiCad 8/9/10+ integration & live watch.** Parses arbitrary KiCad schematics (including embedded symbol graphics, multi-unit symbols, and hierarchical sub-sheets — verified 6/6 on unmodified open-source KiCad 8/9/10 projects), auto-reloads on KiCad `⌘S` while preserving probes/zoom/virtual stimuli, offers a visual `.lib` pin-mapper modal on vendor import, and writes back native KiCad properties losslessly via CST patching.
- **120 fps zero-lag studio architecture.** Non-blocking async Tauri backend with lock-free cancellation, latest-wins live tuning, zero-copy `Float64Array` binary waveform transport (`PRB1`/`PRBW`), 2-layer offscreen schematic caching (`< 0.1%` idle animation CPU), and min-max pixel-envelope scope bucketing (1M samples @ > 120 fps with zero missed 1 ns spikes).
- **Direct-manipulation hardware bench.** Hover-to-preview ghost traces, click-drag floating differential probes `V(A) − V(B)`, `Alt+Click` current & `Shift+Alt+Click` power clamps, horizontal drag E24/E96 value scrubbing directly on the schematic, clickable inline SOA/MCU stress callouts, stacked vs. overlaid scope Y-lanes, clickable UART/I²C/SPI/PWM protocol ribbons, linked playhead-to-schematic playback, and non-destructive virtual bench stimuli (Function Generator, Dynamic Step Load, Fault Switch).
- **Lockstep multi-architecture MCU co-simulation.** Pure-Rust cycle-stepped **AVR8** (ATmega328P, ATmega2560, ATmega32U4, ATtiny85, and with them the Arduino Uno, Nano, Mega, Leonardo and Micro), **ARM Cortex-M0/M0+/M3/M4F** (STM32F0/G0/F1/F4, with the Blue Pill and Black Pill, and the RP2040 of the Raspberry Pi Pico), and **RISC-V RV32IMAC** cores, with interrupts, timers and sleep, loading `.hex`, `.elf` and `.uf2` firmware directly through `libngspice`'s `ngSpice_Init_Sync` analog pin bridge (GPIO, PWM/Timer, 10/12-bit ADC, physical 8N1 UART TX/RX, SPI, I²C, `NRST`, BOR, live CPU registers, and pin-stress linting). A crash of the firmware is part of the verdict, and what a program uses that is not simulated is named. RISC-V chips have [peripherals of Probio's own](crates/probio-mcu/src/riscv.rs). An RP2040 runs programs built with its maker's SDK, with both cores, PIO and DMA; its USB, date clock and interpolators are not simulated, nor is the USB of an ATmega32U4. STM32F1 and STM32F4 run programs built with ST's library, the Arduino core or FreeRTOS, with DMA, encoder and motor timers and floating point; their USB, CAN, date clock, watchdogs and writing to their own flash are not simulated. The firmware talks to [simulated sensors, memories, displays and shift registers](crates/probio-mcu/src/devices) over the board's own wires. Set a breakpoint on the circuit instead of the code: each time a net passes a level, see which function was running.
- **Parallel verification beyond basic `.tran`.** Bounded multi-process `WarmWorkerPool` accelerating 27-corner PVT (`3.35×`), 100-run Monte Carlo (`3.03×`), Automated FMEA, and a search for standard values that meet several goals with live streaming progress, plus Bode, FFT, PDN impedance, Curve Tracer, Electro-Thermal `Tj(t)`, and headless `probio verify` CLI.
- **A verdict on the board.** Every run is checked for overstressed parts, wrongly set or hot regulators, missing pull-ups, open inputs, mismatched logic levels and more. Each finding shows its evidence, whether it was simulated, calculated or assumed, and a fix, and what could not be checked is listed. `probio review` does the same in a terminal or CI.
- **The board's copper counts.** With the `.kicad_pcb` next to the schematic, Probio solves the voltage lost in tracks, vias and filled zones at the simulated currents, and shows what each pin really gets.
- **Ideal or Board.** One switch puts the resistance, inductance and capacitance of the real copper between the parts, so ringing and overshoot show up before the board is made. [Its accuracy](docs/BOARD_PHYSICS.md) is checked against textbooks, another solver and published measurements.
- **Switching loops.** For each regulator and half bridge: the inductance of its loop, the copper to blame, an estimate of the ringing, and changes to the layout with their effect worked out, shown on the board before you move a part.
- **Supplies that hold.** What a chip sees of its supply, with each capacitor at the end of its real way over the board and with what its voltage leaves of it. Probio names the weak spot, the capacitors you can spare, and the fewest to add.
- **Board temperature.** Heat of the parts and of the current in the copper, solved through every layer into still air. Probio names the hottest part, says why, and tries vias, more copper or wider tracks. It is [checked](docs/BOARD_PHYSICS.md) against IPC-2152 and packages on the JEDEC board.
- **Inductors.** Whether one saturates, or what to look for in a shop. For one you wind: core loss for the real waveform from the makers' measurements, winding loss, temperature, turns and gap, and the smallest cores that do.
- **Yield.** How many boards would miss a limit when parts vary, with its confidence, from about 60 simulations. It names the parts to blame and which tighter tolerance would do, and lets you try it.
- **Emissions.** The most each clock and switch node can radiate with cables on the board, against the limits, and the gap, edge or missing plane to blame. What would help comes with its effect. It is a bound and no test, and says so.
- **Track impedance.** What a net or a pair such as USB has along its tracks, solved from the real cross-section on any layer. It says whether that matters at its length, where the plane is missing, and which width would be right. Try the width, then write it to KiCad.
- **Crosstalk.** How far the edges of neighbouring tracks move a net, solved in time along their real routes, with what drives or holds it. It finds the net that suffers most, names the neighbour and the place, and says what more distance, slower edges or a capacitor would leave.
- **Differential pairs.** Whether USB, PCI Express, HDMI, MIPI, Ethernet, CAN and LVDS are routed as chip makers ask, all the way through their series resistors and capacitors, and the worst-case eye at the far end that says if it matters.
- **Assumptions in one place.** What no KiCad file says, such as a clock’s rise time or a chip’s heat, is told once, kept in `probio.toml` with the project, and used by every tool. What a tool assumes by itself is marked with a question mark.
- **One review of everything.** Design Review runs the checks and every layout tool without input, and lists problems, risks and what is undetermined, most severe first. Findings are pinned on the board and the schematic, compared with the previous review, and can be accepted with a reason that is kept with the project.
- **Side by side with KiCad.** With KiCad 9 or later and its API turned on, Probio judges the board as it is on your screen there, saved or not. What you pick there is picked here, `K` shows a part or net there, and a new track width lands in the open board, where `⌘Z` takes it back.
- **See it on the board.** Press `G` to swap the schematic for the board, with the same part or net selected. Colour the copper by voltage lost, current or heat, try another track width, and write it to KiCad.
- **Ask it why.** Select a net to see why it is at its voltage, back to the source, and which parts it depends on most. Open or short a part to see what that does. The Power panel (`⌥E`) shows every supply and what its regulator has to spare.
- **Beyond a sunny day on the bench.** Battery life through sleep, work and radio bursts, the order in which supplies come up, and what a reversed plug, a short or static does. Substitute Part runs the circuit with what the shop has in stock before you order it. A sheet that works can be saved as a KiCad design block, and its limits go with it.
- **Zero-setup bundled distribution.** Supports bundling `libngspice` and trusted XSPICE codemodels (`digital.cm`, `analog.cm`, `spice2poly.cm`) inside Tauri app resources with strict FIPS 180-4 SHA-256 verification and automatic fallback to KiCad or system installs.

## Verified Performance Highlights

Measured on Apple Silicon (6 cores, `--release`, real `libngspice` 47) — full tables in [docs/PERFORMANCE.md](docs/PERFORMANCE.md):

- **Binary IPC vs. JSON (1M samples × 4 traces):** `22.92 ms` vs. `316.34 ms` worker transport (**13.8× faster**), `0.020 ms` vs. `114.62 ms` WebView decode (**5,767× faster**), **2.30× smaller** payload
- **Scope Decimation (1M samples × 4 ch @ 1920 px):** `5.59 ms/frame` (**179 FPS theoretical**, 1 ns spike preserved)
- **Parallel Sweeps (`WarmWorkerPool`, 5 workers):** 27-corner PVT **3.35× faster** (`139.7 ms`), 100-run Monte Carlo **3.03× faster** (`561.1 ms`)
- **Wild KiCad 8/9/10 Torture Suite:** **6/6 (100%)** unmodified real-world projects pass parse, CST patch, netlist, and live `libngspice` execution

## Workspace structure

- `crates/probio-core` — `f64` electrical quantities, streaming `.raw` reader, envelope decimation, DSP & protocol decoders
- `crates/probio-kicad` — KiCad S-expression CST parser/writer, symbol geometry, parameter rules
- `crates/probio-mcu` — pure-Rust lockstep AVR8, ARM Cortex-M0/M0+ Thumb, and RV32IMAC RISC-V cores + ELF32/IHEX loaders
- `crates/probio-sim` — solver ports, deck builder, binary IPC, parallel `WarmWorkerPool`, SHA-256 bundle verifier, reliability analyses
- `crates/probio-app-core` — headless application state, command bus, undo stack
- `apps/probio-sim-worker` — isolated `libngspice` C-FFI worker process
- `apps/probio-cli` — headless CLI and CI verification runner
- `apps/probio-desktop` — desktop shell and Probium Studio UI

## Building & Zero-Setup Bundling

Requirements:

- Rust (stable, 1.80+) via [rustup](https://rustup.rs/)
- KiCad 8/9/10+ (for `kicad-cli` and bundled `libngspice`) or a system `ngspice` install
- On Linux desktop builds: `libwebkit2gtk-4.1-dev` (and standard Tauri GTK system headers)

```bash
# Build worker and run full unit + live libngspice integration test suite
cargo build -p probio-sim-worker
cargo test --workspace

# An installer for this computer, with ngspice and the command line inside (needs npx)
./scripts/build_ngspice.sh
./scripts/package.sh
```

A tag such as `v0.2.0` makes a draft of a release with the installers for macOS 12 and later (Intel and Apple silicon), Linux and Windows. They are not signed by Apple or Microsoft: on a Mac, open Probio once, then allow it under System Settings → Privacy & Security.

## Checking a board on every commit

`probio changes` compares a project with an earlier commit: parts, wiring, voltages, supply currents, findings and the limits in `probio.toml`. It exits with 1 if there is a new problem or a limit is no longer met.

```bash
probio changes hardware/                        # what you changed since the last commit
probio changes hardware/ --from main --to HEAD  # what a branch changes
```

In a GitHub workflow, put the report on the page of the run. Fetch the history (`fetch-depth: 0`), so that there is something to compare with:

```yaml
- run: probio changes hardware/ --from "origin/$GITHUB_BASE_REF" >> "$GITHUB_STEP_SUMMARY"
```

`probio export-html hardware/ --out result.html` writes the result as one page that opens in any browser, to keep with a release or send to someone.

## With an AI assistant

`probio mcp` lets an assistant read a design, simulate it and judge the board, on this computer and without a network. Add it to any client that speaks the Model Context Protocol:

```json
{
  "mcpServers": {
    "probio": { "command": "probio", "args": ["mcp", "--workspace", "/path/to/your/boards"] }
  }
}
```

It has seventeen tools, from a review of the whole design to the pins on one net. Each answer has a verdict, its evidence, what was assumed, and fixes that were solved again. It sees only the workspace and writes nothing: a change to KiCad comes back as a diff. A misspelt part, net or argument is refused instead of being skipped, so that an answer always belongs to the question.

What you know about a net, a part or the board goes into `probio.toml` next to the project. The app, the command line and the assistant all use it:

```toml
[[assumptions]]
net = "SCK"
hertz = 8e6
rise_seconds = 5e-9
note = "slew rate set in firmware"

[[assumptions]]
part = "U3"
watts = 0.8
note = "datasheet, at 1 A"
```

## Docs

- [Verified Performance Report](docs/PERFORMANCE.md)
- [Specification](docs/SRS.md)
- [Architecture Decision Records](docs/adr/)
- [Contributing](CONTRIBUTING.md)
- [Changelog](CHANGELOG.md)

## License

Licensed under the [GNU General Public License v3.0 or later](LICENSE). See [NOTICE](NOTICE) for third-party attributions.
