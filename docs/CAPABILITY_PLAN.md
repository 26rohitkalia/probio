# Capability plan: board design analysis without Cadence

Goal: a KiCad user can design a board from schematic to sign-off analysis without OrCAD X, Allegro, PSpice, Sigrity,
Celsius, Clarity or AWR. IC design is out of scope. This document lists what is missing, the published method for each
gap, the order of work and the data each step will be validated against.

The rules in [BOARD_PHYSICS.md](BOARD_PHYSICS.md) apply: no number is shown unless its method is tested, and a
2015 MacBook Air is the slowest supported machine. Validation runs after implementation (see "Validation"). Until a step
has passed, its results are labelled "not validated" and give no Pass or Over limit verdict.

## 1. Position today

| Cadence tool | Purpose | Probio today | Gap |
|---|---|---|---|
| OrCAD X Capture, Allegro X | Schematic, layout | KiCad | Constraints do not carry from analysis to layout |
| PSpice | Circuit simulation | ngspice, yield, corners, stress, loop gain | Model coverage; loop gain of switching converters |
| Sigrity (power) | DC drop, supply impedance | Copper resistance, supply impedance, decoupling | Plane resonance; speed |
| Sigrity (signal) | Reflection, crosstalk, eye, DDR | Impedance, crosstalk, eye of a pair | Vias, branches and connectors in the eye; roughness; IBIS; S-parameters; DDR |
| Celsius | Heat | Steady state in still air | Airflow, enclosure, heating over time |
| Clarity 3D | Full-wave fields | None | Everything |
| AWR | RF circuits | None | S-parameter analysis, matching, noise figure, distortion |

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
6. **Drivers are one resistance and one rise time.** `parse_ibis_file` reads tables from an IBIS file, but only a test
   calls it.
7. **No DDR analysis**: no byte lanes, no fly-by topology, no setup and hold margin.
8. **Crosstalk is same-layer only.** Neighbours on an adjacent layer and coupled vias are not included.

### Power

9. **Supply impedance stops near 50 MHz.** Resonance between planes is not modelled.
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

17. **Model coverage limits everything else.** On one board of the corpus 33 parts are left out or approximated. Encrypted
    PSpice models cannot be used, by design of their encryption.
18. **Constraints stop at the report.** Impedance, length and clearance limits found by analysis are not written to KiCad
    net classes and custom rules.

## 3. Method for each gap

"Read" states how much of the source was read for this plan. Sources marked *index* were only available as an abstract.
They are not to be implemented from until the full text has been read.

### Lines: roughness and causal laminate (gaps 1, 2)

- Roughness [S1]. Factor on the copper loss of each surface, with skin depth δ:

  `K = 1 + 84·(π r² / A) / (1 + δ/r + δ²/(2 r²))`, `r = h / (2(1+√2))`, `A = 36 r²`, `h = Rz / (2√3)`

  The only input is Rz, which foil datasheets state. Reported agreement with measurement is up to 50 GHz, against 15 GHz
  for the older Hammerstad correction. Limits: K is a loss factor. The matching inductance has to be added so that
  the line stays causal. It is derived from K numerically, by the Hilbert transform.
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
- Vector fitting [S9] turns an N-port into poles and residues, and these into a subcircuit for ngspice. A fit can violate
  passivity although its data does not, so passivity is tested and enforced. A fit that fails is not used.
- PRIMA [S10] reduces large RLC networks from the board to a passive model. It shortens the "Board" simulation.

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

- Plane resonance: the multilayer finite difference method [S13] is the reference formulation, O(N^1.5) with nested dissection. The
  plane finite element variant in the same source needed 1,439 unknowns instead of 250,000 for one structure, and 0.25 instead of 10 s
  per frequency. It uses large triangles away from detail.
- Below resonance: boundary integration [S14] solves arbitrary plane shapes in under 1 s against 15 minutes full-wave.
  It is quasi-static, so it ends where resonance begins. It replaces the search for the fewest capacitors first, because that
  search repeats the same solve most often.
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

### Models and constraints (gaps 17, 18)

- Behavioural models from datasheet values the user confirms, extending the present regulators: op-amps, MOSFETs, gate drivers,
  transceivers, controllers. Every generated model states its source and what it leaves out.
- Limits are written to KiCad as net class widths, clearances and custom rules, through the existing preview and backup.

## 4. Steps

Each step is merged on its own. Steps in one stage do not depend on each other unless stated.

| # | Step | Code | Shown in | Done when |
|---|---|---|---|---|
| **A** | **Accurate lines** | | | |
| A1 | N-port type: S, Y, Z, connection, passivity, step response | new `probio-field/src/ports.rs` | – | closed forms of a line, reciprocity, energy |
| A2 | Causal laminate, roughness | `lines.rs`, `impedance.rs` | Impedance: loss over frequency | V1, V2 |
| A3 | Channel in the frequency domain, branches (needs A1, A2) | `pairs.rs`, `route.rs` | Pairs: eye and loss with contribution of each element | present eye tests, V3 |
| **B** | **Vias and imported parts** | | | |
| B1 | Via model with stitching (needs A1) | new `probio-field/src/vias.rs` | Pairs: each via, stub resonance, fix "back-drill" or "change layer" | V4 |
| B2 | Touchstone import and check (needs A1) | new `probio-kicad/src/touchstone.rs` | Part model picker; plot of the file | V3 files, damaged files are refused |
| B3 | Vector fitting to a subcircuit (needs B2) | new `probio-sim/src/fitting.rs` | Simulation with S-parameter parts | same response in ngspice AC as in the file |
| B4 | Coupling between adjacent layers | `coupled.rs`, `crosstalk.rs` | Crosstalk | reciprocity, second solver |
| **C** | **Drivers and memory** | | | |
| C1 | IBIS drivers and receivers in time domain | `analyses.rs`, moved to new `ibis.rs` | Part model picker; driver used in Pairs and Crosstalk | waveforms in the IBIS file itself are reproduced on their test loads |
| C2 | DDR3 and DDR4 (needs A3, B1, C1) | new `copper/memory.rs` | New tool "Memory" | V5 |
| **D** | **Power and speed** | | | |
| D1 | Boundary integration for capacitor search | `supply.rs`, new `probio-field/src/planes.rs` | Supply: same view, faster | agrees with the present solver |
| D2 | Plane resonance above 50 MHz | as D1 | Supply: extended frequency range | V6 |
| D3 | Averaged switching converters | `regulators.rs`, `small_signal.rs` | Loop gain | V7, and agreement with a switched simulation |
| D4 | Review time budget: 10 s on a 2015 MacBook Air for the largest board of the corpus | all of `copper` | Progress | measured in CI by operation count |
| **E** | **Heat** | | | |
| E1 | Heating over time | `heat.rs`, `cooling.rs` | Temperature: time axis, time to limit | closed forms, steady state reached |
| E2 | Enclosure | `cooling.rs` | Temperature: enclosure settings | energy balance, V8 |
| E3 | Airflow (blocked until measured data is found) | `cooling.rs` | Temperature: air speed and direction | open |
| **F** | **Workflow** | | | |
| F1 | Limits to KiCad net classes and rules | `pcb_and_config.rs`, `project_patch.rs` | Fixes | round trip, KiCad's own rule check |
| F2 | More behavioural models | `parts/` | Coverage list | each model against its datasheet curves |
| F3 | Small-signal RF | `small_signal.rs` | New tool "S-parameters" | textbook amplifiers and filters, V3 filter |
| **G** | **Full-wave solver** | | | |
| G1 | Prototype: unknowns, time and memory within the budget | separate branch | – | go or no-go, recorded here |
| G2 | Solver for a window (needs A1, G1) | new crate `probio-wave` | Pairs: "Solve in 3D" for one via or launch | rectangular cavity and waveguide, V3, V4, openEMS |

Order: A, B, D1, D3, C, E1, D2, F, E2, G. A comes first because every signal result depends on it. D3 is early
because it needs none of the others and is a daily task in converter design. G is last because B1 decides how often it is needed.

The command line and the MCP server get each result in the same step as the UI.

## 5. Validation

Performed after implementation, all together, with results added to BOARD_PHYSICS.md. Curves are read from figures where no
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

Known problems with this data:

- V3: the four `vna.csv` files hold one port only. Both meander files show a reflection above 1 (up to 1.10) from
  2.2 and 2.7 GHz upward, which a passive board cannot produce. They are not used above those frequencies. The filter violates
  power balance at 99 of its 1,001 points, with the largest error near 6 GHz, and those points are excluded.
- V4: the text gives nominal stub lengths. Actual lengths are in figure 29. Figures are of low resolution.
- V5: no public DDR measurement with full geometry has been found. C2 stays "not validated" until there is one.
- V8 is another simulation, not a measurement.

## 6. Not planned

- IC and package design, IBIS-AMI, DDR5 and faster, PCI Express beyond 5 Gbit/s as a compliance result.
- An autorouter or a second layout editor. KiCad is the editor.
- Computational fluid dynamics.
- Encrypted vendor models.
- Library, lifecycle and team data management.

Scope changed by this plan: DDR3, DDR4 and a local full-wave solver were excluded before and are now included.

## 7. Risks

| Risk | Consequence | Response |
|---|---|---|
| Laminate and foil data missing from KiCad files | Loss off by a factor of 2 in copper | Give a range over typical foils, not one value |
| Via formula used outside its limits | Wrong eye | Detect the listed cases and state "not solved" |
| Vector fit not passive | Simulation diverges | Enforce, test again, refuse |
| Full-wave solver exceeds the memory of a 2015 MacBook Air | Step G not usable there | G1 decides before the solver is written |
| Too few models | Results cover part of the board only | F2 runs alongside all stages; coverage is always shown |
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

Full texts still to be obtained before their step begins: S5 and S8 (B1), the original of S9 (B3), a measured airflow
source (E3), a measured DDR source (C2).
