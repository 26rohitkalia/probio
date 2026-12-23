//! Pure double-precision (`f64`) electrical domain types, Data-Oriented Design (DOD)
//! typed entity IDs, engineering value parser/formatter, streaming SPICE `.raw` reader,
//! expression engine, and DSP analytics for Probio.

pub mod calculators;
pub mod dsp;
pub mod expr;
pub mod signal;
pub mod value;

use serde::{Deserialize, Serialize};

/// Strongly typed arena index for a schematic component.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ComponentId(pub u32);

/// Strongly typed arena index for a logical electrical net.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NetId(pub u32);

/// Strongly typed arena index for a schematic wire segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WireId(pub u32);

/// Strongly typed arena index for a component pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PinId(pub u32);

/// Strongly typed arena index for a simulation waveform trace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TraceId(pub u32);

/// Fundamental physical units tracked across expressions, waveforms, and measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Unit {
    Dimensionless,
    Volt,
    Ampere,
    Watt,
    Ohm,
    Farad,
    Henry,
    Second,
    Hertz,
    Decibel,
    Degree,
    Celsius,
    Joule,
    Tesla,
    AmperePerMeter,
    Percent,
}

impl Unit {
    /// Canonical Unicode unit symbol for Probium UI typography.
    #[must_use]
    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Dimensionless => "",
            Self::Volt => "V",
            Self::Ampere => "A",
            Self::Watt => "W",
            Self::Ohm => "\u{2126}", // Ω
            Self::Farad => "F",
            Self::Henry => "H",
            Self::Second => "s",
            Self::Hertz => "Hz",
            Self::Decibel => "dB",
            Self::Degree => "\u{00B0}",
            Self::Celsius => "\u{00B0}C",
            Self::Joule => "J",
            Self::Tesla => "T",
            Self::AmperePerMeter => "A/m",
            Self::Percent => "%",
        }
    }

    /// Infer physical unit from a SPICE vector name or type descriptor.
    #[must_use]
    pub fn infer_from_spice(name: &str, kind: &str) -> Self {
        let k = kind.to_ascii_lowercase();
        let n = name.to_ascii_lowercase();
        if k.contains("time") || n == "time" {
            Self::Second
        } else if k.contains("freq") || n == "frequency" {
            Self::Hertz
        } else if k.contains("volt") || n.starts_with("v(") {
            Self::Volt
        } else if k.contains("curr") || n.starts_with("i(") || n.ends_with("#branch") {
            Self::Ampere
        } else if k.contains("power") || n.starts_with("p(") {
            Self::Watt
        } else if k.contains("temp") || n.starts_with("tj(") {
            Self::Celsius
        } else if k.contains("impedance") || n.starts_with("z(") {
            Self::Ohm
        } else {
            Self::Dimensionless
        }
    }
}

pub use signal::{decimate_envelope, EnvelopeBucket};
