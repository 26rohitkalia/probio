# Changelog

All notable changes to **Probio** will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- `probio-core`: double-precision (`f64`) engineering SI/RKM/Unicode/math value parser, E-series (`E12`/`E24`/`E96`/`E192`) snapper, multi-plot binary/ASCII `.raw` reader, `< 2 ms` glitch-preserving 1M-point envelope decimator, uniform `.tran` resampling, Radix-2 FFT/THD/SFDR/SNR/ENOB, `.meas` `TRIG`/`TARG`, Bode stability, SMPS/PDN/diff-pair/Yield-Cpk analytics, mandatory `tanh` audio limiter, and unit-aware expression evaluator.
- `probio-kicad`: span-preserving S-expression CST parser and atomic lossless `.kicad_sch` surgical patcher (`.probio/backups/`, pre-write hash check, native `Sim.*` allow-list + `(exclude_from_sim yes|no)`), embedded `(lib_symbols)` vector geometry, multi-instance hierarchical sheets with path-traversal/cycle guards, `< 0.1 ms` 2D spatial grid index, 16-class parameter audit, 16 curated verified SPICE models, multi-`.subckt` vendor `.lib` importer, `.kicad_pcb` copper parasitics, and `probio.toml` persistence.
- `probio-sim` & `probio-sim-worker`: strict `NFR-SEC-01` SPICE deck sanitizer, KiCad-to-SPICE deck builder with explicit `Sim.Params` parasitic expansion and Virtual Bench overrides, Monte Carlo / Tornado / PVT / SOA / Foster RC `Tj(t)` / E-Series Goal-Seek Optimizer / Chan `B–H` / IBIS `.ibs` / Circuit Linter / Convergence Pinpointer, and crash-isolated out-of-process `libngspice` C-FFI warm worker with shared heartbeat crash attribution.
- `probio-app-core`: headless MVU state store, canonical 9-level `Esc` peel stack, `400 ms` coalesced baseline-aware Undo/Redo, DAW Solo/Mute restore, 2-track `CoordinateSpine`, Zoom History stack, external reload buffering, and memoized `f32` plot vertex selectors.
- `probio-cli` & `probio-kicad-plugin`: `probio doctor`, `check`, `run`, `verify --markdown`, `export-html`, automated Layer 4 architecture/precision/idle-CPU/trademark policy gates, and ultra-thin `< 250 LOC` KiCad PCM companion extension.
- `probio-desktop`: pure-Cargo Tauri v2 **Probium UI** desktop workbench (zero Node/Bun/`node_modules`) with canvas-first dark-studio architecture: native OS menu bar (`tauri::menu`), single `44px` calm top studio bar with unified `▶ Run | ⚡ Live` split transport, `44px` vertical Activity Rail with collapsible drawer and 2-column 12-instrument visual launcher, auto-hiding contextual Right Inspector, floating frosted-glass schematic pill toolbar, zoom-adaptive dot-grid & purposeful EDA color grammar (Obsidian / Graphite / Paper Studio Light), collapsible left Scope Channel Strip with phosphor-grade 120 fps min-max pixel-envelope traces and direct X/Y axis scaling, theme-native instrument charts, Command Palette (`⌘K`), and lossless KiCad CST Diff & Sync Gate (`⌥↵`).
- Software Requirements Specification ([docs/SRS.md](docs/SRS.md)), ADRs 0001–0004 ([docs/adr/](docs/adr/)), GPL-3.0-or-later licensing, GitHub CI workflow, and Manta Glider SVG/PNG brand asset kit (`assets/brand/`).
- `probio-desktop`: Find Part (`⌘F`), keyboard zoom (`⌘+` / `⌘−` / `⌘0`), hold-`Space` panning, `Delete` to remove a probe, and layout, preferences and window position restored on launch.
- `probio-desktop`: sub-sheets can be opened (double-click, the sheet path menu, or `⌘K`) and left with `⌥↑`. Find Part, diagnostics and "Show on Schematic" open the right sheet.
- `probio-desktop`: the last project reopens with its sheet, probes, analysis and unsynced edits, and recent projects are listed in the project menu.
- Parts that are not simulated as themselves are now named next to every result: on the schematic and status bar, in the inspector and review panel, by `probio run`, `verify` and `export-html`, and over MCP. `probio verify --require-models` fails on them.
- Loop gain: phase and gain margin of a feedback loop, measured without changing the operating point, with a plain verdict on stability.
- Noise: output noise density and totals, and a ranking of the parts that cause it.
- DC sweep of a source, a resistor or the temperature, plotting any voltages and currents.
- `probio-desktop`: pass/fail limits on any signal, set in the new Limits tab or from a scope channel. Every run is judged against them, and the scope marks where a signal leaves its range. They are saved in the project's `probio.toml`, which `probio verify` checks too.
- `probio.toml`: a spec can name its `analysis` (`tran`, `ac` or `op`). `probio verify` and the MCP tool run each analysis the specs need.
- `apps/probio-desktop/ui-tests/webkit`: about 90 checks that drive the real UI in WebKit with real schematics.
- `probio-desktop`: select a net to see its voltage and every sheet and pin it reaches, and go to any of them.
- `probio-desktop`: a Changes tab lists what moved since the circuit was last untouched, biggest first, and marks it on the schematic. Any run can be the one to compare with.
- `probio-desktop`: sheet boxes show the voltage at their pins and a mark if a part inside is overstressed. Library part names show the value inside them (10K, not R1206_10K_1%).
- `probio-desktop`: the Circuit panel says what is being simulated: where each supply gets its voltage, whether anything drives the circuit, and which parts are left out or replaced, each with a way to fix it. It opens by itself the first time a project lacks something. Signals and supplies you add are kept with the project.
- `probio-kicad`: the `.tran`, `.ac` and `.op` commands written on a schematic set the analysis, and `K` lines couple inductors.
- `probio-sim`: KiCad's voltage-controlled switch, transmission line, formula sources, built-in op-amp, and transistors and diodes described by `Sim.Params`.
- `probio-desktop`: type a number on a selected part to change its value, and use sums in value boxes: `10k/3`, `*2`, `+10%`. Arrow keys and `Tab` go from part to part, `⌘C` copies a value, and clicking a reading copies it.
- `probio-desktop`: hold `\` to see the circuit and plot as they were before the last change. Pointing at a line in Changes marks the place and shows its old and new waveforms.
- `probio-desktop`: a notification when a run of over five seconds ends while another app is in front.
- A verdict on the whole board after every run: what is wrong or risky, how that is known (simulated, calculated or assumed), how to fix it, and what could not be checked. It covers part limits, regulator settings, headroom and heat, supply voltages, LED current, polarity, gate voltage, I²C pull-ups, unconnected inputs, logic levels, coil diodes, supply capacitors and crystal loading. It is in the Checks tab and status bar, `probio run`, `export-html` and MCP.
- `probio-cli`: `probio review <project>` prints the verdict, and exits with 1 if there is a problem.
- `probio-sim`: adjustable regulators are simulated from their feedback resistors, with the reference voltages of about 150 part families. Their switching is not simulated, and the results say so.
- Scope: click a channel to open its measurements, over the whole run or a part marked with `⇧`-drag. Pointing at one shows it on the waveform, clicking it makes it a limit. Each channel can have its own scale, and currents beside voltages get one by themselves.
- Scope: Find steps through short or long pulses, slow edges, pulses that are too low, and levels crossed. A strip below the plot shows the whole run while you are zoomed in.
- Scope: right-click a moment and choose What Happened Here? for the signals that moved around it, in the order they began to.
- X-Y plots and eye diagrams of the last run.
- Limits on frequency, duty, rise time, fall time and overshoot, in the app, `probio verify` and MCP: `freq(V(clk))`, `rise(V(out))`.
- The voltage lost in the board's copper, worked out from the tracks, vias, pads and filled zones in the `.kicad_pcb` next to the schematic, with the currents of the simulation. The checks name chips that get too little and tracks that get warm, and selecting a net shows the loss at each pin.
- What a chip that is not simulated draws can be set in the inspector. It loads the simulated supplies and is kept in `probio.toml`, which the command line and MCP use too.
- `probio-desktop`: the board in place of the schematic (`G`), with the selection shared between the two. The copper is coloured by voltage lost, current or an estimate of how warm the board gets.
- `probio-desktop`: click a track to see its current, warming and how wide it can get. Another width is tried in the simulation first and written to the `.kicad_pcb` with the other changes.
- Notes on layout that makes a board noisy: fast signals without ground under them, layer changes far from a ground via, large switching loops and distant capacitors. A click on one goes to the place on the board.
- **Why is it at this voltage?** The inspector of a net walks back through the solved circuit, part by part, to where the voltage comes from. It says so when the trail ends. Also `probio why <project> <net>`, and `why` in the MCP server.
- **What matters most.** Each resistor, capacitor and coil is moved to both ends of its tolerance, and the schematic is coloured by how far that moves the net.
- **Power.** The Energy panel is now Power. It lists every supply under the one it is made from, with its current, the heat of the part that makes it, and how much more that part could give. `probio review` prints the same.
- Opening or shorting a part colours what that changes on the schematic and sums it up in the inspector.
- A finding for a regulator that gives nearly all or more than the current it is made for. An `Imax` field on the symbol sets the limit.
- Findings about a regulator's setting, an LED, a pull-up or a crystal offer the standard values that would settle them. One click tries them and says whether that was enough.
- **Find Values** replaces Find a Value: up to four parts may change, for as many goals as you like, or for your limits. It compares the ways there are by number of changes, accuracy and power.
- **Battery Life** adds up what a board takes asleep, awake and sending, and says which of them empties the battery. The modes are kept in `probio.toml`.
- **Power-Up** shows when each supply is ready, in which order chips get theirs, overshoot and the current it takes.
- **Abuse Tests** try the supply reversed, plugged in live and shorted, and static on every connector. They are estimates and say what they can't judge.
- Generic fixed regulators no longer all draw 5 mA for themselves. Known low-power ones draw what their datasheet says, and Battery Life names those it doesn't know.
- **Look at it when** in the inspector of a microcontroller is a breakpoint on the circuit: each time a net passes a level, it shows the function that was running, the registers that changed and the pins, and moves the scope there.
- **Substitute Part** runs the board with another part in the place of one: whether it takes the voltage, current and power it would get, and which limits, checks and voltages change.
- **Scope Capture** opens the CSV a real oscilloscope saved and lays it over the simulated signal: how far apart they are, where most, and every measurement side by side. It lines the two up itself and notices a probe set to the wrong factor.
- **Save as KiCad Block** puts a sheet in a KiCad design block library with the limits that are about it. Place the block in another project and Probio offers those limits there, with the names of the nets it now has.
- **Bring-Up** lists what to do with a new board: shorts to look for, how far to open the current limit, and what every supply should read and where to put the probe. It judges your readings, says what to look at when one is wrong, and is part of a shared result.
- `probio changes` says what changed since a git commit, or between two: parts, wiring, voltages, supply currents, findings and limits. It fails when something got worse, so it can check every commit, and it leaves the repository alone.
- Share Result: one HTML file with the schematic, the waveforms, what the checks found, the limits and the notes, using the same views as the app. It opens in any browser with nothing to install and says nothing about your folders. `probio export-html` now writes the same file.
- Everyday parts of real boards are simulated: USB connectors give power, and a value that can't be read stops only its own part instead of the whole board.
- Chips that firmware talks to: sensors, memories, displays, converters, port expanders and shift registers on I²C, SPI, 1-Wire and plain pins, such as BME280, MPU-6050, 24LC256, W25Q, SSD1306, MCP3008, DS18B20, DHT22, WS2812 and 74HC595. Compiled drivers talk to them over the simulated wires, so a missing pull-up or a slow edge breaks the conversation as it would on the board.
- `probio-desktop`: the inspector of such a chip has sliders for what it measures, draws its display, and says how often it was called. What was set is offered to KiCad as `Sim.Params`.
- Raspberry Pi Pico and RP2040: programs built with the maker's SDK run as they are, from `.uf2` or `.elf`. Both cores, PIO, DMA, PWM, the converter, timers, UART, SPI, I²C and the functions in the ROM are simulated. USB, the date clock and the interpolators are not, and a program that uses them is told so.
- The verdict names two chips at one I²C address, and a program that calls an address where nobody is.

### Changed
- `probio-desktop`: undo also covers probes, plotted expressions, and signals and supplies you added. A value that can't be used is refused where it was typed. Clicking away from a changed span runs it.
- `probio-desktop`: stress findings are only in the Checks tab. The left panel that repeated them is now Circuit.
- `probio-desktop`: two-finger scroll pans the schematic; pinch or `⌘`+scroll zooms at the cursor. The previous behaviour is a setting.
- `probio-desktop`: Select mode highlights a clicked net instead of probing it. Double-click the wire, or press `V` for Probe mode.
- `probio-desktop`: part values step with `⌥`+scroll only, never plain scroll. Clicking away from the inline editor saves; `Esc` discards.
- `probio-desktop`: the unpinned inspector floats over the schematic instead of resizing it, and instruments open from a compact list.
- `probio-desktop`: schematics draw in neutral ink so colour always means data: probes, voltages (with Bias on) or faults. Labels are placed so they never overlap, and line weight follows zoom.
- `probio-desktop`: each net has one tag showing its name and, when probed, its live voltage. Scope traces are thinner, without fills or glow.
- `probio-desktop`: one visual system with four text sizes, two control heights, one corner style, and green kept for Run, active and passing states.

- `probio-desktop`: every instrument has the same form, verdict, facts, tables and plots, in plain words. All plots read out under the pointer and follow the theme, a kept baseline is remembered per project, parts in tables lead to the schematic, and an instrument opened by dropping a net on it runs for that net.
- `probio-desktop`: one name for each thing across the launcher, menus, command palette and panels. Bode is Frequency Response, FFT is Spectrum, PDN is Supply Impedance, PVT is Corners, FMEA is Fault Sweep, SOA is Stress & Heat, and the palette still finds them by their old names. The Checks panel and tab now list the same findings.
- `probio-desktop`: made to run smoothly on slow computers, with a 2015 MacBook Air as the target. Panning slides the drawn schematic instead of redrawing it, long waveforms are drawn from an index of their peaks without losing any, input is drawn once per frame, and a machine that falls behind while zooming stretches the picture and sharpens it at the end. A UI check holds the drawing times to a budget.
- `probio-desktop`: opening projects and reading results no longer blocks the window, and boards with hundreds of nets no longer load every sample of every net into memory.
- Results of long runs are worked out several times faster, and Live sends much less with each update. Its channel readings, stress checks, lint, netlist and log refresh about once a second.
- Sweeps run one simulation per physical core and leave room for the app. Release builds are optimised across crates.

### Fixed
- Chips with firmware, on all three architectures: interrupts, SysTick or the machine timer, sleep, every timer with its PWM modes, and serial ports that take the time they take. Programs built with ordinary compilers for the ATmega328P, ATtiny85, STM32F0/G0 and RISC-V now run as on the chip; before, one that waited for a millisecond tick waited forever.
- ATtiny85: it has its own registers, memory and interrupts instead of those of an ATmega328P.
- STM32: PWM comes out of the timer and pin the firmware chose, ports C, D and F exist, and the chip runs at the clock the program switches to.
- The edges of a chip's pins are sharp to 125 ns in the circuit instead of as wide as a step, so duty cycles and fast serial signals are right. Runs with a chip take about half the time.
- A chip held in reset no longer makes up for the lost time when it is let go.
- A breakpoint on the circuit shows the chip after the pin has switched, not just before.
- `Sim.Firmware` can name an `.elf`. A file for another kind of chip, or one too large, is refused with the reason.
- A crash of the firmware is a finding, and parts of the chip that a program uses and that are not simulated are listed. A chip that is only simulated as a similar one says so.
- MCP: firmware runs in `run_simulation` and `verify_specs`, and the result has what each chip sent.
- Nets such as `+3V3`, `USB_D-` or `SDA` show their voltage and waveform. The simulator renames them to `_pos_3v3` and `sda`, and results kept those names, so the schematic and the scope could not match them. Labels that differ only in case, `SDA` and `sda`, are two nets, as in KiCad.
- A run that ngspice gives up on partway is reported. What it had solved until then used to pass for the whole run.
- A bandwidth limit made in the app always failed, because `bw(V(out))` was not understood.
- The last points of a run could be thousands of volts of noise, when the simulator closed in on the stop time in ever smaller steps. They no longer count as peaks.
- The board's copper counts the current of LEDs and Zener diodes.
- Track heating uses the effective (RMS) current, so tracks that carry short bursts are no longer judged too cool.
- `probio-sim`: a supply fed by a regulator was also held at the voltage in its name, which hid a wrongly set regulator. A regulator with nothing at its input could draw over 100 A.
- `probio-sim`: a linear regulator draws its load current from its input, so its heat and the load on the supply before it are right.
- `probio-sim`: a ferrite bead marked `600R` was simulated as 600 H.
- `probio-sim`: a resistor's power limit is compared with its average power, not a momentary peak. Limits are also read from values such as `10uF/25V` and from the size of a resistor.
- `probio-kicad`: parts marked "do not populate" in KiCad are left out of the circuit.
- Boards with a capacitor that leads nowhere no longer depend on ngspice's fallbacks to find an operating point, which could hang.
- A surge protector (`TVS1`) is named as a part without a model instead of being simulated as a transformer or a transistor.
- On Windows, op-amps and logic gates simulate when KiCad is in a folder with a space in its name, such as `Program Files`, and netlists can no longer include files from outside the project through paths like `/etc/...`.
- `probio doctor` says when ngspice's code models are missing, and no longer hides a failed check of the bundled engine.
- The notification about a finished long job arrives even when the window is hidden.
- `probio-core`: a capacitor marked with a bare voltage, such as `100n/50`, was simulated as the quotient (2 nF). With spaces, `100n / 50` is still a division.
- `probio-desktop`: clicking Run right after typing a value stopped the run that leaving the box had started. Live could stall when resumed quickly after a pause.
- `probio-desktop`: kept and fading waveforms were drawn on the wrong scale when the new run changed the axes.
- `probio-desktop`: removing the soloed channel left the plot empty, and removing a difference trace left its mark on the schematic.
- `probio-desktop`: an unusable value was accepted if another part on the sheet had a problem too.
- `probio-sim`: sources set up in KiCad's own simulation fields were simulated at 0 V or with the wrong shape. A test now compares every kind of KiCad source and part with KiCad's own netlist.
- `probio-kicad`: a new value for a part that keeps it in `Sim.Params` is written there, where KiCad reads it.
- `probio-kicad`: a `D_TVS_Filled` surge protector was taken for an LED, and `NJFET` parts were not recognised.
- `probio-kicad`: a chip drawn in several units is one part with a name for each unit, as KiCad shows it (IC2A, IC2B). Current, power and stress are read per unit; before, every unit reported the last one's current.
- `probio-kicad`: a reference is read for the project being opened. A schematic copied from another project could show that project's names.
- `probio-kicad`: a symbol altered on its own sheet uses its own drawing and pins. Such parts had no pins, so they were left out of the circuit. Copies of a sheet can hold different units of one chip.
- `probio-core`: Spectrum analyses whole cycles, so the fundamental, distortion and harmonics no longer depend on how long the recording is. It says so if the signal does not repeat.
- `probio-desktop`: writing to KiCad updates every unit of a chip, and warns first if KiCad has the schematic open.
- `probio-desktop`: dialogs and the DC sweep relied on features missing from the WebKit in macOS 12.
- `probio-desktop`: Bode, FFT, PDN, Monte Carlo, PVT, FMEA and Goal-Seek simulated the saved file. They now use the circuit on screen, with unsynced values, bypassed parts, switch positions and imported models.
- `probio-desktop`: menu names containing `&` lost it.
- `probio-sim`: both halves of a dual op-amp were wired to the same pins. Each now has its own inputs and output, and only the supplies are shared.
- `probio-sim`: Monte Carlo read a `1M` resistor as 1 mΩ and misread values such as `100nF/10V`.
- `probio-sim`: parts without a model are never swapped for one that behaves differently. Transistor polarity, Zener voltage and regulator voltage come from the part, or the part is left out. Before, a PNP could be simulated as an NPN, any Zener as 5.1 V, and an LM7812 as a 5 V regulator.
- `probio-kicad`: part numbers with package codes (`TL072CD`, `2N2222A`, `1N5819S4(SOD-123)`) use the built-in model.
- CI: every run failed at checkout because `actions/checkout` cannot fetch this repository's SHA-256 commits. It now runs, on every branch, with ngspice installed.
- `probio-kicad`: nets on nested copies of a reused sheet no longer share a name, which shorted the copies together in the simulation.
- `probio-kicad`: parts on sub-sheets use the reference KiCad assigns to each copy (`R19`) instead of an invented one (`R8_1`).
- `probio-cli`: `verify` checked only the peak of a plain signal such as `V(vout)`, so a rail that sagged below `min` could pass. Both limits now apply to the whole waveform, and specs with no limits or a mismatched `unit` fail with a reason. `max()`, `min()`, `rms()`, `avg()` and `pp()` are accepted.
- `probio-kicad`, `probio-desktop`: edits to parts on sub-sheets can be synced, each sheet is backed up, and either every file is written or none. The canvas shows the synced values, and saving a sub-sheet in KiCad now triggers a reload.
- `probio-sim`: nodes reached only through capacitors no longer hang ngspice for 30 s (default `gshunt=1e-12`), and a circuit ngspice cannot solve reports its reason instead of an empty success.
- `probio-sim`: an unknown AC source is an error instead of being silently replaced.
- `probio-core`: values such as `R47` (0.47 Ω) are understood.
- `probio-cli`: bare file names work, and the MCP `run_simulation` tool returns operating-point values.
- `probio-desktop`: a late result can no longer land on another project, stopping is not shown as a failure, and unreadable part values are refused when typed.
- `probio-desktop`: canvases stretching while panels moved, the view drifting during zoom, and probe colours differing between schematic and scope.
- `probio-desktop`: schematic SVG export failing on sheets with junctions, rectangles or circles.
- `probio-desktop`: single-letter shortcuts firing with `⌘` held, `⌥E` on Mac keyboards, drags getting stuck when interrupted, and the power clamp gesture being unreachable.
