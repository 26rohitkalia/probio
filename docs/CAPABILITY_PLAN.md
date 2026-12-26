# Capability plan: board design analysis without a commercial suite

Goal: a KiCad user can design a board from schematic to sign-off analysis without a commercial
suite. IC design is out of scope. This document lists what is missing, the published method for each
gap, the order of work and the data each step will be validated against.

The rules in [BOARD_PHYSICS.md](BOARD_PHYSICS.md) apply: no number is shown unless its method is tested, and a
2015 MacBook Air is the slowest supported machine. Until a step has passed its validation, its results are labelled
"not validated" and give no Pass or Over limit verdict.

Design principles:

- **One engine.** Tracks, vias, connectors, planes and 3D windows are all blocks with ports, joined in the frequency
  domain. Eye, crosstalk and memory margins are read from the same result.
- **One plane solver.** Plane resonance, supply impedance and the return path of a via need the same quantity: the
  impedance between two planes. The 3D solver reuses its mesh and its frequency sweep.
- **Stop when the verdict is settled.** Bound first, then formula, then full solver. The next stage runs only if the
  remaining error could change the verdict.
- **Few tools.** New analyses join existing views. No tool is added for a method.

## 1. Position today

| Area | Probio today | Gap |
|---|---|---|
| Schematic, layout | KiCad | Constraints do not carry from analysis to layout |
| Circuit simulation | ngspice, yield, corners, stress, loop gain | Vendor libraries; model coverage; loop gain of switching converters |
| DC drop, supply impedance | Copper resistance, supply impedance, decoupling | Plane resonance; speed |
| Reflection, crosstalk, eye, DDR | Impedance, crosstalk, eye of a pair | Vias, branches and connectors in the eye; roughness; IBIS; S-parameters; DDR |
| Heat | Steady state in still air | Airflow, enclosure, heating over time |
| Full-wave fields | None | Everything |
| RF circuits | None | S-parameter analysis, matching, noise figure, distortion |

## 2. Gaps in detail

### Signal integrity

1. **Copper is assumed smooth** (`lines.rs`, `loss`). The cannonball model [S1] with a foil roughness Rz of 3.2 to
   4.4 µm multiplies copper loss by 1.2 to 1.4 at 2.5 GHz and by 1.4 to 1.7 at 5 GHz. With Rz = 8 µm the factors are 2.0
   and 2.5. The eye of a multi-gigabit pair is therefore optimistic.
2. **Laminate loss is not causal** (`pairs.rs`, `with_loss`). Loss tangent and permittivity are constant over
   frequency. Its step response, an arc tangent, begins before the edge arrives. A constant loss tangent requires a
   permittivity that falls with the logarithm of frequency [S2]: 2.9 % per decade for permittivity 4.4 and tangent 0.02.
3. **Vias are counted, not solved.** They are absent from the eye. A quarter-wave estimate does not close this gap: for a
   stub of 2.54 mm in laminate of permittivity 4 it gives a resonance at 14.8 GHz, while the longest stub measured in
   [S3], nominally 2.5 mm, resonates near 11 GHz. Pads and planes load the barrel and have to be in the model.
4. **Branches are flagged, not solved.** Fly-by and stub topologies have no waveform.
5. **Connectors, cables and packages cannot be described.** There is no Touchstone import.
6. **Drivers were one resistance and one rise time** until step 4.1.
7. **No DDR analysis**: no byte lanes, no fly-by topology, no setup and hold margin.
8. **Crosstalk is same-layer only.** Neighbours on an adjacent layer and coupled vias are not included.

### Power

9. **Supply impedance stopped near 50 MHz.** Resonance between planes is modelled since step 2.
10. **Loop gain of a switching converter** is available only where an averaged model of the regulator exists. A converter
    built from a controller, MOSFETs and a coil has none.
11. **Runtime.** On an A18 a full review of a real board takes 2 to 8 s, of which ngspice takes less than 0.1 s. The
    copper solvers are the bottleneck, not ngspice.

### Heat

12. **No forced airflow** and no effect of an upstream part on a downstream one.
13. **No enclosure.** Air at the board is taken to be ambient air.
14. **No heating over time.** Pulsed loads and time to limit cannot be answered at board level.

### Fields and RF

15. **No full-wave solver.** Launches, bends in thick stackups, connector footprints, split planes above 1 GHz and
    printed antennas have no answer.
16. **No RF analysis**: S-parameters of a circuit, stability, matching, noise figure, compression, intermodulation.

### Models and workflow

17. **Model coverage limits everything else.** On one board of the corpus 33 parts are left out or approximated.
    Plain-text vendor libraries are part of the cause. Probio never enables the compatibility mode of ngspice (`ngbehavior=psa`).
    Tested with small circuits on ngspice 47:

    | Construct | Before step 0 | Compatibility mode |
    |---|---|---|
    | `IF(a & b, …)` | fails | works |
    | `VSWITCH` | fails | works |
    | `LIMIT(8, 0, 6)` | **4, without an error** | 6 |
    | `TABLE` | works | works |
    | Subcircuit of digital `U` parts only | fails | works |
    | Subcircuit with `U` parts and analog parts | fails | fails |

    The `LIMIT` result is a defect: ngspice has a function of the same name with another meaning.
18. **Constraints stop at the report.** Impedance, length and clearance limits found by analysis are not written to KiCad
    net classes and custom rules.

### Safety, tolerance and trust

19. **No creepage or clearance by voltage.** KiCad 10 measures creepage, but only against rules the user writes by hand. Nothing
    derives the voltages between nets or reports a board that has no such rules.
20. **Capacitors lose value only under DC voltage, and only in supply impedance.** Temperature, age, loop gain and
    microphonics are not covered.
21. **Fixes are judged by the check that proposes them.** A width is tested for clearance. No other effect of a fix on the
    rest of the board is examined.
22. **Vendor models are tested for loading and convergence, not for physics.** A hidden path to ground or a passive
    part that creates energy goes unnoticed.
23. **Margins of active parts are checked at nominal values, if at all.** Not checked: start-up of crystals, input range,
    output swing and slew rate, rise time of I²C with the capacitance of its tracks, ringback on clocks.
24. **The transient simulation has no plane, via or cable.** They are solved over frequency and stay outside of ngspice.
25. **Only KiCad boards can be read.** Optional.

### Faults, stress and build

26. **A run that does not converge names a node at best.** `pinpoint_convergence_root_cause` reads the log of ngspice. It does not
    examine the circuit, and says nothing before the run.
27. **Pulsed stress is not tied to the datasheet.** `analyses.rs` heats a part over time with a fixed network per package. The transient impedance
    of the part, its limit for single pulses and thermal instability in linear mode are not covered.
28. **Supplies are examined in the states that a run happens to reach.** Current fed back through a body diode while one rail is off, and
    enables that wait for each other, go unnoticed.
29. **Nothing says whether a net can be probed.** Nets that matter at bring-up can have no reachable copper.
30. **Pads that heat unevenly are not reported.** Small chips with one pad in a plane stand up in reflow.
31. **Supply noise and clock timing are separate results.** The jitter that one causes in the other is not computed.
32. **Bow of the board and strain at the corners of large packages are not computed.**

## 3. Method for each gap

"Read" states how much of the source was read for this plan. Sources marked *index* were only available as an abstract.
They are not to be implemented from until the full text has been read.

### Lines: roughness and causal laminate (gaps 1, 2)

- Roughness [S1]. Factor on the copper loss of each surface, with skin depth δ:

  `K = 1 + 84·(π r² / A) / (1 + δ/r + δ²/(2 r²))`, `r = h / (2(1+√2))`, `A = 36 r²`, `h = Rz / (2√3)`

  The only input is Rz, which foil datasheets state. Reported agreement with measurement is up to 50 GHz, against 15 GHz
  for the older Hammerstad correction. K is a loss factor. The matching inductance has to be added so that
  the line stays causal. K is the real part of a closed analytic function, which supplies it.
- Laminate [S2]. Permittivity from one value and one tangent at a stated frequency:

  `ε(ω) = ε∞ + Δε/(m₂−m₁) · ln((ω₂+jω)/(ω₁+jω)) / ln 10`, with `ω₁ = 10^m₁`, `ω₂ = 10^m₂`

  Limits: a single term. A second term fits measured laminates better [S4] but needs data that no stackup contains.
- KiCad stores permittivity and tangent without a frequency. 1 GHz is assumed and stated, and can be changed.

### Vias (gaps 3, 8)

- Physics-based model [S5 to S8]: the barrel is cut at each plane. Each cut gets a capacitance to the plane through the
  antipad. Each cavity between two planes gets the impedance of a parallel-plate waveguide seen by the barrel. The return
  current passes through that impedance, so stitching vias enter without a special case.
- Capacitance: analytic series for a barrel with pads between plates [S6]. It is quasi-static, and was compared with
  finite elements by its authors.
- Cavity: closed form (Hankel functions) for a plane that is large compared with the distance to the stitching vias, and
  the contour integral method [S7] where the plane edge or a split is close.
- Limits: the abstract of [S5] reports good results up to 40 GHz. The derivation assumes round antipads that do not overlap
  and a plane on both sides of each cavity. Until the full text confirms more, all other cases are stated as "not solved"
  and are candidates for the full-wave solver.

### Channel (gaps 3 to 5)

- Every element (line, via, resistor, capacitor, connector) becomes an N-port over frequency. They are connected
  in the frequency domain. The step response follows by inverse transform, and the existing worst-case eye is computed from it.
  This replaces the erfc and arc tangent steps, and branches need no special treatment.
- Touchstone import, versions 1 and 2, with checks for passivity, reciprocity and causality before use. Non-passive data is
  refused with the first offending frequency.
- The channel is linear, its ends are not. Drivers and receivers are solved in time against the step response of the
  channel. No equivalent circuit is needed for that.
- Vector fitting [S9] turns an N-port into a subcircuit for ngspice, see step 8. PRIMA [S10] reduces large board networks and
  is not required by the steps below.

### Drivers and DDR (gaps 6, 7)

- IBIS to time domain [S11]: pull-up and pull-down currents are scaled by two functions of time, found from the
  voltage waveforms in the file. With waveforms for two loads both functions follow directly. With one load they are assumed
  to be complementary, and the result says so. Typical, minimum and maximum corners are all run.
- IBIS against transistor models on one DDR3 system [S12]: 30.7 against 34.2 mV peak-to-peak variation, 1 minute against 40 hours
  (on different computers).
- DDR3 and DDR4: byte lanes and address groups from net names, length and delay per group including vias and package
  delays, then eye and margin per bit. Controller timing is an input. Without it the margin is not concluded.
- DDR5 and later need equalisation models. IBIS-AMI models are vendor binaries. Running them conflicts with the rule
  that a design file never executes foreign code, so they are excluded.

### Power (gaps 9 to 11)

- One finite element solver on a triangulated plane pair, with large triangles away from detail. In [S13] this variant needed
  1,439 unknowns instead of 250,000 for one structure, and 0.25 instead of 10 s per frequency. Couplings between plane
  pairs, through antipads and splits, follow the multilayer formulation of the same source.
- Reduced basis [S19] for the frequency sweep. It was published for 3D fields. Its use for planes is to be
  confirmed in step 2.
- Boundary integration [S14] solves arbitrary shapes in under 1 s against 15 minutes full-wave, below resonance. It serves
  as the second method for comparison, and replaces the finite elements for the capacitor search if it proves faster.
- Switching converters: the averaged switch [S15, S16]. Active and passive switch become a controlled current source and a
  controlled voltage source. The method applies to any converter with a switch pair and keeps nonlinear behaviour. [S15] covers continuous
  conduction only. [S16] adds discontinuous conduction and current mode with subharmonic oscillation.

### Heat (gaps 12 to 14)

- Heating over time: the existing finite volumes with heat capacity per cell and an implicit step. One factorisation
  serves all steps of equal length. No new physics is needed.
- Enclosure: one air temperature inside, losses through the walls and vents, radiation between board and wall. For the
  sealed chassis in [S17], natural convection inside had only a minor effect against conduction and radiation, so radiation and
  mounting points have to be modelled first.
- Airflow: flat-plate correlation per region, with air heated by the parts upstream. **Open:** no freely available
  measurement with full geometry has been found. This step does not start before one is.
- Computational fluid dynamics is excluded. A board and enclosure export for OpenFOAM is a later option.

### Safety distances (gap 19)

- KiCad 10 finds creepage paths, but only against distances the user writes as custom rules. It does not know voltages.
  Probio does: peak and RMS voltage between nets come from the simulation, or from the user for nets it does not cover.
- Creepage: shortest path over the surface, around slots, cutouts and the board edge and over the edge to the other
  side. A visibility graph over the outline, on the copper that is already read. Clearance: shortest path through air, which
  crosses a slot. Grooves narrower than the width given for the pollution degree are bridged and do not count.
- Required distances: IEC 62368-1 and IEC 60664-1 for creepage and clearance, IPC-2221 for conductor spacing only. They
  depend on working voltage, pollution degree, material group, overvoltage category, altitude and grade of insulation. These are
  inputs with stated defaults. Whether the numbers of the standards may be stored is settled before 7.1 begins. If not,
  the user enters the distance and Probio measures against it.
- The result is written to KiCad as a creepage rule, so its own rule check holds it from then on. It is a design check, not
  a certificate.

### Capacitors as built (gap 20)

- Loss of capacitance under DC voltage exists since before this plan (`capacitors.rs`) and is used for supply impedance only.
  Temperature and age are added, and one value serves supply impedance, loop gain and the transient run.
- Temperature: the limits of the code (X5R, X7R) give a range. The board temperature narrows it where it is known. Age: a loss per
  decade of hours after the last soldering. The three are multiplied, which is an approximation, and tested against curves
  measured under voltage [S23, S24].
- The result is a range from the weakest to the best part. A verdict that differs within it is "marginal".
- Class II capacitors on references, high-impedance inputs and filters of analog signals are reported for microphonics and
  drift. No voltage is claimed, because it depends on mounting and vibration.

### Fixes without side effects (gap 21)

- Every tool that proposes a change gives it to one common function. It applies the change to a copy of the
  board, runs the checks the change can reach, and compares before and after.
- What a change can reach is fixed per kind. Value: operating point, part stress, loop gain, supply impedance. Track width or layer:
  clearance, impedance and crosstalk of the net and its neighbours, voltage drop, temperature. Removed capacitor: supply
  impedance, loop gain, ripple.
- A fix that makes another check fail is not recommended. One that costs margin names the cost beside it. A check that
  could not run is named as well. The full comparison runs when a fix is opened, not for every candidate, to
  stay within the time budget.

### Vendor models that break physics (gap 22)

- Leak to ground: the part is simulated alone with every pin on the same floating voltage, then shifted by 10 and 100 V. A
  part without a ground pin has to draw the same currents, and they have to add up to zero. Otherwise it is
  marked "referred to ground", with the current, and a warning where the circuit uses it on a floating node.
- Energy: a two-terminal part that is passive by its kind is driven with sine waves and steps. Net energy taken
  out over a closed cycle is a fault.
- Many usable models refer to ground on purpose. The test therefore marks and does not refuse. Parts with sources of their own, such as
  batteries, are left out of the energy test.

### Start-up, headroom and bus waveforms (gap 23)

- Crystal: negative resistance from the transconductance of the oscillator, its load capacitors and the shunt capacitance
  of the crystal, against five times its series resistance [S25, S26]. Transconductance and resistance come from datasheets
  and are inputs. Without them the check says what is missing. The load capacitors are checked already.
- Headroom: input common-mode range, output swing, slew rate against the steepest slope, dropout and gate overdrive, over the corners of
  supply, temperature and tolerance. The present checks cover dropout and gate voltage at nominal values. Limits come
  from the model or from fields of the part, never from a guess.
- I²C: rise time from 30 to 70 % is 0.847 times pull-up times bus capacitance, with 1,000 ns allowed in standard and 300 ns
  in fast mode [S27]. Capacitance is that of the solved tracks plus that of the pins.
- Ringback: the waveform at the receiver from the channel of step 3. An edge that crosses back through the band between
  the two input thresholds is reported for clocks and strobes. For data it counts only within the sampling window.

### N-ports in the circuit simulation (gap 24)

- Vector fitting [S9] with common poles, stable by construction, then a passivity test on the eigenvalues of the
  Hamiltonian matrix, and correction of the residues until none is left [S28, S29]. The Loewner method and block-AAA [S42]
  need no first guess of the poles. They are compared with vector fitting on the V3 files in 8.1, and the better one is kept. Neither guarantees
  stable poles, and interpolation suffers from noise in measured data, so stability, symmetry and passivity are enforced after either.
- The result is a plain subcircuit of resistors, capacitors and controlled sources. It carries its error against the data
  and the highest frequency it holds for. It is never handed over if it is not passive or if its error is above the limit.
- Sources: Touchstone files, supply planes and vias. The DC point is kept exact, because it sets the bias of the circuit.

### Faults in the equations (gap 26)

- Three tests, because none finds everything:
  1. *Connection.* Islands without a DC path to ground, by union-find over parts that conduct at DC. This has to be separate: two
     resistors that float together give equations of full structural rank which are singular all the same.
  2. *Voltage loops.* Voltage sources and inductors that close a loop, by a spanning tree. The loop itself is the report. A floating loop
     also passes a purely structural test.
  3. *Structure.* Matching and Dulmage-Mendelsohn decomposition [S30] of the DC equations, for controlled sources and models, where
     the first two do not apply. It gives the smallest block with too few or too many equations.
- The equations come from the deck as it is sent to ngspice, with a record of which symbol and net each line belongs to. Names are looked
  up in that record, never searched for in text, so a comment or title cannot match.
- The tests run before every simulation and explain a failure after it. A circuit that passes them and still stalls is a nonlinear case. There the
  last node and part named by ngspice are given as a hint, not as the cause.
- Cost: linear in the size of the circuit, except for the matching, which is O(E·√V) at worst.

### Pulsed stress of transistors (gap 27)

- Junction temperature over time from the power in the run and a Foster network of 3 to 5 terms, updated step by step. The update is exact
  for power that is linear between two points, and its cost grows with the number of points only.
- The network is fitted to the transient impedance of the datasheet. Without that curve, the fixed network of the package is used and the
  result is marked "assumed". Peak voltage, peak current and the pulsed limit are compared with the values of the part.
- Thermal instability [S31, S32]: `S = V_DS · Z_θ(t) · ∂I_D/∂T`, stable below 1. The slope needs transfer curves at two temperatures, from
  the datasheet or the model. Many vendor models do not follow temperature. Without a slope the check says so and does not pass the part.
- S describes a uniform chip. Hot spots form earlier, so a value near 1 is a warning.

### Rails that feed each other (gap 28)

- A graph of rails with the paths between them: regulators, switches, body and protection diodes, pull-ups between supplies, enables.
- For a given set of rails that are on, what gets supplied through these paths follows from propagation until nothing changes. This is
  monotone for diodes and pull-ups. An inverted enable is not monotone, so its state is set from outside and both states are tested.
- A path that feeds a rail that is off depends on the two rails and the path between them, so pairs are searched, not all 2^R states.
  Enables that wait for each other are cycles in the graph.
- A pair that is found is run in ngspice for its current, and only that decides. A power-up that depends on time stays with the Power-Up tool.

### Access for probes (gap 29)

- Exact distance transform [S33] over the board raster, from exposed copper to the nearest other copper, and to the nearest ground point.
- Heights of parts come from their 3D models or from a field, else they are unknown. A tall part of unknown height is named and not assumed to be low.
- Reported for supplies, clocks, resets and feedback: reachable, reachable on one side, or covered. Tip size and spacing are inputs.
- A net that ends under a package without a pad or via elsewhere is reported even without the raster.

### Creepage over the edge (gap 19)

- 7.1 already covers slots, cutouts and the way over the edge with a visibility graph, whose lengths are exact. A path over the raster (fast marching
  [S34] or the heat method [S35]) is a first-order approximation and can be too long, so it would report too much distance. It is
  used to find candidates where many slots make the graph large. The length that counts is always the exact one.

### Small chips that stand up (gap 30)

- Copper that leaves each pad within a stated radius, thermal reliefs included, compared between both pads of a two-pad chip of 0603 and below.
- No published defect rate for this ratio has been found. [S36] describes thermal balance as one factor among paste, pad shape and placement.
  The result is therefore a remark with the ratio, never a failure.

### Jitter from supply noise (gap 31)

- Supply impedance times the current of the load gives the noise at the pins. A transfer function from supply voltage to delay [S37, S38, S39]
  turns it into jitter, line by line over frequency.
- The transfer function depends on the inside of the chip. A single buffer with known delay sensitivity has a closed form. For other chips the
  sensitivity in ps/mV is an input from the datasheet, and without it there is no answer. An oscillator or PLL needs its own function [S40].
- Distortion of RF stages stays with RF, which is postponed. Its method is noted here: two tones on whole numbers of periods, so
  the spectrum needs no window. It depends on device models that hold for large signals.

### Bow and strain (gap 32)

- Each layer gets stiffness and expansion per cell from its copper share and direction. Averaging alone, without direction, is known to be
  inaccurate [S41]. Laminate theory reduces the stack to one plate. A plate equation with three unknowns per cell gives the bow.
- Material data are the weak point. KiCad stores no stiffness or expansion, laminate softens near its glass transition, and stress from
  pressing is not known. Bow is given as a comparison between layouts and a range over materials, with elastic behaviour assumed.
- Strain at the corners of large packages from the difference in expansion and the distance to the centre. It ranks packages. No lifetime is given,
  since that takes fatigue data of the solder and the temperature cycle.

### Boards from other layout tools (gap 25, optional)

- IPC-2581 first: one documented XML file with stackup, nets, pads and components. ODB++ second, because it is an archive
  with a format of its own. Both are read into the present layout structure, and nothing after it changes.
- They contain no simulatable schematic. Tools that need only copper and nets work: voltage drop, impedance, crosstalk,
  pairs, planes, safety distances. Those that need the circuit say so. Reading only, nothing is written back.

### Full-wave solver (gap 15)

- Scope: a window of the board, typically a via group, launch or connector footprint. The rest of the channel uses the
  models above. The result is an N-port and enters the channel like any other element.
- Mesh: a board is layered. A 2D triangulation extruded through the stackup covers it, so a general tetrahedral
  mesher is not needed at first. fTetWild [S18] is the fallback for solid models of connectors.
- Discretisation: edge elements in the frequency domain, sparse direct solution.
- Frequency sweep: reduced basis [S19]. Its published examples have 105,000 to 270,000 unknowns and reduce to 10 to 20.
  One full solution took 4.6 to 5.6 s, and more than 1,000 frequencies less than 0.5 s after that. Full solutions are
  therefore needed at 10 to 20 frequencies, not at hundreds.
- Budget on a 2015 MacBook Air: 2 GB of memory. The window and mesh are limited to fit. If the error target cannot
  be met within it, the tool reports the error reached. The number of unknowns this allows is to be measured first, in a
  prototype, before the solver is built.
- External check: openEMS (GPL-3.0) and Palace (Apache-2.0) run by hand on the same geometry. Neither is bundled.

### RF (gap 16)

- Small signal first: S-parameters, stability circles, gain and noise figure follow from ngspice AC and noise analysis.
  Matching networks use real parts from the existing value search.
- Large signal later: harmonic balance needs its own device models. ngspice does not expose them in a form that fits.
  This is a separate decision, not part of this plan.

### Digital parts of vendor libraries (gap 17)

ngspice converts gates, flip-flops, latches, `LOGICEXP` and `PINDLY` only if a subcircuit contains nothing else, and ignores
I/O models and `CONSTRAINT` [S22]. Two ways around this were tried on one small mixed part (comparator, NAND gate, output
stage) with ngspice 47:

| | A: gates moved to their own subcircuit, converted by ngspice | B: own translation |
|---|---|---|
| Runs | yes | yes |
| Falling delay, 20 ns gate and RC output | 28 ns, 27 expected | 32 ns, 30 expected |
| Part supplied with 3.3 V, circuit parameter `vcc` = 5 | **output 4.95 V** | levels follow the supply pin |

A takes one logic level for the whole circuit and is wrong without an error on a board with 5 V and 3.3 V logic. **B is
used.** A remains as a reference for purely digital parts.

1. Gates, flip-flops and latches map to the event-driven models of ngspice, with their delays.
2. Where a digital pin meets an analog node, an input threshold and an output with resistance are added. Both refer to the
   supply pins of the part and take their values from the I/O model of the library. Connections between digital pins
   stay digital.
3. `LOGICEXP` and `PINDLY` are broken down into gates and delays. Conditional delays are the hardest part.
4. `CONSTRAINT` becomes a report of setup, hold and pulse width violations.
5. RAM, ROM, PLA and stimulus parts are refused by name until the corpus shows a need.

Limits: typical delays only at first, and the result says so. Unknown states and power-up states can differ from the simulator that the
library was written for. No results of that simulator are available for comparison yet.

### Models and constraints (gaps 17, 18)

- Vendor libraries: the dialect of each library is detected. The compatibility mode is a setting of the whole simulator and
  changes how `.lib` is read, which breaks HSPICE libraries [S22]. A design that mixes dialects therefore needs its vendor
  libraries translated before the run, so translation is the main path and the mode is the reference for testing it.
- Digital `U` parts: own translation, described below.
- An untranslatable line stops the import and is named. A part is never simulated with a line left out.
- Encrypted libraries are recognised and refused with a clear message.
- Behavioural models from datasheet values the user confirms, extending the present regulators: op-amps, MOSFETs, gate drivers,
  transceivers, controllers. Every generated model states its source and what it leaves out.
- Limits are written to KiCad as net class widths, clearances and custom rules, through the existing preview and backup.

## 4. Steps

Each step is merged in parts, each with its tests. A step begins when the one it needs has passed.

### Step 0: vendor libraries

| Part | Code | Done when |
|---|---|---|
| 0.1 Fix `LIMIT` and look for other functions with the same name and another meaning | `vendor/expr.rs` | each function of the reference manual has a test with a known value |
| 0.2 Corpus: a few dozen public plain-text vendor models; count what loads and converges | test tool, models not stored in the repository | rate before and after is recorded |
| 0.3 Dialect detection and translation | `probio-sim/src/vendor` (`mod.rs`, `dialect.rs`, `expr.rs`, `laplace.rs`) | same results as the compatibility mode on the corpus |
| 0.4a Gates, flip-flops, latches and their analog boundary | `probio-sim/src/vendor/digital.rs` | truth tables; delays; 5 V and 3.3 V parts in one circuit; same result as ngspice on purely digital parts; latch and oscillator tests |
| 0.4b Count of digital types used by the corpus | as 0.2 | decides the order of 0.4c |
| 0.4c `LOGICEXP`, `PINDLY`, `CONSTRAINT` | as 0.4a | logic and delays of datasheets; each violation is reported |
| 0.5 Import: drop a file, match pins to the symbol, self-test, clear refusal | `vendor/check.rs`, `library_import.js`, `probio library` | a wrong pin order is noticed |

Result of 0.1 to 0.4, on 2,407 plain-text parts of the public KiCad-Spice-Library with ngspice 47:

| | Loads and solves | Refused with a reason | Fails in ngspice |
|---|---|---|---|
| ngspice alone, as before | 1,589 (66 %) | – | 818 |
| ngspice in its compatibility mode | 1,796 (75 %) | – | 611 |
| Translation | 2,163 (90 %) | 208 | 36 |

- Operating points of 1,717 analog parts were compared with the compatibility mode. 21 differed by more than 2 mV. Those
  examined are bistable circuits, or parts that this mode reads wrongly. Not every one was traced to its cause.
- Outputs of 1,400 digital parts over random input steps were compared with the conversion of ngspice. 880 agree and 5
  differ, all at states without a defined value. 418 have outputs that let go, which ngspice does not model. 90 are refused,
  most of them emitter coupled logic. 2 bus transceivers (74LS716, 74AS758) find no operating point.
- An included library is read and checked by Probio and never opened by ngspice. Before, a `.control` block in it could run
  commands of the operating system.
- Import pairs pins by name or function and leaves the others to the user. Each model is solved alone before it is used.
- Open: `CONSTRAINT` is ignored, so setup, hold and pulse width violations are not reported.

### Step 1: Engine and accurate lines

| Part | Code | Done when |
|---|---|---|
| 1.1 Profile of a full review: which solver takes the time | – | recorded in PERFORMANCE.md |
| 1.2 Blocks with ports: S, Y, Z, connection, passivity, step response | new `probio-field/src/ports.rs` | closed forms of a line, reciprocity, energy |
| 1.3 Causal laminate, roughness | `lines.rs`, `impedance.rs` | V1, V2 |
| 1.4 Eye from the engine, branches included | `pairs.rs`, `route.rs` | present eye tests, V3 |

Result of step 1:

- The review of a USB hub took 51 s, nearly all of it for the same cross-sections solved again and again. It takes 8.5 s now. On
  boards with many layers the planes take most of the time, so step 2 comes next as planned.
- V1: loss 1 to 7 % below the measurement from 5 to 40 GHz, permittivity 1.6 % above. V2: within 3 %. V3: both branch resonances
  within 4 %, their peaks within 0.7 dB. The meanders and the filter have not been compared yet.
- The factor of [S1] is the real part of a closed analytic function, so no numerical Hilbert transform is needed.
- The eye comes from the engine. It agrees with the former solver within 0.025 on 18 pairs of three open boards.

### Step 2: Planes (needs 1)

| Part | Code | Done when |
|---|---|---|
| 2.1 Triangulation of planes with holes and splits | new `probio-field/src/mesh.rs` | every board of the corpus |
| 2.2 Plane solver with frequency sweep | new `probio-field/src/planes.rs` | V6, rectangular planes with known resonance |
| 2.3 Supply impedance above 50 MHz, faster capacitor search | `supply.rs` | agrees with the present solver below 50 MHz |

Result of step 2:

- V6: published resonances of rectangular planes within 0.03 %. A measured pair of cavities with an opening between them has both resonances
  4 % low, by the same factor, which is the unknown laminate. Levels agree within 2 dB.
- 2.1 was not built. A grid with cells that are partly copper needs no triangulation, uses the same raster as the other
  tools and has no geometry that can fail.
- The cavities do not replace the full solution of the copper. Under ball grid arrays they give 25 to 30 % too little inductance, because their
  grid does not see the clearance holes. They extend the full solution above 50 MHz and agree with it below.
- The search for spare capacitors took 29 s on a supply with many of them and takes 0.04 s. It solves once and corrects for each one left out.
  The review of that board went from 89 s to 25 s.
- The limit of twelve capacitors within 35 mm stays. More of them would lengthen the full solution, which takes most of the time.

### Step 3: The whole path (needs 2)

| Part | Code | Done when |
|---|---|---|
| 3.1 Vias with stitching, stub resonance, fixes "back-drill" and "change layer" | new `probio-field/src/vias.rs` | V4 |
| 3.2 Touchstone import for connectors and cables | new `probio-kicad/src/touchstone.rs` | V3 files; damaged files are refused |
| 3.3 Coupling between adjacent layers | `coupled.rs`, `crosstalk.rs` | reciprocity, second solver |
| 3.4 One **Signals** view in place of Track Impedance, Crosstalk and Differential Pairs: a net, its path element by element, its verdict | UI | nothing the three tools show is lost |

Result of step 3.1:

- V4: five of six stub resonances within 5 %. The longest is 17 % high and misses the limit of 10 %. It is the only one that is not
  drilled, and the size of its last pad is not published.
- One solution of a round body took the place of separate closed forms for barrel, pads and cavity.
- Vias are in the eye of every pair, with "back-drill" as a fix where it opens the eye. The nearer layer is named, but
  not tried, because the tracks there would have to move.

Result of step 3.2:

- The reader is in `probio-field`, next to the matrices it needs. A project names the file as `cable_file` of a net.
- V3: the filter's transmission is read. Its reflection file is read too, with up to 8 % more power out than in, which is within the
  tolerance for noise.

Result of step 3.3:

- Tracks on two layers without a plane between are solved in one cross-section. A second solver agrees within 1 %, and trading the two gives the
  same answer within 2 %. Six open boards give the same worst net as before.
- Vias side by side and tracks that cross stay out, and the result says so.

Result of step 3.4:

- Signals shows a net from pad to pad and evaluates its impedance, its crosstalk and its eye for the same net. The three tools are its
  tabs, with everything they had. Search and other tools still lead to each by its name.
- The path is also in `probio impedance` and in `analyze_impedance`.

### Step 4: Chips and memory (needs 3)

| Part | Code | Done when |
|---|---|---|
| 4.1 IBIS drivers and receivers | new `ibis.rs`, from `analyses.rs` | waveforms in the file are reproduced on their test loads |
| 4.2 DDR3 and DDR4, as a group in Signals | new `copper/memory.rs` | V5; until then "not validated" |

Result of step 4.1:

- Recorded edges of 207 corners in files of three makers are reproduced with a median error of 0.22 %, 90 % of them within 1.3 %. One
  corner is 20 % off, because its recording starts in the middle of an edge.
- Nonlinear ends on the tracks of the board agree with ngspice within 3 % of the supply on a ringing line.
- Waveform is a tab of Signals, `probio waveform`, and an option of `analyze_impedance`. Without a file, or without the setting of the
  pin, it gives no verdict.
- Not covered: pairs, ground bounce, and outputs that switch together.

Result of step 4.2:

- Lanes, delays and margins are a tab of Signals, `probio memory`, and an option of `analyze_impedance`. Tried on open boards
  with DDR3 (18 data nets in about 1 s on an Apple A18 Pro), LPDDR4 and DDR5 (130 nets, delays only, about 3 s).
- The DDR5 board showed that nets over hierarchical buses were split. They are joined now, and the nets of 98 projects agree with
  the netlist of KiCad.
- Single lines are solved in closed form, and vias that differ only where they have no field are solved once. That halved the time.
- V5 is still open: no verdict until there is a measured board.

### Step 5: Power design (independent)

| Part | Code | Done when |
|---|---|---|
| 5.1 Averaged switching converters in loop gain | `regulators.rs`, `small_signal.rs` | V7, agreement with a switched simulation |
| 5.2 Board temperature over time, time to limit | `heat.rs`, `cooling.rs` | closed forms, steady state reached |

Result of step 5.1:

- Phase margins of eight boards measured by Texas Instruments are met within 12°, one of them within 18°. The goal for V7, 2 dB
  and 10°, is met at the crossover for the voltage-mode board of [S21], and by seven of the ranges for the others.
- Against the same converter switched in time the averaged one is within 0.7 dB and 4°.
- The unknown is the slope compensation, which makers do not publish. The answer is given as a range.
- In Loop Gain, `probio loop`, and `run_simulation` with `analysis: loop`.
- A pin that draws no current gave a wrong loop gain in the existing method. That is corrected.

Result of step 5.2:

- Closed forms are met: an evenly heated board, a strip heated at its end, trains of pulses, and the settled board.
- Against ROHM's published curves of a TO-252 on six boards it is at most 4 % low. Pulses of a few seconds are reported up to
  9 °C/W too warm, because a part is taken to warm inside at once.
- Boards of 8 to 12 layers take 1.0 to 1.4 s on the development machine. The budget machine is not measured.
- In Board Temperature, `probio heat --pulse --period`, and `analyze_heat`.

### Step 6: 3D window (needs 3)

| Part | Code | Done when |
|---|---|---|
| 6.1 Prototype: unknowns, time and memory on the budget machine | separate branch | go or no-go, recorded here |
| 6.2 Solver for one via group, launch or connector; "Solve in 3D" in Signals | new crate `probio-wave` | cavity and waveguide, V3, V4, openEMS |

**Result of step 6.1: go.**

- A window around one via or a pair of vias has 80,000 to 170,000 unknowns on real boards of 6 and 8 layers. The factor takes 0.2 to 0.4 GB in single precision. Every frequency follows from one factorisation.
- 4 to 10 s for each window on the development machine (Apple A18 Pro). The budget machine is not measured. From the operation count it is expected to take about four times as long.
- Finer meshes over 6 mm need 3 to 11 GB. The solver counts the memory before it starts, takes a smaller window or a coarser mesh, and otherwise says why there is no result.

**Result of step 6.2**

- Stub resonance measured in [S3]: within 2 to 9 % for stubs of 0.45 to 1.85 mm, always high for the longer ones. At 2.41 mm it is 22 % high; that stub ends in a pad whose size is not published.
- A pair on a constructed board, against the round vias of step 3, which use another method: 0.926 and 0.932 of the wave go through at 5 GHz, and the notch is at 17.5 and 18 GHz.
- This comparison uncovered a fault in the path of step 3: a track across the opening of its own via counted as one without a plane. It is corrected, so eyes and impedance next to vias changed.
- In Signals (Pairs and Waveform), `probio pairs --3d`, `probio waveform --3d`, `analyze_pairs` and `analyze_impedance`.
- Open: openEMS and Palace were not run. Pads of connectors are not solved as windows yet. Copper of other signals in a window is left out.

### Alongside

| Part | Code | Done when |
|---|---|---|
| Limits written to KiCad net classes and rules | `pcb_and_config.rs`, `project_patch.rs` | round trip, KiCad's own rule check |
| More behavioural models | `parts/` | each against its datasheet curves |
| Review of the largest corpus board in 10 s on a 2015 MacBook Air | all of `copper` | operation count in CI |

### Step 7: Whole-board checks (after 6; 7.2 needs 5.1 for loop gain)

No new tools are added. Each part extends a view, command and MCP tool that exist.

| Part | Code | Where it shows | Done when |
|---|---|---|---|
| 7.1 Creepage and clearance around slots, cutouts and edges, by voltage between nets | new `copper/distances.rs` | Design Review, board view, KiCad rule | paths around slots with exact lengths; KiCad's own creepage check gives the same length |
| 7.2 Capacitors under voltage, temperature and age, in supply impedance, loop gain and transient; class II on sensitive nodes | `capacitors.rs`, `supply.rs`, `small_signal.rs` | Supply Impedance, Loop Gain, Checks | measured curves within the stated range (V9) |
| 7.3 Side effects of proposed fixes | new `checks/effects.rs` | beside every fix, fix list | for each kind of change, one constructed board where the fix breaks something else, and one where it does not |
| 7.4 Leaks to ground and energy from passive parts | `vendor/check.rs` | import and self-test | constructed faulty models are found; rate on the corpus of 0.2 is recorded, with false reports examined |
| 7.5 Crystal start-up margin | `checks/parts.rs` | Checks | worked examples of [S25]; transient start-up in ngspice |
| 7.6 Headroom over corners | `checks/power.rs`, new `checks/headroom.rs` | Checks, Component Stress | circuits just inside and just outside of each limit |
| 7.7 I²C rise time and ringback on clocks | `checks/signals.rs`, `channel.rs` | Signals, Checks | closed form of the RC rise; ringback of a mismatched line against its lattice diagram |

7.3 comes first, because every later part proposes fixes.

**Result of 7.3**

- Six kinds of change have a constructed case that breaks or costs something elsewhere, with one beside it that does not. A fix made for an older state of the board is refused.
- Checked again: clearance, track width, temperature and voltage drop, return path, impedance, crosstalk, supply impedance, switching loops, rise time, loop gain, and all findings and limits after a change of value. Impedance and crosstalk cover the four nearest nets; others are named as not checked.
- 0.1 to 9 s for a whole command on open boards on the development machine, the fix itself included. The budget machine is not measured.
- Open: losses of a switch whose edges are slowed. They are named as not checked.

**Result of 7.1**

- KiCad 10.0.6 gives the same creepage within 0.0002 mm on 24 random boards with up to four slots and round cut-outs, on seven constructed ones, and on eight real boards with isolation.
- KiCad does not measure over an edge to the other side. That way is checked against closed forms, and through a round hole against every pair of places on its rim, within 0.2 %.
- No numbers of a standard are stored. The user enters creepage and clearance, across isolation and within a circuit. Without them there is no verdict.
- Voltages come from the last run, from the names of supplies, or from the user. Isolated circuits follow from transformers, optocouplers, relays and isolated converters, and any part can be marked as one that isolates.
- 1 to 14 ms on real boards with isolation, up to 0.4 s on the largest open board, on the development machine.
- In Design Review, on the board, `probio review --layout`, `review_design`. `--write-rules` and a button in Design Review write KiCad rules, which KiCad reads back.
- Open: distances inside of the board between layers, and over the body of a part.

**Result of 7.2**

- Reading [S23] changed the model. Under voltage, X7R parts lose up to 30 % within 1000 hours on top of the loss at once, not a few percent.
- V9: all eight curves of four makers end inside the range. The range of the loop gain now holds all eight measured crossovers instead of seven.
- One range serves supply impedance and loop gain. Runs with the board's copper use its middle at supplies.
- A supply that only good capacitors hold is marginal, and counts as a risk.
- Differs from the plan: the board temperature does not narrow the range, because a code such as X7R promises nothing between its limits.
- Ceramics of class II at references and analog inputs are a note in the checks.

### Step 8: N-ports in ngspice (needs 2 and 3)

| Part | Code | Done when |
|---|---|---|
| 8.1 Rational fit with stable poles | new `probio-field/src/rational.rs` | known rational functions recovered; V3 files within the stated error |
| 8.2 Passivity test and correction | same | constructed violations are found and removed; no energy gained with random passive ends |
| 8.3 Subcircuit for ngspice, from Touchstone files, planes and vias | `deck.rs` | AC run gives the N-port back; transient agrees with the channel of 1.2; DC exact |

### Step 9: Faults, stress and build (9.2 after 0; 9.6 needs 2; the rest is independent)

No new tools here either. Times are targets on a 2015 MacBook Air, to be measured and recorded with each part.

| Part | Code | Where it shows | Target | Done when |
|---|---|---|---|---|
| 9.1 Floating nets, voltage loops and singular blocks before the run, faults mapped to symbols after it | new `checks/structure.rs`, in place of `pinpoint_convergence_root_cause` | Checks, Console, any failed run | 1 ms | floating island, voltage loop, bad controlled source and stalling circuit each name the exact part or net; names in comments and titles never match |
| 9.2 Pulsed stress and linear-mode stability | `analyses.rs`, `checks/power.rs` | Component Stress | 2 ms for 100,000 points | closed form of a power step within 10⁻⁶; a hot-swap circuit that passes at DC and fails here |
| 9.3 Rails that feed each other, enables that wait for each other | new `checks/rails.rs`, `power_up.rs` | Checks, Power-Up | 1 ms before ngspice | boards with two and three rails, with a diode missing and an enable inverted, name path and rails; the repaired ones pass |
| 9.4 Access for probes | new `copper/access.rs` | Design Review, board view | 5 ms | distances equal to brute force on random rasters; reachable and covered nets on constructed boards |
| 9.5 Uneven pads of small chips; raster search for creepage as part of 7.1 | `copper/distances.rs`, `heat.rs` | Design Review | 20 ms | a 0402 with one pad in a plane is named, the same with reliefs is not; the way over the edge equals thickness plus both setbacks |
| 9.6 Jitter from supply noise | `copper/supply.rs`, `waveform.rs` | Supply Impedance, Signals | 1 ms | within 15 % of a buffer in ngspice with noise on its supply |
| 9.7 Bow of the board, strain at package corners | new `copper/bow.rs` | Board Temperature | 0.5 s | symmetric stackup gives none; two-layer strip within 5 % of Timoshenko's formula; "not validated" until compared with a measured board (V10) |

Order within the step: 9.1, 9.3, 9.2, 9.5, 9.4, 9.6, 9.7. The first three find faults that stop a board from working and depend on nothing else.

### Step 10, optional: boards from other layout tools

| Part | Code | Done when |
|---|---|---|
| 10.1 IPC-2581 | new `probio-kicad/src/ipc2581.rs` | a KiCad board exported by KiCad and read back gives the same copper, nets and results |
| 10.2 ODB++ | new module | as 10.1, and public samples |

Order: 0 to 9, and 10 if there is demand. Step 5 can move forward at any time, and so can 7.1, 7.3 to 7.6 and 9.1 to 9.5. The command line and the MCP server get each result together
with the UI.

Postponed until these are done: enclosure and airflow, small-signal RF, network reduction. Their
methods stay in section 3.

## 5. Validation

Steps 1 to 3 are checked as they are finished, because every later signal result is built on them and most of their data is at
hand. The rest is validated together at the end. Results are added to BOARD_PHYSICS.md. Curves are read from figures where no
data file exists. The reading error is recorded with each curve and added to the tolerance. Only numbers read from a
figure and their source are stored in this repository, never the figure or the paper.

| # | Quantity | Source | Geometry | Kind | Tolerance |
|---|---|---|---|---|---|
| V1 | Insertion loss and effective permittivity of a 152 mm stripline to 50 GHz | [S1], figures 10, 11 | complete: widths, heights, material, Rz | curve | 10 % to 30 GHz |
| V2 | Permittivity and tangent of FR-4 from 10 Hz to 10 GHz | [S2], table 1, figure 5 | not needed | table | 2 % |
| V3 | Reflection of lines with a short and a long branch; filter with reflection and transmission, to 6 GHz | [S20] | KiCad, Gerber, stackup | data files | resonance 5 %, magnitude 2 dB |
| V4 | Stub resonance of a via for 7 stub lengths, 4 antipads, 10 to 40 GHz | [S3], figures 13, 17, 29 | stackup in figure 4 | curve | 10 % |
| V5 | DDR3 waveform and margin | [S12] | incomplete | comparison only | open |
| V6 | Plane impedance with resonance and splits | [S13], chapters 2 to 4 | in text | curve | resonance 5 % |
| V7 | Loop gain of a buck converter | [S21] | values to be extracted | curve | 2 dB, 10° |
| V8 | Temperatures in a sealed chassis | [S17] | complete, 2D | numerical | 15 % |
| V9 | Capacitance of X7R parts over 1,000 hours under DC voltage | [S23] | case size and rating given | curve | inside the stated range |
| V10 | Bow of a printed board over a reflow cycle | not found yet. [S41] is a starting point | open | curve | open |

Known problems with this data:

- V3: the four `vna.csv` files hold one port only. Both meander files show a reflection above 1 (up to 1.10) from
  2.2 and 2.7 GHz upward, which a passive board cannot produce. They are not used above those frequencies. The filter violates
  power balance at 99 of its 1,001 points, with the largest error near 6 GHz, and those points are excluded.
- V4: the text gives nominal stub lengths. Actual lengths are in figure 29. Figures are of low resolution.
- V5: no public DDR measurement with full geometry has been found. Part 4.2 stays "not validated" until there is one.
- V8 is another simulation, not a measurement.

## 6. Not planned

- IC and package design, IBIS-AMI, DDR5 and faster, PCI Express beyond 5 Gbit/s, compliance reports.
- An autorouter or a second layout editor. KiCad is the editor.
- Computational fluid dynamics.
- Encrypted vendor models.
- Library, lifecycle and team data management.

What a commercial suite still offers after all steps: whole-board and package 3D on clusters, very fast links with vendor equaliser models,
airflow, RF power design, a large vendor model library, live constraints while routing, team design, and decades of comparison
with measurements. The target is converters, microcontroller boards, links up to about 5 Gbit/s and DDR3 and DDR4.

Scope changed by this plan: DDR3, DDR4 and a local full-wave solver were excluded before and are now included.

## 7. Risks

| Risk | Consequence | Response |
|---|---|---|
| Laminate and foil data missing from KiCad files | Loss off by a factor of 2 in copper | Give a range over typical foils, not one value |
| Via formula used outside its limits | Wrong eye | Detect the listed cases and state "not solved" |
| A construct is translated wrongly | Wrong result without an error | Compare with the compatibility mode, known values per function, refuse unknown lines |
| Digital feedback or power-up state differs from the original simulator | Wrong start or oscillation | Own tests for latches and oscillators; state the assumed start |
| Large switching models are slow or do not converge | Part unusable | Measure in 0.2, offer the averaged model of 5.1 |
| Full-wave solver exceeds the memory of a 2015 MacBook Air | Step 6 not usable there | 6.1 decides before the solver is written |
| Too few models | Results cover part of the board only | Step 0 first, further models alongside; coverage is always shown |
| Distances of safety standards may not be reproduced | 7.1 has no limits of its own | The user enters the distance; Probio measures and writes the rule |
| Checking side effects takes too long | Fixes appear late | Only checks the change can reach, only for the fix that is opened |
| Correct vendor models are reported as faulty | Reports are ignored | Mark, never refuse; false reports counted on the corpus |
| A corrected N-port moves away from its data | Wrong waveform | Error is shown with the part and limited |
| Data of a part are missing (thermal curve, temperature slope, sensitivity to supply noise) | 9.2 and 9.6 have no answer for most parts | Ask for the value, name the page of the datasheet that has it, never pass a part without it |
| Stiffness and expansion of the laminate are unknown | Bow is wrong by an unknown factor | Range over materials, comparison of layouts, no verdict |
| Validation fails after implementation | Tool stays "not validated" | It gives no verdict until corrected |

## Sources

| # | Source | Read |
|---|---|---|
| S1 | L. Simonovich, [*Practical method for modeling conductor surface roughness using the cannonball stack principle*](https://www.polarinstruments.com/support/si/AP8203.pdf), white paper, 2015 | full |
| S2 | A. Djordjević, D. Tošić, [*Causality of circuit and electromagnetic-field models*](https://mtt.etf.bg.ac.rs/Mikrotalasna.Tehnika/Clanci/CAUSAL_ECCSC%202010.pdf), 2010. Original: Djordjević et al., IEEE Trans. EMC 43 (4), 2001, [doi](https://doi.org/10.1109/15.974647) | laminate section; original: index |
| S3 | A. Ippich, [*Influence of via stub length and antipad size on the insertion loss profile*](https://www.electronics.org/system/files/technical_resource/E2%26S18_02.pdf) | full |
| S4 | S. Yong et al., *Dielectric loss tangent extraction using modal measurements*, IEEE Trans. EMC 62 (4), 2020, [NSF copy](https://par.nsf.gov/servlets/purl/10213243) | in part |
| S5 | R. Rimolo-Donadio et al., *Physics-based via and trace models for efficient link simulation on multilayer structures up to 40 GHz*, IEEE Trans. MTT 57 (8), 2009, [doi](https://doi.org/10.1109/TMTT.2009.2025470). Thesis: [doi](https://doi.org/10.15480/882.997) | index |
| S6 | M. Friedrich, M. Leone, C. Bednarz, *Exact analytical solution for the via-plate capacitance in multiple-layer structures*, IEEE Trans. EMC 54 (5), 2012 | authors' poster |
| S7 | M. Stumpf, [*Modeling of electromagnetic fields in parallel-plane structures: a unified contour-integral approach*](https://www.radioeng.cz/fulltexts/2017/17_01_0001_0009.pdf), Radioengineering 26 (1), 2017 | first sections |
| S8 | Y. Zhang, J. Fan et al., *Analytical evaluation of via-plate capacitance for multilayer printed circuit boards and packages*, IEEE Trans. MTT, 2008, [doi](https://doi.org/10.1109/TMTT.2008.2002237) | index |
| S9 | T. Bradde, [*Fast data-driven algorithms for parameterized macromodeling of multiport systems*](https://webthesis.biblio.polito.it/7592/1/tesi.pdf), thesis, Politecnico di Torino, 2018, chapter 2. Original: B. Gustavsen, A. Semlyen, IEEE Trans. Power Delivery 14 (3), 1999, [doi](https://doi.org/10.1109/61.772353) | algorithm; original: index |
| S10 | A. Odabasioglu, M. Celik, L. Pileggi, [*PRIMA*](https://labs.ece.uw.edu/ssrl/workspace/mor/public/biblio/prima.pdf), IEEE Trans. CAD 17 (8), 1998 | introduction |
| S11 | P. Tehrani, Y. Chen, J. Fang, [*Extraction of transient behavioral model of digital I/O buffers from IBIS*](https://www.ibis.org/email_archive/att-1731/ectc96ibis.pdf), ECTC 1996 | derivation |
| S12 | Y. Bi, P. Wang, S. Zhu, [*DDR3 system timing budget analysis by SI&PI co-simulation*](https://www.ibis.org/summits/nov11a/yi.pdf), Asian IBIS Summit 2011 | full (slides) |
| S13 | K. Bharath, *Signal and power integrity co-simulation using the multi-layer finite difference method*, thesis, Georgia Institute of Technology, 2009 | complexity and results |
| S14 | L. Zhang et al., [*Efficient DC and AC impedance calculation for arbitrary-shape and multilayer PDN using boundary integration*](https://par.nsf.gov/servlets/purl/10392675), IEEE Trans. SIPI 1, 2022 | method and results, in part |
| S15 | E. van Dijk et al., [*PWM-switch modeling of DC-DC converters*](https://repository.tudelft.nl/file/File_e7c81076-09c4-4ca3-8efb-ba30e9861575), IEEE Trans. Power Electronics 10 (6), 1995 | model derivation |
| S16 | C. Basso, [*The PWM switch concept included in mode transitioning SPICE models*](https://www.onsemi.com/site/pdf/pcim_basso.pdf) | full (summary paper) |
| S17 | T. Smith, C. Beckermann, S. Weber, [*Combined conduction, natural convection and radiation heat transfer in an electronic chassis*](https://beckermann.lab.uiowa.edu/sites/beckermann.lab.uiowa.edu/files/2023-10/JEP1991.pdf), J. Electronic Packaging, 1991 | abstract and setup |
| S18 | Y. Hu et al., [*Fast tetrahedral meshing in the wild*](https://arxiv.org/abs/1908.03581), 2020 | abstract |
| S19 | V. de la Rubia et al., [*Fast a posteriori state error estimation for reliable frequency sweeping in microwave circuits via the reduced-basis method*](https://arxiv.org/abs/2110.05925), 2021 | introduction and results |
| S20 | Antmicro, [Signal Integrity Test Board](https://github.com/antmicro/signal-integrity-test-board) and measurements in [gerber2ems](https://github.com/antmicro/gerber2ems), Apache-2.0 | data checked |
| S21 | Rohde & Schwarz and Würth Elektronik, [*Loop compensation: buck converter design and measurements*](https://scdn.rohde-schwarz.com/ur/pws/dl_downloads/dl_common_library/dl_brochures_and_datasheets/pdf_1/Oscilloscope_Days_2024_Part_1b_Loop_compensation__Buck_converter_design_and_measurements.pdf), 2024 | in part (slides) |
| S22 | [ngspice manual, version 46](https://ngspice.sourceforge.io/docs/ngspice-46-manual.pdf), chapters 10 and 12, and its page on compatibility modes | the sections named |
| S23 | Vishay, [*Time dependent capacitance drift of X7R MLCCs under exposure to a constant DC bias voltage*](https://www.vishay.com/docs/45263/timedepcapdrix7rmlccexptoconstdcbiasvolt.pdf) | read |
| S24 | Würth Elektronik, [support note SN011](https://www.we-online.com/components/media/o189880v410%20SN011c%20EN.pdf), ageing of ceramic capacitors | read |
| S25 | STMicroelectronics, [AN2867, *Oscillator design guide*](https://www.st.com/resource/en/application_note/an2867-oscillator-design-guide-for-stm8afals-and-stm32-microcontrollers-stmicroelectronics.pdf) | index |
| S26 | Texas Instruments, [SLLA549](https://www.ti.com/document-viewer/lit/html/SLLA549/GUID-3E3A6E39-FF15-46D5-BF15-6534AF5B6314), crystal margin of the TCAN455x | index |
| S27 | NXP, [UM10204, *I²C-bus specification and user manual*](https://www.nxp.com/docs/en/user-guide/UM10204.pdf) | index |
| S28 | S. Grivet-Talocia, A. Ubolli, [passivity enforcement for large macromodels](https://iris.polito.it/bitstream/11583/1830869/2/jnl-2006-TADVP-LargePassivity-ieeexplore.pdf), IEEE Trans. Advanced Packaging, 2006 | index |
| S29 | S. Grivet-Talocia, A. Ubolli, [comparison of passivity enforcement schemes](https://iris.polito.it/retrieve/handle/11583/1861486/50514/jnl-2008-tadvp-PassivityMethods-ieeexplore.pdf), IEEE Trans. Advanced Packaging, 2008 | index |
| S30 | A. Pothen, C.-J. Fan, [*Computing the block triangular form of a sparse matrix*](https://www.cs.purdue.edu/homes/apothen/Papers/BTF.pdf), ACM Trans. Mathematical Software 16 (4), 1990 | index |
| S31 | A. Consoli et al., *Thermal instability of low voltage power-MOSFETs*, IEEE Trans. Power Electronics 15 (3), 2000, [doi](https://doi.org/10.1109/63.844518) | index |
| S32 | P. Spirito et al., *Analytical model for thermal instability of low voltage power MOS and S.O.A. in pulse operation*, ISPSD 2002, pp. 269–272. Free alternative: onsemi, [AND8199](https://www.onsemi.com/pub/Collateral/AND8199-D.PDF) | citation only; index |
| S33 | P. Felzenszwalb, D. Huttenlocher, [*Distance transforms of sampled functions*](https://cs.brown.edu/people/pfelzens/papers/dt.pdf), Theory of Computing 8, 2012 | index |
| S34 | J. Sethian, *A fast marching level set method for monotonically advancing fronts*, PNAS 93, 1996 | citation only |
| S35 | K. Crane, C. Weischedel, M. Wardetzky, [*Geodesics in heat*](https://www.cs.cmu.edu/~kmcrane/Projects/HeatMethod/paperTOG.pdf), ACM Trans. Graphics 32, 2013 | index |
| S36 | IPC technical paper, [assembly of 0201 parts, 58,320 resistors](https://www.electronics.org/system/files/technical_resource/E9%26S07_02.pdf) | index |
| S37 | C. Hwang et al., [*Analytical transfer functions relating power and ground voltage fluctuations to jitter at a single-ended full-swing buffer*](https://scholarsmine.mst.edu/ele_comeng_facwork/2347), IEEE Trans. CPMT 3 (1), 2013 | index |
| S38 | Kim et al., [*Precise analytical model of power supply induced jitter transfer function at inverter chains*](https://scholarsmine.mst.edu/ele_comeng_facwork/2365), IEEE Trans. EMC 60 (5), 2018 | index |
| S39 | J. Tripathi, V. Sharma, H. Shrimali, *A review on power supply induced jitter*, IEEE Trans. CPMT 9 (3), 2019 | index |
| S40 | A. Hajimiri, T. Lee, *A general theory of phase noise in electrical oscillators*, IEEE J. Solid-State Circuits 33 (2), 1998 | citation only |
| S41 | L. McCaslin, [*Methodology for predicting microelectronic substrate warpage incorporating copper trace pattern characteristics*](https://repository.gatech.edu/entities/publication/527c39eb-e4c1-4f1e-84d5-3ed8ab337960), thesis, Georgia Institute of Technology | index |
| S42 | I. Gosea, S. Güttel, [*Algorithms for the rational approximation of matrix-valued functions*](https://arxiv.org/abs/2003.06410), SIAM J. Scientific Computing, 2021 | index |

Two sources proposed for step 9 and for 8.1 were searched for and not found: a paper by Kim et al. on warpage in IEEE Trans. CPMT, 2016, and one on
reciprocal Loewner models in IEEE Trans. MTT, 2023. Nothing here relies on them.

Full texts still to be obtained before their step begins: S25 to S42, IEC 62368-1 and IEC 60664-1 (7.1),
S5 and S8 (3.1), a measured DDR source (4.2), a measured airflow
source (airflow), the original of S9 (vector fitting).
