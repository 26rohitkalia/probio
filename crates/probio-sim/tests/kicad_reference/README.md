Circuits that use every simulation part and setting KiCad offers, with the SPICE netlist KiCad 10
itself writes for each (`kicad-cli sch export netlist --format spice`). `tests/kicad_reference.rs` runs
KiCad's netlist and Probio's side by side and compares every named voltage.

`parts.cir` has KiCad's op-amp library pasted in place of the path to it.
