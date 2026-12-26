# Board physics: plan, methods and validation

Probio helps get a design right before the board is ordered. This is the plan for computing what the
copper of a KiCad board does to the circuit on it, and the record of how well each part agrees with
answers known from elsewhere.

## Rules

- A number is only shown if the method behind it is tested below. Otherwise the tool says what it can't conclude.
- Every answer has a verdict, a place on the board, a reason and a way to fix it.
- Uncertain inputs (copper, laminate, models that stand in for a part) give a range, not a digit.
- Work on the board happens in the background, is kept, and only what changed is done again.
- A 2015 MacBook Air is the slowest machine it has to feel quick on.
- Boards of 1 to 10 copper layers, from KiCad 6 on.

## Steps

Each is merged on its own, once it passes. What comes after these steps is in [CAPABILITY_PLAN.md](CAPABILITY_PLAN.md).

| # | Step | Method | Done when |
|---|---|---|---|
| 1 | Instruments by discipline | | names and menu agree |
| 2 | Field engine: resistance, inductance, capacitance of real copper; “Ideal / Board” switch | PEEC on a uniform grid with FFT [1, 2] | agrees with closed forms, FastHenry and published measurements |
| 3 | Switching: loop inductance, ringing, peak voltage, which copper causes it | step 2 on the loop alone, a damped LC with a finite edge | loop inductance of published layouts |
| 4 | Supply impedance on real planes, and the fewest capacitors that meet a target | step 2 with a loop for each capacitor, greedy search with removal | spreading inductance between planes [9], what ceramics keep at voltage [7, 8], step 2 |
| 5 | Heat: Joule heating and copper resistance solved together, vias, layers; core loss of real materials | finite volumes, iGSE [4] | closed forms, IPC-2152 trends, packages on the JEDEC board [11 to 14], measured core loss |
| 6 | Yield: what causes the spread, probability of failure with its confidence | Latin hypercube, sparse polynomial model, importance sampling [23 to 26] | distributions with a known answer |
| 7 | EMC: the most that board and cables can radiate, and the net to blame | common-mode models [5, 27 to 29] | the published algorithm, an antenna solver |
| 8 | Signal integrity: impedance, loss and crosstalk of the real cross-section | 2D boundary elements | exact stripline, published microstrip, reciprocity |

## How it is tested

1. **Closed forms**: wires, bars, plates, loops, striplines.
2. **Laws that always hold**: reciprocity, passivity (no energy from nowhere), charge and current
   conservation, more copper never means more resistance, the answer doesn't depend on where the grid starts,
   on which way the board is turned or on how its tracks are split.
3. **A second program**: FastHenry, run by hand on the same geometry. Its answers are stored in the tests.
4. **Convergence**: halving the grid has to change the answer less each time, and the last change is the error quoted.
5. **Published measurements** with the geometry given.
6. **Boards that try to break it**: no stackup, no board outline, one layer, unfilled zones, overlapping tracks,
   parts off the board, zero-length tracks, blind and buried vias, slots, nets with one pad, thousands of vias,
   and every board in the test corpus.
7. **Time and memory** on the largest board of the corpus, with a limit that fails the test.

## References

1. A. E. Ruehli, “Inductance calculations in a complex integrated circuit environment”, IBM J. Res. Dev., 1972.
2. R. Torchio et al., “FFT-PEEC: a fast tool from CAD to power electronics simulations”, IEEE Trans. Power Electron., 2022.
3. A. E. Engin, K. Bharath, M. Swaminathan, “Multilayered finite-difference method (MFDM) for modeling of package and printed circuit board planes”, IEEE Trans. EMC, 2007.
4. K. Venkatachalam et al., “Accurate prediction of ferrite core loss with nonsinusoidal waveforms using only Steinmetz parameters”, COMPEL 2002; M. Chen et al., “MagNet Challenge for data-driven power magnetics modeling”, IEEE Open J. Power Electron., 2025.
5. H. Zhu, T. Hubing, “MREMC common-mode EMI calculator”, Clemson CVEL-13-051, 2013.
6. H. Shi et al., “An experimental procedure for characterizing interconnects to the DC power bus on a multilayer printed circuit board”, IEEE Trans. EMC 39 (4), 1997. https://cecas.clemson.edu/cvel/pdf/EMCT97-279.pdf
7. Analog Devices, “Temperature and voltage variation of ceramic capacitors”. https://www.analog.com/en/resources/technical-articles/temperature-and-voltage-variation-ceramic-capacitor.html
8. European Passive Components Institute, “High CV MLCC DC bias and ageing capacitance loss explained”. https://passive-components.eu/high-cv-mlcc-dc-bias-and-ageing-capacitance-loss-explained-2/
9. M. Xu, H. Wang, T. Hubing, “Application of the cavity model to lossy power-return plane structures in printed circuit boards”, IEEE Trans. Advanced Packaging 26 (1), 2003. https://cecas.clemson.edu/cvel/pdf/ADVP03-073.pdf
10. D. Brooks, J. Adam, “Trace Currents and Temperatures Revisited”, 2015, with a fit to the measurements of IPC-2152. https://mathscinotes.com/wp-content/uploads/2016/06/pcbtempr.pdf
11. Texas Instruments, LM317 datasheet. https://www.ti.com/lit/ds/symlink/lm317.pdf
12. Texas Instruments, TLV755P datasheet. https://www.ti.com/lit/ds/symlink/tlv755p.pdf
13. Texas Instruments, LP2985 datasheet. https://ti.com/document-viewer/LP2985/datasheet
14. Texas Instruments, TPS54331 datasheet. https://www.ti.com/lit/ds/symlink/tps54331.pdf
15. Y. Shen, H. Wang, F. Blaabjerg et al., “Thermal Modeling and Design Optimization of PCB Vias and Pads”, IEEE Trans. Power Electron., 2019. https://vbn.aau.dk/ws/files/335464153/Thermal_Modeling_and_Design_Optimization_of_PCB_Vias_and_Pads.pdf
16. Vishay Beyschlag, “Thermal Management in Surface-Mounted Resistor Applications”. https://www.vishay.com/docs/28844/tmismra.pdf
17. TDK, SIFERRIT material N87. https://www.tdk-electronics.tdk.com/download/528882/990c299b916e9f3eb7e44ad563b7f0b9/pdf-n87.pdf
18. TDK, SIFERRIT material N97. https://www.tdk-electronics.tdk.com/download/528886/2dd2b07c3fc3c3b3c9d31ee4a5ea9c0b/pdf-n97.pdf
19. Ferroxcube, “Design of Planar Power Transformers”, table 1. https://web.eecs.utk.edu/~dcostine/ECE482/materials/magnetics/Ferrox%20Cube%20Design.pdf
20. TDK, “Ferrites and accessories, application notes”, thermal resistance of core shapes. https://www.tdk-electronics.tdk.com/download/531536/133c4190b4d8aac6ea08cc21352bf2d8/pdf-applicationnotes.pdf
21. NETL, “MnZn Ferrite Material (EPCOS N87)”, 2018. https://netl.doe.gov/projects/files/MnZnFerriteMaterialEPCOSN87_093018.pdf
22. Ferroxcube, ETD29/16/10 datasheet. https://web.eecs.utk.edu/~dcostine/ECE482/components/magnetics/etd29.pdf
23. Clopper, Pearson, *The use of confidence or fiducial limits illustrated in the case of the binomial*, Biometrika 1934. https://doi.org/10.1093/biomet/26.4.404
24. McKay, Beckman, Conover, *Comparison of three methods for selecting values of input variables*, Technometrics 1979. https://doi.org/10.1080/00401706.1979.10489755
25. Sudret, *Global sensitivity analysis using polynomial chaos expansions*, Reliability Engineering and System Safety 2008. https://doi.org/10.1016/j.ress.2007.04.002
26. Blatman, Sudret, *Adaptive sparse polynomial chaos expansion*, Journal of Computational Physics 2011. https://doi.org/10.1016/j.jcp.2010.12.021
27. Hubing et al., *Maximum radiated emissions calculator: common-mode EMI algorithm*, CVEL-13-051, 2013. https://cecas.clemson.edu/cvel/Reports/CVEL-13-051.pdf
28. *Differential-mode EMI algorithm*, CVEL-13-045, and *I/O coupling and voltage-driven EMI*, CVEL-13-052, 2013. https://cecas.clemson.edu/cvel/Reports/CVEL-13-045.pdf, https://cecas.clemson.edu/cvel/Reports/CVEL-13-052.pdf
29. 47 CFR 15.109, radiated emission limits. https://www.law.cornell.edu/cfr/text/47/15.109
30. EMCCalc, *EN 55032 radiated emission limits*. https://emccalc.com/limits/en55032-class-b-re/, https://emccalc.com/limits/en55032-class-a-re/
31. Hammerstad, Jensen, *Accurate models for microstrip computer-aided design*, IEEE MTT-S, 1980. https://doi.org/10.1109/MWSYM.1980.1124303
32. *Measuring the bulk dielectric constant (Dk) on a microstrip with a TDR*, Signal Integrity Journal. https://www.signalintegrityjournal.com/articles/2378-measuring-the-bulk-dielectric-constant-dk-on-a-microstrip-with-a-tdr
33. Texas Instruments, *High-Speed Interface Layout Guidelines* (SPRAAR7). https://www.ti.com/lit/pdf/spraar7
34. Texas Instruments, *Ethernet PHY PCB Design Layout Checklist* (SNLA387). https://www.ti.com/lit/pdf/snla387
35. Casper, Haycock, Mooney, *An accurate and efficient analysis method for multi-Gb/s chip-to-chip signaling schemes*, Symposium on VLSI Circuits, 2002. https://doi.org/10.1109/VLSIC.2002.1015043

## Validation record

### Field engine (`crates/probio-field`)

Every line is a test that fails if the engine drifts from it.

| Case | Known answer | Ours | Difference |
|---|---|---|---|
| Bar 40 × 2 × 0.035 mm, inductance | Grover | | under 0.5 % |
| The same, resistance | ρ·l/A | | under 0.01 % |
| Strips 30 × 20 mm, 0.2 mm apart, 1 GHz | 0.371 nH without fringes | 0.365 nH | −1.5 % |
| Loop 10 × 5 mm on one layer, 100 MHz | FastHenry 12.85 nH | 12.80 nH | −0.4 % |
| The same at 1 kHz | FastHenry 13.48 nH | 13.27 nH | −1.5 % |
| The same over a plane, 100 MHz | FastHenry 5.065 nH | 5.063 nH | −0.0 % |
| Coupling to a loop beside it | FastHenry 0.197 nH | 0.200 nH | +1.5 % |
| Trace back through a plane by a via, 100 MHz | FastHenry 3.38 nH | 3.47 nH | +2.5 % |
| The same at 1 kHz | FastHenry 7.85 nH | 7.75 nH | −1.3 % |
| Square plate alone, capacitance | 0.408 pF | 0.406 pF | −0.4 % |
| Plates 30 × 30 mm, 0.2 mm apart, εr 4.4 | 175.3 pF without fringes | 176.7 pF | +0.8 % |
| Microstrip, four shapes, εr 3.6 to 10 | Hammerstad and Jensen | | under 3 % |

**Against measurements**: a ten-layer board with ground and power planes [6], from the pads of a capacitor
through its vias to the planes. Two instruments were used, which differ by up to 8 % from each other.

| Pattern | Measured | Ours |
|---|---|---|
| P2, five vias in each pad | 0.64 and 0.61 nH | 0.47 nH |
| P3, two vias in each pad | 1.44 and 1.33 nH | 1.34 nH |
| P4, one via beside each pad | 2.15 and 2.05 nH | 2.10 nH |
| P5, 4.45 mm of trace | 7.13 and 6.79 nH | 7.47 nH |
| P6, 12.2 mm of trace | 15.6 and 14.5 nH | 16.65 nH |
| P7, 12.2 mm of wider trace | 10.4 and 10.1 nH | 13.9 nH |

P2 to P4 have every dimension in the paper. The shorting strip lies on the pads here, and a little above them on
the bench, which adds a tenth or two of a nanohenry there. The widths of the traces of P5 to P7 are not given:
0.2, 0.2 and 0.4 mm are read from its drawing. That of P7 does not fit its own measured resistance and
inductance, so the test prints it and does not judge it. Nothing was tuned to come closer.

Where the grid starts, how the board is turned and how its tracks are cut up change an inductance by at
most 3 %, which is what putting the ends of a port in whole cells costs. A trace needs three cells across for
these figures; with two, its capacitance comes out 5 % low.

Two nets can share a cell of the grid. Each is then a rectangle with the same middle and spread as its copper, and what
it has less than that rectangle counts as gaps, which keeps two interleaved nets apart. The supply planes of a published
twelve-layer board [37] come to 818, 833, 850 and 865 pF on grids of 1.7, 1.1, 0.8 and 0.5 mm. A chequerboard of two
nets that is finer than the grid, the worst case, is 22 % low. Should the charges ever not come to rest, no capacitance
is given instead of a wrong one.

### Board copper in a simulation (`crates/probio-sim/src/copper/wiring.rs`)

Each part gets its own node on every net. Between them go the resistances of the copper, up to 24 coupled
inductances where they matter most (parts that switch, diodes, their capacitors), and capacitance to ground
and to other nets.

| Case | Known answer | Ours |
|---|---|---|
| Loop of two 10 mm tracks 5 mm apart, KiCad file to ngspice, 50 MHz | Grover 10.03 nH | 10.36 nH |
| 10 mm track and its return, 1, 2, 4, 6, 8, 10 layers | falls with every layer | 10.3, 7.3, 4.6, 3.8, 3.3, 3.0 nH |
| Copper split up, unfilled, overlapping, hair-thin, unrouted, a via to nowhere, 1000 vias | no crash, no nonsense | passes |

What it leaves out, and what is assumed:

- Inductance and resistance are those of fast edges (50 MHz). Slower currents see up to a few percent more
  inductance, and direct current sees its own resistance.
- The leads and body of a part are not copper of the board. Their inductance is not added.
- A capacitor with no ESR gets 1 mΩ. No real one has less, and with none at all the copper rings for ever.
- Without a stackup in the board file: 1 oz copper, layers at equal distances, FR-4 of εr 4.4.
- A part whose copper is not routed yet is joined by an ideal wire and named.
- On two-layer boards each layer is one sheet, which is within 2 % of two. Boards with more layers use two.

Time on an Apple A18 Pro: about 3 s for a two-layer board and 8 to 12 s for large boards of four to six layers, in four threads.
It is done once and kept until the board or the schematic changes.

### Switching loops (`crates/probio-sim/src/copper/switching.rs`)

The loop runs from the capacitors at the rail, through both switches, and back. It is found from the
schematic, and every piece of its copper is solved together with the couplings between the pieces. The
capacitors are in parallel and share the current as their own ways allow.

| Case | Known answer | Ours |
|---|---|---|
| Two strips 0.8 mm wide, 3 mm apart, for each millimetre of length | 1.11 nH, two-wire line | 1.04 nH, less as fast current keeps to the near sides |
| Pieces of a loop | add up to the whole | within 2 % |
| A plane under the loop | helps, and more the nearer it is | passes |
| Overshoot of an edge up to half a period long | the circuit stepped through time | within 1 % |
| Longer edges | never more than the bound shown | passes |

**Only the inductance is claimed.** It rests on the engine above, which is checked against measurements. Few
published layouts give their full geometry together with a measured waveform, so ringing and peak voltage are
called estimates and shown as a range:

- An edge of 2 to 8 ns inside a chip and 5 to 20 ns for separate transistors, 50 to 300 pF and 150 to 800 pF at
  the node, and typical leads, unless the user enters the datasheet's figures.
- The verdict needs the voltage rating of the parts to say that one is exceeded. Without it, more than about half of
  the rail on top counts as risky.
- Losses that would calm the ringing are left out.

Every change it suggests was put on a copy of the board, with clearance to its surroundings, and solved again. Only
those that help by a tenth or more are shown. Nothing is written to KiCad.

### Supply impedance (`crates/probio-sim/src/copper/supply.rs`)

A chip looks into its supply through all capacitors at once. Each is a loop over the board, from the chip to the
capacitor and back through ground, and all loops are solved together, so that capacitors side by side share their
field as they do in reality. The impedance follows from the matrix of these loops at every frequency.

| Case | Known answer | Ours |
|---|---|---|
| Current that spreads between two planes, 40 × 30 mm, 0.2 mm apart | cavity series [9], 0.339 nH | 0.327 nH |
| A capacitor 30 mm away instead of 3 mm, over planes 0.53 mm apart | cavity series, 0.57 nH more | 0.49 nH more |
| The same board moved over the grid | no change | within 6 % |
| One capacitor, two coupled ones | worked out by hand | equal |
| 4.7 µF X7R 0805 at 12 V | 33 % left [7] | 22 to 47 % |
| 4.7 µF X7R 1206 at 12 V | 73 % left [7] | 49 to 76 % |
| 4.7 µF X7R 1210 at 12 V | 88 % left [7] | 75 to 91 % |
| 4.7 µF X7R 1812 at 12 V | 89 % left [7] | 87 to 96 % |
| 10 µF X7R 0805 at 6.3 V | 35 to 65 % left [8] | 35 to 64 % |
| 10 µF X7R 0805 at 3.3 V | 68 to 88 % left [8] | 75 to 91 % |

What it leaves out, and what is assumed:

- What a ceramic keeps is a range, see *Capacitors as built*. The worst of the least, a middle and the most counts. If the
  target is met with the most and missed with the least, the verdict is marginal, which counts as a risk.
- The part that feeds the supply is taken for 20 mΩ and 100 nH. If this decides, the report says so and calls it
  risky at most.
- Up to twelve capacitors within 35 mm are solved. Those further away are estimated and marked.
- Up to 50 MHz the capacitance between planes is one capacitor at the chip. Above it the planes are solved as below, up
  to 1 GHz, in Supply Impedance, `probio supply` and `analyze_supply`. Design Review judges up to 50 MHz and leaves them out.
- Judged from 100 kHz. Below that it is up to the control loop of the regulator.
- Spare capacitors are spare for this chip only, and the report says so.

Capacitors to add are 0603, put next to supply pins on a copy of the board where there is room, and solved with
the rest. Nothing is written to KiCad.

### Capacitors as built (`crates/probio-sim/src/capacitors.rs`)

Ceramics of class II lose capacitance to voltage, temperature and age. Each is a range from the weakest part to the best,
and the three are multiplied. The same range serves supply impedance and the loop gain of converters. A run with the
board's copper takes its geometric middle for ceramics between supplies whose names state a voltage.

| Loss | Source | Range used |
|---|---|---|
| Voltage, at once | fit to stored energy per volume over the parts in the table above [7, 8] | least and most over makers |
| Temperature | letters of the code, ±15 % for X7R and X5R | the whole range of the code |
| Age without voltage | 2.5 % (X7R) to 6 % (X5R) after 1000 hours, Würth Elektronik SN011 | 0 to 10 % in ten years |
| Age under voltage | 100 nF 0603 X7R for 50 V of four makers, 1000 hours at 20 V and 50 V, Vishay 45263 | 0 to 30 % |

- All eight curves of Vishay's test end inside the range: 5 to 29.5 % lost at 20 V, 13 to 25 % at 50 V. It is far more
  than the 1 to 3 % per decade that data sheets state for parts without voltage.
- That test began at 40 % of the rated voltage. Below that the loss is taken in proportion, which nobody measured. Without a
  rating on the schematic the whole 30 % counts.
- It ended after 1000 hours, where the loss was settling. It is taken to stay there.
- The code of a dielectric promises limits over its whole range of temperature and nothing in between. So a known board
  temperature does not narrow the range.
- The fit to voltage rests on parts with up to 130 µF·V²/mm³. Smaller cases at higher voltage, such as 22 µF in 0603 at 5 V, lie
  beyond it, and their least value is probably too low.
- Without a case the loss to voltage is unknown and left out. Without a dielectric, parts above 1 nF are taken for X7R or X5R.
- In a run, the capacitance is fixed at its DC voltage and does not follow ripple. Capacitors on other nets keep the printed value.
- Ceramics of class II at references, analog inputs and amplifier inputs are named in the checks. How much voltage
  vibration makes is not calculated.

### Planes (`crates/probio-field/src/planes.rs`, `crates/probio-sim/src/copper/cavities.rs`)

Between two sheets of copper there is a cavity, and only the voltage between the sheets counts [43]. The zones of the
supply and of its ground are laid on a grid. Where a sheet ends, the cavities above and below it become one, so
holes and splits couple them without a special case. Vias of one net hold its sheets together. The equations are factored
once. A small set of solutions then gives every frequency up to 1 GHz [44], with skin effect and the causal laminate of
the tracks.

| Case | Reference | Probio |
|---|---|---|
| Square planes of 100 mm, 0.2 mm apart, permittivity 4 | 0.7495, 1.060, 1.499, 1.676 GHz [43, table 1] | within 0.03 % |
| Between two places on 80 × 50 mm, 50 MHz to 1.9 GHz | double sum over the modes | within 3 % |
| Three planes with an opening in the middle one, measured | 1.345 and 1.61 GHz, ratio 1.197 [43, figure 35] | 1.289 and 1.543 GHz, ratio 1.197 |
| The same, let through at both resonances and at 0.7 GHz | about −16, −16 and −50 dB | −15, −16 and −50 dB |

The laminate of the measured planes is only called FR-4. With the usual 4.4, both resonances are 4 % low by the same factor.

What it cannot do alone, and how that is handled:

- Under a chip with hundreds of balls the planes are more hole than copper. A grid of 0.5 to 1 mm does not see that, and the
  cavities give 25 to 30 % less inductance than the full solution of the copper. The full solution changes by less than 15 %
  between grids of 0.7 and 0.3 mm. So the loops of the full solution stay, and what they have more than the
  cavities is put in series with them. Both then agree below 50 MHz by construction. On an open board with 24 supply balls they still differ by less than 1 %
  at 100 MHz.
- If the two differ by more than 60 % for any capacitor, or the result would give energy, the planes are not used, and the report says so when it is asked for more than 50 MHz.
  Supplies without a plane, or with one reached only through tracks, are among these.
- The package of the chip is not included. From 50 MHz on it often decides, so results above that are not part of the default verdict.

### Board temperature (`crates/probio-sim/src/copper/heat.rs`, `cooling.rs`)

Every copper layer is a sheet of squares with the laminate between them, and vias and plated holes join the
sheets. Heat enters under the pads of the parts and along the copper that carries current, and leaves to still air
by convection and radiation from both sides. Copper resists more as it warms and warm surfaces shed more, so both are
worked out together. A track is narrower than a square, so what it is warmer than its surroundings comes from how
heat spreads from a strip into laminate. The four hottest parts are solved again on squares of a fraction of a
millimetre. Nothing was tuned: conductivities are those of [15], and the air is that of textbooks.

| Case | Known answer | Ours |
|---|---|---|
| Heat that goes in | comes out | within 0.0001 % |
| Sheet of copper with heat in the middle | 28 °C and more, from Bessel's K₀ | passes |
| Track 0.25 mm, 1 oz, 2 A | 45 °C warmer, IPC-2152 [10] | 48 °C |
| Track 0.5 mm, 1 oz, 3 A | 46 °C, IPC-2152 | 49 °C |
| Track 1.27 mm, 1 oz, 5 A | 43 °C, IPC-2152 | 46 °C |
| Track 2.54 mm, 1 oz, 8 A | 50 °C, IPC-2152 | 52 °C |
| Track 2.54 mm, 2 oz, 16 A | 100 °C, IPC-2152 | 115 °C |
| Track 5.08 mm, 1 oz, 15 A | 79 °C, IPC-2152 | 70 °C |
| The last one with copper behind it | 0.51 of that, simulated in [10] | 0.48 |
| with copper 0.25 mm below it | 0.36 of that, simulated in [10] | 0.36 |
| 2 inches long instead of 6 | 0.86 of that, simulated in [10] | 0.82 |
| SOT-223 on the JEDEC board, inside to air | 60 to 67 °C/W [11] | 68 °C/W |
| SOIC-8 on the JEDEC board | 116 °C/W [14] | 106 °C/W |
| SOT-23-5 on the JEDEC board | 179 to 231 °C/W [12, 13] | 166 °C/W |
| 9 and 25 vias through 1.6 mm | worked out by hand | within 8 % |
| A track on squares three times as large | no change | within 8 % |

For the packages, what the inside is warmer than the board (ψJB) is taken from the maker, and the board from here.
The answers are off by up to about 15 % of the warming, and the verdict keeps that much away from a limit.

What it leaves out, and what is assumed:

- Still air around a board that hangs free. A case or a fan is not counted.
- Heat that leaves through the top of a part. Parts that stand on their leads, such as a TO-220, heat only the air.
- In packages of five or six leads, half of the heat goes through the ground pads, where the chip sits.
- A package that is not in the table has only the board under it judged, and the report says so.
- Chips whose current is not known are named, and the answer stays open.
- FR-4 with 105 °C as the limit for the board.

#### Over time

The same squares, with the heat that copper (3.45 J/(K·cm³)), FR-4 (2.05) and the bodies of known packages (2.0 of their
outline) store, are followed from cold in steps of second order that are stable at any length and grow from 2 ms to
minutes. One factorisation serves five steps. What air takes and what copper resists are those of a board near its limit,
so pulses add up exactly. The answer is when a limit is reached under constant load, or how warm one pulse or a train
of them gets.

| Case | Known answer | Ours |
|---|---|---|
| Board heated evenly | 1 − e^(−t/τ) | within 0.0004 of the whole |
| Strip heated at its end | grows as √t, worked out by hand | within 6 %, growth within 3 % |
| Trains of pulses on one time constant | exact sum | within 0.1 % |
| Settled, over the board without time | the same | within 1 % |

Inside to air of a TO-252 on six boards, read from the curves in ROHM's application note
[64AN140E](https://fscdn.rohm.com/en/products/databook/applinote/ic/power/linear_regulator/to252_thermal_resistance_information_an-e.pdf),
in °C/W (published / ours):

| Board | 10 s | 100 s | 1000 s | 1 s of every 10 s | 10 s of every 100 s |
|---|---|---|---|---|---|
| 1 layer, 49 mm² of copper | 33.8 / 41.5 | 99.1 / 104 | 131.8 / 126.7 | 22.3 / 30.8 | 38.4 / 45.1 |
| 1 layer, 300 mm² | 16.9 / 21.0 | 43.7 / 48.1 | 61.1 / 62.3 | 13.2 / 16.8 | 19.4 / 23.2 |
| 1 layer, 600 mm² | 15.3 / 19.0 | 32.5 / 36.6 | 44.9 / 47.7 | 11.5 / 15.5 | 16.9 / 20.6 |
| 1 layer, 1200 mm² | 14.4 / 18.2 | 26.7 / 29.4 | 35.9 / 37.8 | 10.3 / 14.5 | 15.7 / 19.3 |
| 2 layers, 36 vias | 14.6 / 20.3 | 22.9 / 27.4 | 30.3 / 32.1 | 9.5 / 14.1 | 15.7 / 20.9 |
| 4 layers, 36 vias | 11.5 / 16.9 | 16.6 / 21.1 | 23.1 / 25.9 | 8.4 / 13.6 | 12.4 / 17.5 |

Nothing was fitted. Ours is at most 4 % low and up to 9 °C/W high. It is high for short pulses because the inside of a
part, and what is smaller than a square of the board, are taken to warm at once. Below a few seconds the answer is
therefore on the safe side, and a pulse may be allowed that is reported as too long. All heat sources are switched
together. Parts that stand off the board are not followed.

Vias, copper and wider tracks that it suggests are put on a copy of the board, away from other nets, and solved again.
Only what helps by 5 % of the warming is shown. Nothing is written to KiCad.

### Converter loops (`crates/probio-sim/src/converters.rs`)

The switches of a step-down converter are averaged over a period and solved in ngspice with the coil, the capacitors
and the compensation of the schematic. This covers continuous and discontinuous conduction, peak current control with the
resonance at half the clock, and the voltage control inside of the TPS54x0. The gains of the chip come from its data sheet
or are entered.

| Case | Known answer | Ours |
|---|---|---|
| Phase margin of eight boards that TI measured for its data sheets | read from the plots, 45° to 80° | within 12° on seven, 18° on the TPS54620 |
| Their crossover | 21 to 118 kHz | up to 41 % low, 20 % on average |
| Range over ramp and capacitors | the same curves | holds 7 of 8 margins and 8 of 8 crossovers |
| The same converter switched in time, 5 to 100 kHz | our own switched solution | within 0.7 dB and 4° |
| Power stage of a voltage-mode board, by Rohde & Schwarz and Würth Elektronik | 10 and 20 kHz | within 1 dB and 8° |

- The slope compensation of a chip is not published. It is taken as the rated current per period, and the range covers 0.3 to 2
  times that. These figures were fitted to the first eight boards above, so those are no independent test of them.
- Above a fifth of the clock the phase is less certain. Above half of it there is no answer.
- Refused: step-up converters, chips whose control is not published, and controllers with MOSFETs outside.
- Light load modes that skip pulses are not modelled.

### Magnetic cores (`crates/probio-sim/src/magnetics.rs`)

The current of the simulation gives the flux, B = L·I / (N·A). Its last whole cycle is taken apart into one large loop
and the small ones on it, and each loses what iGSE [4] makes of the maker's measurements with sine waves. N87 and
N97 are read from the curves of their datasheets, which cover frequency, flux and temperature, so the powers of
frequency and flux are those of the working point. 3C90 and 3C94 use the fit of Ferroxcube. What core and winding lose
warms them, and that changes what they lose, so both are solved together.

| Case | Known answer | Ours |
|---|---|---|
| N87 at 25 kHz 200 mT, 100 kHz 200 mT, 300 kHz 100 mT, 500 kHz 50 mT, 100 °C | 57, 375, 390, 215 kW/m³ [17] | 60, 376, 375, 223 |
| N97 at the same points | 45, 300, 340, 205 kW/m³ [18] | 43, 294, 336, 201 |
| 3C90 and 3C94 in an ETD29 | at most 0.66, 0.69, 0.5 and 3.0 W [22] | within 15 % above |
| A sine through iGSE | the datasheet | within 1 % |
| N87, triangle against sine, 50 to 200 kHz | 0.82 to 0.97, measured [21] | 0.94 to 0.99 |
| N87 with rests of 20 % between | 1.35 to 1.39, measured [21] | 1.09 to 1.15 |
| N87, sine, against another laboratory | [21] | −25 to +19 % |
| Fast ripple on a slow wave | the sum of both | within 20 % |

What it leaves out, and what is assumed:

- A core goes on losing while its flux rests, which iGSE does not know. With rests it is up to a quarter too low.
- Direct current through the winding raises the core loss. It is not counted.
- Eddy currents in the wire at high frequency are not counted.
- A core counts as full at 80 % of its saturation flux at the highest temperature it may reach.
- Copper takes 30 % of the window. Warming follows the thermal resistance that TDK gives for the shape [20], in still air.
- The gap includes the field that spreads around it, to first order. An inductor needs its inductance measured anyway.
- Of a finished inductor only its current is judged, against the saturation current that is typed in or written in its value.

### Yield (`crates/probio-sim/src/yield_odds.rs`)

Parts vary like a normal distribution that ends at their tolerance, which is three standard deviations. The runs are
spread evenly over that [24]. A sum of the few terms that matter (parts, their squares, and pairs of them) is fitted to
the runs, and it stops growing when it no longer predicts runs it has not seen [26]. Its variance, split among the
parts, is the share of the spread each one causes [25].

If fewer than five runs fail and the model explains at least 90 %, it says where the likeliest failures are. Further
simulations are made there and weighted by how likely such parts are in production, so the odds come from the circuit
and the model is only a guide. Otherwise failures are counted, with the exact interval of [23].

| Case | Known answer | Ours |
|---|---|---|
| Sum of four parts, failing 1 in 260, 2 500 and 56 000, about 65 runs | a million boards | inside the interval in 20 of 20 studies each |
| A squared part and a pair, failing 1 in 150 | a million boards | within 4 % |
| A filter corner; a comparator; a peak that clips just past its limit | a million boards | inside in 20, 20 and 18 of 20 |
| Shares of three parts, 16 : 4 : 1 | the variance | within 1 % |
| 60 parts, three of which matter, 100 runs | those three, failing 1 in 2 000 | those three, 1 in 2 100 |
| A divider in ngspice with 1 % and 5 %, limits of 2 % | 1.60 % from its formula | 1.60 % |
| 0 of 30 and 5 of 50 failing | up to 9.5 %; 3.3 to 21.8 % | the same |

What it leaves out, and what is assumed:

- Only resistors, capacitors and inductors vary, each on its own. Parts from one reel are alike, and that is not counted.
- Chips, diodes, transistors, supplies and the temperature stay as they are. Corners covers those roughly.
- Without a tolerance on the schematic, 1 % is assumed for resistors, 10 % for capacitors and 5 % for inductors.
- What tighter tolerances would give is an estimate of the model until it is tried.
- A failure that no run came near, such as a circuit that latches up in a corner, can be missed.

### Radiated emissions (`crates/probio-sim/src/copper/emission.rs`)

A repeating signal returns through the plane under its track, and leaves a little voltage between the two ends of the
board, which drives the cables. How much follows from the track's height, its place between the edges of the board, and
the inductance of gaps and layer changes that the return current has to go around. The cables are a closed form for
the worst place, height and turn of 1 m of cable, received 3 m away [27, 28]. The signal is the envelope of a trapezoid,
so no harmonic is missed. The result is compared with the limits as the most the net can give by these ways.

A level over the limit is only called bad if the layout itself adds 6 dB or more to what the same signal would give on
a sound track. Otherwise the bound can't tell, and it says so.

| Case | Known answer | Ours |
|---|---|---|
| A 60 mm track in the middle of a board, 50, 150 and 400 MHz, a cable on one side or on both | a separate program after [27, 28] | within 0.15 dB |
| Cable and board of 10 or 20 cm, 40 to 500 MHz, the worst cable up to 1 m | a wire antenna solver (method of moments) | from 2.3 dB below to 20 dB above, 6 to 8 dB above on average |
| Bridging a gap | the same board without one | within 1.5 dB |
| Limits | FCC [29], EN 55032 [30] | the same |

What it leaves out, and what is assumed:

- It is no test. The loops of switching regulators, supply noise, crosstalk into cables, inductors and slots in a metal case are not counted, and a chamber can find them.
- The limits of CISPR 32 at 3 m come from a secondary source [30], as the standard itself is not public.
- Extra inductance of a gap is an estimate, 0.5 nH for each millimetre of depth. The real figure depends on the shape.
- Cables hang freely, unshielded and without a filter. A ferrite counts as 150 Ω.
- Without a simulation or your word, 1 ns is assumed for logic, 2 ns for switching chips and 5 ns for transistors of their own, 5 pF for an input and 1 nF for a gate.
- Between two planes, a tenth of the voltage is left.

### Track impedance (`crates/probio-field/src/lines.rs`, `crates/probio-sim/src/copper/impedance.rs`)

Tracks are cut across every so often. Each cut sees the nearest plane above and below, ground beside the track, the other
half of a pair, the laminate and the solder mask. The charge on that cross-section is solved with boundary elements,
once with the laminate and once without it, which gives capacitance, inductance, impedance and speed. Cuts that look
the same are solved once.

Whether it matters follows from length and rise time: up to a sixth of the way an edge takes, it doesn't. A net is
only held to a number if you give one, if the name of its net class states one (`Z100_inner`, `85Ohm-diff_PCIE`, `SE50`)
or if it is a pair (USB 90 Ω, CAN and RS-485 120 Ω, others 100 Ω).

| Case | Known answer | Ours |
|---|---|---|
| Stripline, alone and coupled | exact | within 0.4 % |
| Two strips side by side in air | exact | within 0.4 % |
| Track over a plane, permittivity 1 to 10, 0.2 to 5 times as wide as high | Hammerstad and Jensen [31] | within 1 % |
| A measured board [32] | 51.54 Ω | 51.0 Ω |
| Its effective permittivity | 2.826 and 2.869 by two field solvers, 3.018 measured | 2.826 |
| An open eight-layer board by Antmicro [36], pairs meant for 85 Ω, on the outside and on In3 and In5 | 85 Ω ± 10 % | 90.8 Ω and 78.5 Ω |
| An open twelve-layer board by Antmicro [37], DDR5 strobes meant for 80 Ω on four inner layers | 80 Ω ± 10 % | 76.3 to 77.0 Ω |
| The same, PCI Express meant for 85 Ω, and pairs meant for 100 Ω on the outside and on In6 | 85 and 100 Ω ± 10 % | 87.5, 99.7 and 90.6 Ω |
| The same, pairs meant for 100 Ω on In2 where they are drawn closer than elsewhere | 100 Ω ± 10 % | 85.2 Ω, outside |
| Its pairs meant for 100 Ω, on the outside | 100 Ω ± 10 % | 95.1 Ω |
| The same track on the top and the bottom | equal | equal |
| The width it proposes, tried on the board | the target | within 1 Ω, 1.5 Ω for a pair |

What it leaves out, and what is assumed:

- Without a stackup in the board file, or with the one KiCad starts with (all laminate equally thick), laminate of 4.4, copper of 35 µm and even heights are assumed. With more than two layers that is a guess, and it says so.
- 20 µm of solder mask with a permittivity of 3.5. Track walls are upright. Etching and laminate move a real board by up to 10 %.
- Vias, pads, bends and connectors are not solved. They are short, but matter for edges well below 100 ps.
- Loss is given for foils from very low profile (Rz 2 µm) to standard (8 µm), since no board file names its foil. Permittivity and tangent of a board file are taken to be those at 1 GHz.
- 1 ns is assumed for an edge that no run shows and nobody gives.

### Lines over frequency (`crates/probio-field/src/waves.rs`, `ports.rs`)

Loss and delay of a cross-section over frequency. The laminate has the causal permittivity of Djordjević [40], known from one value
and one tangent. The current follows the skin effect and fills the copper at low frequencies. Rough copper is a stack of balls [41]:
a loss factor `K = 1 + C/(1 + δ/r + δ²/2r²)`. The impedance of a face with `1 + C/(1 + 1/(r√(sμσ)))` has exactly this
real part, and it is an analytic function, so the inductance that belongs to the loss comes with it and nothing arrives too early.

Lines, resistors, loads and branches are admittances between nodes. The answer to an edge follows by a numerical inverse
Laplace transform.

| Case | Known answer | Ours |
|---|---|---|
| A stripline of 152 mm in FR408HR [41], loss at 5, 10, 20, 30 and 40 GHz | 2.4, 4.5, 8.8, 13.0 and 17.2 dB measured | 1 to 7 % less. With smooth copper 17 to 30 % less |
| Its effective permittivity | 3.79 to 3.71 measured | 1.6 % more |
| FR-4 from 100 kHz to 10 GHz [40], given at 1 GHz | measured | within 3 %. The measurements scatter by 2 % |
| A line with a branch of 8.7 mm, and of 21.4 mm [42], frequency of its resonance | 4.95 and 1.90 GHz measured | 4.76 and 1.94 GHz |
| The most that is reflected there | 0.87 and 0.86 measured | 0.91 and 0.93 |
| A line, lossy or not, from 1 MHz to 20 GHz | closed form | within 1e-9 |
| Echoes on an open line with a driver of 25 Ω | the lattice diagram | within 0.4 % |
| Coupled lines | reciprocal, and never more power out than in | so |

Nothing was fitted to these measurements. The figures were read off, with an error of 0.1 dB and 0.005 in permittivity.

### Crosstalk (`crates/probio-sim/src/copper/coupled.rs`, `crosstalk.rs`, `route.rs`)

Each net is followed from the pad that drives or holds it to the one furthest away. Where another net runs beside it on
the same layer, or along it on another with no plane between, the cross-section of both is solved as for track impedance, ground between them included. Then an edge
is sent down the neighbour and both lines are solved in time, cell by cell, with the output resistance, inputs,
resistors and capacitors at their ends. So a net that only a large resistor holds comes out far worse than one a chip
drives, and reflections are part of the result. Where either end may drive, the worse case counts. A bus such as I²C
rests on its resistor when it is disturbed, and is pulled down by a chip when it disturbs others.

To find the worst net of a board, all are ranked by a quick estimate of what their five closest neighbours do together,
and the first 20 are solved. On five of six open boards [36, 37, 39] this gave the worst of the first 150, and on the
sixth one that is 4 % less bad. So the worst net can be missed by a little, and any net can be asked about by name.

| Case | Known answer | Ours |
|---|---|---|
| A matched line, its delay and level | exact | within 0.2 % |
| Near and far end of a long matched pair | the textbook formulas for weak coupling | within 1 % |
| Equal inductive and capacitive coupling, far end | nothing | below 3 % of the near end |
| Neighbours that run in opposite directions | near and far end trade places | within 0.1 % |
| A short track that nothing holds | the divider of its capacitances | within 0.3 % |
| Tracks on two layers between planes, straight above and to the side | finite differences on a grid of 5 µm | capacitances within 1 % |
| The same, disturbing and disturbed traded | the same | within 2 % |
| Cells half as long | the same | within 2 % |
| More distance, as a change and on a board drawn that way | the same | within 5 % |

What it leaves out, and what is assumed:

- Tracks that cross on two layers, branches off the longest way, vias and pads side by side.
- Tracks on two layers of a board where no plane is above or below them. Those side by side on one layer get the guess below.
- Neighbours are solved one at a time and their peaks added up, as if all came at the same moment. That is the worst case.
- 25 Ω inside an output and 5 pF for an input. 3.3 V and 1 ns for a neighbour that no run shows, and 0.3 to 0.6 V at its own speed for half of a fast pair that its name gives away. 12 ns for I²C, the fastest fall its standard allows at 3.3 V in fast mode [38]. 400 mV is what a logic input has to spare.
- Where there is no plane at all, a fixed rough guess of the coupling, on the large side. It says so.
- A symbol that names no outputs gives no hint of what switches. Any pin of such a chip is taken to be one, and the result is then never called more than risky.

### Creepage and clearance (`crates/probio-sim/src/copper/distances.rs`, `insulation.rs`)

A shortest way over a surface is straight except where it touches a corner. So the search goes over copper, the corners
of the board, its cut-outs and its holes without copper, and the straight lines between them that stay on the board. Over
an edge, the side of the board is unrolled into the plane, where the way is straight too. Copper without a net shortens a
way by its own length. A cut-out narrower than 1 mm, or than the figure in KiCad's board setup, does not count.

| Case | Known answer | Ours |
|---|---|---|
| Slot, notch, round cut-out, hole, round pads, copper between, nothing | KiCad 10.0.6 | within 0.03 % |
| 24 random boards with up to four slots and round cut-outs | KiCad 10.0.6 | within 0.0002 mm |
| Eight real boards with isolation | KiCad 10.0.6 | the same to 0.01 mm |
| Over an edge, straight and at an angle | closed form | exact |
| Through a round hole to the other side, three cases | all pairs of 1440 places on its rim | within 0.2 % |

What it leaves out, and what is assumed:

- The distance required. It follows from a standard, the pollution, the material, the altitude and the grade of insulation. The user enters it.
- Copper on inner layers, and ways over or under the body of a part. Solder mask does not count as insulation.
- Through a cut-out to the other side, clearance is the straight line, which is never more than the real way.
- Cut corners of pads count as if they were not cut, which gives a little less than the real distance.
- A part isolates if its class, library or description says so. Its two sides are the left and the right of its symbol, or its units. A capacitor between two circuits that are kept apart does not join them.
- It is a check of a design, not a certificate.

### Side effects of fixes (`crates/probio-sim/src/checks/effects.rs`, `crates/probio-sim/src/copper/patch.rs`)

A fix is applied to a copy of the design, and each check that the change can reach runs before and after it. Only what
got worse is listed: as failing where a limit is passed, and as less margin otherwise. The solvers are those of the
sections above, so their limits hold here as well.

| Change | Breaks or costs | The same without harm |
|---|---|---|
| A wider pair | clearance to its neighbour | the neighbour further away |
| A zone of a supply | the ground under a clock | no clock there |
| A capacitor moved to another chip | the supply impedance where it was | no other chip on that supply |
| Slower edges | the half period of a fast clock | a slow clock |
| A capacitor on the output of an amplifier | its phase margin | 1 pF instead of 1 µF |
| Another value | the voltage limit of a capacitor | a value close to the old one |

What it leaves out: losses in a switch with slower edges, and neighbours beyond the four nearest. Both are named in the
answer, which then says that nothing was found *in what was checked*.

### Vias (`crates/probio-field/src/vias.rs`)

A via is solved as a round body in the board: barrel, pads, and planes with an opening around it. The unknown is the
magnetic field around the barrel on a grid of radius and depth, at every frequency up to 30 GHz. Resonances of what
leads nowhere come out of it, with the load of pads and planes that a quarter-wave formula leaves out.
The planes end at a ring that stands for the ground vias nearby. In a pair it is no further away than the other via,
because the voltage halfway between the two is zero. Vias that are alike are solved once.

| Case | Known answer | Ours |
|---|---|---|
| A piece of coaxial line | 0.880 nH, 0.455 pF without its ends | 0.927 nH, 0.518 pF with its ends |
| Stubs of 0.45, 0.70, 0.97, 1.22 and 1.85 mm, measured [45] | 38, 34.3, 28.3, 23.2 and 16.1 GHz | 38.2, 32.8, 27.4, 23.3 and 16.6 GHz |
| A stub of 2.41 mm, the whole via, measured [45] | 10.9 GHz | 12.8 GHz, 17 % high |
| A quarter-wave formula for the same six | | 1.3 to 2.3 times too high |

What it leaves out, and what is assumed:

- The last stub ends in a pad on the outer layer whose size the source does not give. It is outside of the 10 % that was set as the limit.
- The published values are read from a plot, as the mean over four sizes of opening.
- Openings are taken as round, at the smallest distance on each layer. A via with no plane around it is left out, and the result says so.
- The laminate has one permittivity, the mean of the stackup. Loss of the barrel is left out.
- The way to a pad that the via sits in counts from its layer, without the ball or lead.

### Windows in 3D (`crates/probio-wave`, `crates/probio-sim/src/copper/window.rs`)

Edge elements on prisms: a triangulation of the window is extruded through the layers, so tracks, pads, openings and barrels keep their outlines. The sides, top and bottom let waves out. The equations are factored once at a real frequency, where they are symmetric and positive, and a space of a few solutions gives every other frequency. Loss of the laminate is exact in that space. Loss of copper is taken from the field on its faces, to first order.

| Known answer | Found |
|---|---|
| Box of 20 × 13 × 3 mm, modes at 6.876 and 9.456 GHz | 6.890 and 9.492 GHz |
| Coaxial line, 0.1666 nH/mm, from the difference of two lengths | 0.1674 nH/mm |
| The same with a laminate, capacitance and its loss | 1.5 % and 3 % high |
| Loss of its copper | 6 % low |
| Track over a plane, 49.7 and 83.7 Ω as solved in cross-section | 48.5 and 80.0 Ω |
| Resonance of via stubs of 0.70, 0.966 and 1.85 mm, measured at 34.3, 28.3 and 16.1 GHz (Ippich 2013) | 34.7, 29.2 and 17.4 GHz |
| Pair of vias against the round vias above, share that goes through at 5 and 10 GHz | 0.926 against 0.932, 0.735 against 0.741 |

What a window leaves out: copper of other signals, solder mask, and anything further than 2 mm from the vias. The planes beyond it count as tied together 30 mm away. Its tracks are taken off again as lines, because the path has them already.

### Cables and connectors from files (`crates/probio-field/src/touchstone.rs`, `measured.rs`)

Touchstone files of versions 1 and 2 with two or four ports stand at the far end of a pair, in the same equations as its
tracks. The data are brought to even steps, continued to zero frequency, and turned into an answer in time, from which
every complex frequency follows. Which ports belong together is found from what gets through.

| Case | Known answer | Ours |
|---|---|---|
| A delay of 0.4 ns with 10 % loss, at complex frequencies | exact | within 0.01 |
| Transmission of a filter, measured by a network analyser [42] | the file | within 0.02 up to 4.2 GHz |
| A cable without delay or loss | the eye without it | within 0.02 |
| Damaged, cut short, or not numbers | refused, with the line | passes |

- A file is refused if it returns over 10 % more power than it gets, with the first frequency, or if over 5 % of its answer comes before the signal. Smaller gains are taken for noise of the analyser and removed.
- Nothing gets through above the last frequency of the file. The last quarter of it fades out.
- Mixed-mode files, hybrid parameters and ports with different references are refused.
- A file that can't be used leaves the pair undetermined at best, and never good.

### Drivers and waveforms (`crates/probio-sim/src/ibis/`, `crates/probio-sim/src/copper/swing.rs`, `waveform.rs`)

A driver is read from its IBIS file: tables of current for both transistors and both clamps, and the recorded edges. Two
edges on different loads give the two switching functions, one for each transistor. The ends of a net are nonlinear and
are stepped in time against the linear answer of its tracks.

| Case | Known answer | Ours |
|---|---|---|
| Recorded edges of 207 corners in files of three makers | the file | median 0.22 %, 90 % of them within 1.3 % |
| Two recorded edges, on a load the file does not have | transistor model that made the file | within 0.35 % |
| One recorded edge, on another load | transistor model | up to 8 % |
| First peak of a line without loss | lattice diagram, 4.054 V | 4.070 V |
| Ringing line between nonlinear ends | ngspice | within 100 mV of 3.3 V |

- One corner is 20 % off its file, where the recording starts in the middle of an edge.
- Supply and ground of the chips are ideal, so neither ground bounce nor the coupling of outputs that switch together is counted.
- ECL, series switches and staged drivers are refused. Without a file or a selected setting there is no verdict.
- Only single nets are solved. Differential pairs have their own tool.
- Not compared with a measured board.

### Memory (`crates/probio-sim/src/copper/memory.rs`)

A controller and its memory are found by the nets they share, such as `DQ0` to `DQ7` and `DQS0`. Each net is timed from
pad to pad: its tracks by their own cross-section, its vias by their depth, and the length inside of the packages if the
footprints have it. Data are compared with their strobe, strobes and addresses with their clock.

For DDR3 up to 1600 MT/s and DDR4 up to 2666 MT/s, a pattern with every row of seven bits is written to each data pin,
from the IBIS file of the controller or a usual driver, into the termination of the memory. What is left before and after
the strobe is the margin, less what the data sheet asks for.

| Case | Known answer | Ours |
|---|---|---|
| Microstrip 10 mm longer than its strobe | Hammerstad's formula, 59.5 ps | within 1.8 ps |
| Matched line, bit of 1250 ps | half of the bit less 250 ps: 375 ps | 372 ps |
| The same margin with the net 10 mm longer | less by its delay | within 4 ps |

- Not compared with a measured board, so no verdict is given.
- Writing only. Reading depends on the timing of the controller.
- Crosstalk, noise on the supply and jitter of the strobe are not counted. The error of the controller is, once it is entered.
- DDR5 and LPDDR are compared by delay only.

### Differential pairs (`crates/probio-sim/src/copper/pairs.rs`)

Two nets are a pair if their names say so, and their parts say what it carries or they run side by side for more than
half of the way. Both halves are followed from part to part, through resistors of up to 60 Ω and coupling capacitors, and solved together with
the coupled lines above: once with an edge on each half. The sum is the differential step and what turns into noise
common to both. From the step comes the worst eye by peak distortion analysis [35]: one bit at its best moment, less
the size of every echo of the bits around it.

Loss, coupling, resistors, branches and vias are all solved together, see lines over frequency above.

The limits for USB, PCI Express, SATA, HDMI and MIPI are those of TI [33], for Ethernet those of [34]. A pair outside of them whose eye stays
open is called outside the guidelines, not broken.

| Case | Known answer | Ours |
|---|---|---|
| A straight pair near 90 Ω with matched ends | an open eye, no common noise | over 99 % open, below 0.1 % |
| One half 12 mm longer | about 6.4 % common noise, by the slope of the edge | 5.9 % |
| A resistor of 22 Ω in each half | the length of both parts together | within 0.05 mm |
| Eyes of 18 pairs of three open boards | the former solver in time, without branches | within 0.025 |
| A width that is offered, once tried | the target impedance | within 10 % |

What it leaves out, and what is assumed:

- 75 % open is good and below 50 % fails, and 50 and 25 % from 2.5 Gbit/s up, where receivers take less. These are ours, and no standard. It is no compliance test against the mask of any of them.
- The speed is what is usual for the name: 5 Gbit/s for USB SuperSpeed and PCI Express, 6 for SATA, 5.4 for DisplayPort, 3.4 for HDMI, 2.5 for MIPI. A faster link needs a tool that knows its receiver. For DisplayPort no published limits are used.
- Where tables of [33] differ between chips, the larger number of vias counts.
- Drivers and loads are typical ones: 45 Ω at both ends for USB high speed, 36 Ω and an open input for full speed, 50 Ω for Ethernet and LVDS.
- Connectors, transformers, ESD parts, cables and jitter are not in the eye. The stubs of vias count as a fault only if the eye opens by 5 % of the swing or more without them. A branch counts as open at its end.
- USB on a microcontroller or a serial bridge is taken to be full speed, all other USB high speed, until told otherwise.
36. Antmicro, *Jetson Orin Baseboard*, KiCad files with stackup and net classes. https://github.com/antmicro/jetson-orin-baseboard
37. Antmicro, *SO-DIMM DDR5 Tester*, KiCad files of twelve layers with stackup and net classes. https://github.com/antmicro/sodimm-ddr5-tester
38. NXP, *UM10204 I²C-bus specification and user manual*: fall time in fast mode, at least 20 ns · VDD / 5.5 V. https://www.nxp.com/docs/en/user-guide/UM10204.pdf
39. Antmicro, KiCad files of the *LPDDR4 Test Board*, *Artix DC-SCM*, *Kria K26 Devboard* and *Jetson Nano Baseboard*. https://github.com/antmicro
40. A. Djordjević, D. Tošić, *Causality of circuit and electromagnetic-field models*, 2010, figure 2. https://mtt.etf.bg.ac.rs/Mikrotalasna.Tehnika/Clanci/CAUSAL_ECCSC%202010.pdf
41. L. Simonovich, *Practical method for modeling conductor surface roughness using the cannonball stack principle*, 2015, table 1, figures 10 and 11. https://www.polarinstruments.com/support/si/AP8203.pdf
42. Antmicro, *Signal Integrity Test Board*, Gerber files and network analyser data in gerber2ems. https://github.com/antmicro/gerber2ems
43. Bharath, *Signal and power integrity co-simulation using the multi-layer finite difference method*, thesis, Georgia Institute of Technology, 2009. https://epsilon.ece.gatech.edu/Members/Graduated_students/Dissertations/krishna_b.pdf
44. Odabasioglu, Celik, Pileggi, *PRIMA: passive reduced-order interconnect macromodeling algorithm*, IEEE Transactions on Computer-Aided Design, 1998. https://doi.org/10.1109/43.712097
45. A. Ippich, *Influence of via stub length and antipad size on the insertion loss profile*, figures 4, 13, 17 and 29. https://www.electronics.org/system/files/technical_resource/E2%26S18_02.pdf
