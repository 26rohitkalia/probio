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
| 3 | Switching: loop inductance, ringing, peak voltage, which copper causes it | step 2 as a network in ngspice | loop inductance of published layouts |
| 4 | Supply impedance on real planes, and the fewest capacitors that meet a target | multilayer finite differences [3], greedy search with removal | plane resonances, spreading inductance, step 2 |
| 5 | Heat: Joule heating and copper resistance solved together, vias, layers; core loss of real materials | finite volumes, iGSE [4] | closed forms, IPC-2152 trends, published via arrays, MagNet |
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

## Validation record

Filled in as each step lands.
