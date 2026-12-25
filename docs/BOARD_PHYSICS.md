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

Each is merged on its own, once it passes.

| # | Step | Method | Done when |
|---|---|---|---|
| 1 | Instruments by discipline | | names and menu agree |
| 2 | Field engine: resistance, inductance, capacitance of real copper; “Ideal / Board” switch | PEEC on a uniform grid with FFT [1, 2] | agrees with closed forms, FastHenry and published measurements |
| 3 | Switching: loop inductance, ringing, peak voltage, which copper causes it | step 2 on the loop alone, a damped LC with a finite edge | loop inductance of published layouts |
| 4 | Supply impedance on real planes, and the fewest capacitors that meet a target | step 2 with a loop for each capacitor, greedy search with removal | spreading inductance between planes [9], what ceramics keep at voltage [7, 8], step 2 |
| 5 | Heat: Joule heating and copper resistance solved together, vias, layers; core loss of real materials | finite volumes, iGSE [4] | closed forms, IPC-2152 trends, packages on the JEDEC board [11 to 14], measured core loss |
| 6 | Yield: what causes the spread, probability of failure with its confidence | low-discrepancy sampling, variance-based sensitivity | distributions with a known answer |
| 7 | EMC: the most that board and cables can radiate, and the net to blame | common-mode models [5] | the published examples |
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

- What a ceramic keeps at its voltage is a fit to stored energy per volume over the parts above, given as a range
  that covers makers. The worst of the least, a middle and the most counts. Without a case or a voltage the printed
  value is used.
- The part that feeds the supply is taken for 20 mΩ and 100 nH. If this decides, the report says so and calls it
  risky at most.
- Up to twelve capacitors within 35 mm are solved. Those further away are estimated and marked.
- The capacitance between planes is one capacitor at the chip. Resonances of planes, from a few hundred megahertz on
  boards of 10 cm, are not in it, which is why 50 MHz is the usual limit.
- Judged from 100 kHz. Below that it is up to the control loop of the regulator.
- Spare capacitors are spare for this chip only, and the report says so.

Capacitors to add are 0603, put next to supply pins on a copy of the board where there is room, and solved with
the rest. Nothing is written to KiCad.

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

Vias, copper and wider tracks that it suggests are put on a copy of the board, away from other nets, and solved again.
Only what helps by 5 % of the warming is shown. Nothing is written to KiCad.
