//! Out-of-process `libngspice` C-FFI worker binary.
//! Isolates native SPICE engine execution from `probio-desktop` so C faults never crash the UI.

fn main() {
    println!("probio-sim-worker {} ready", env!("CARGO_PKG_VERSION"));
}
