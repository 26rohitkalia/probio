//! What the copper of a printed circuit board does to the currents in it.
//!
//! Lengths are in millimetres, inductances in nanohenries, capacitances in picofarads and
//! resistances in ohms. The board is flat: `x` and `y` lie in it and `z` is the depth from its top.
//!
//! The methods and how well they agree with known answers are in `docs/BOARD_PHYSICS.md`.

#![allow(clippy::cast_precision_loss)]

pub mod capacitance;
pub mod convolution;
pub mod kernel;
pub mod lines;
pub mod measured;
mod modes;
pub mod network;
pub mod peec;
pub mod planes;
pub mod ports;
pub mod raster;
pub mod touchstone;
pub mod vias;
pub mod waves;

pub use rustfft::num_complex::Complex64;

pub type Point = [f64; 2];

/// Copper at 25 °C, in ohm-millimetres. Plated copper is a little worse than the textbook figure.
pub const COPPER_OHM_MM: f64 = 1.75e-5;
/// µ₀ / 4π in nanohenries per millimetre.
pub const NH_PER_MM: f64 = 0.1;

/// Workers for the parts that can be shared out. Four is where memory, not arithmetic, sets the pace.
#[must_use]
pub(crate) fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().clamp(1, 4))
}
