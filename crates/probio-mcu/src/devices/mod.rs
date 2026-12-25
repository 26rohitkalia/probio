//! Chips that answer a program: shift registers, memories, clocks, converters, sensors, displays.
//!
//! They hear what is on their pins in the circuit and answer there, bit by bit as the real ones do.
//! So a wrong address, a missing pull-up or a swapped wire has the effect it has on a real board.
//! What a sensor measures is a setting, unless it is a voltage: that comes from the circuit.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap
)]

mod i2c;
mod logic;
mod sensors;
mod spi;
mod wire;

use std::collections::BTreeMap;
use std::fmt::Debug;

use serde::{Deserialize, Serialize};

use crate::McuPinDrive;

/// A device in a circuit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceSpec {
    /// `U3`, or `U3A` for one of several alike in a chip.
    pub reference: String,
    /// The part number: `24LC256`.
    pub part: String,
    /// The name and the SPICE node of each pin that is connected. Names are in capitals, with a `~`
    /// in front if the symbol has a line over it.
    pub pins: Vec<(String, String)>,
    /// What it measures, by the names in `DeviceState::senses`.
    #[serde(default)]
    pub settings: BTreeMap<String, f64>,
}

/// Something a sensor measures that is not in the circuit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sense {
    /// As written in `Sim.Params`: `temp=25`.
    pub key: String,
    pub name: String,
    pub unit: String,
    pub value: f64,
    pub min: f64,
    pub max: f64,
}

/// A picture of one bit per dot, rows from the top, each starting with its leftmost dot in the
/// highest bit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Screen {
    pub width: u32,
    pub height: u32,
    /// Two hexadecimal digits for eight dots.
    pub dots: String,
}

/// What a device did in a run, and has in it at the end.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeviceState {
    pub reference: String,
    pub part: String,
    /// `("Time", "12:00:03")`
    pub facts: Vec<(String, String)>,
    pub senses: Vec<Sense>,
    pub screen: Option<Screen>,
    /// Red, green and blue from 0 to 255.
    pub color: Option<[u8; 3]>,
    /// On I²C: its own address, how often it was called, and other addresses that were called.
    pub address: Option<u8>,
    pub calls: u32,
    pub other_addresses: Vec<u8>,
    /// It has a supply.
    pub powered: bool,
}

/// What a chip does with one of its pins.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Out {
    Open,
    High,
    Low,
    /// Through so many ohms to the supply.
    PullUp(f64),
    /// So many volts above its ground.
    Volts(f64),
}

/// The pins of a chip and what is on them.
#[derive(Debug, Clone)]
struct Io {
    names: Vec<String>,
    nodes: Vec<String>,
    volts: Vec<f64>,
    high: Vec<bool>,
    out: Vec<Out>,
    supply: Option<usize>,
    ground: Option<usize>,
    now: f64,
    /// Changes that will happen by themselves, in the order of time.
    soon: Vec<(f64, usize, Out)>,
    changed: bool,
    /// The pins with the clocks first: what changes together with a clock changes after it.
    order: Vec<usize>,
    /// The wire it can live from without a supply, what it got there, and when.
    feeds_from: Pin,
    stored: (f64, f64),
}

type Pin = Option<usize>;

impl Io {
    /// The first of these names that the chip has. A line over it doesn't matter unless asked for.
    fn pin(&self, names: &[&str]) -> Pin {
        names.iter().find_map(|n| {
            let at = |name: &str| self.names.iter().position(|p| p == name);
            at(n).or_else(|| at(&format!("~{n}")))
        })
    }

    /// `D0`, `D1`, ... under the first of these letters that has any.
    fn row<const N: usize>(&self, letters: &[&str]) -> [Pin; N] {
        let row = |l: &str| std::array::from_fn(|k| self.pin(&[&format!("{l}{k}")]));
        letters
            .iter()
            .map(|l| row(l))
            .find(|r: &[Pin; N]| r.iter().any(Option::is_some))
            .unwrap_or([None; N])
    }

    fn supply_volts(&self) -> f64 {
        let at = |p: Pin| p.map_or(0.0, |p| self.volts[p]);
        (at(self.supply) - at(self.ground)).max(self.stored.0)
    }

    /// A little capacitor in the chip keeps it going while the wire is low.
    fn store(&mut self) {
        let wire = self.volts_at(self.feeds_from);
        if wire >= LEAST_SUPPLY_V {
            self.stored = (wire, self.now);
        } else if self.now - self.stored.1 > STORE_LASTS_S {
            self.stored.0 = 0.0;
        }
    }

    /// Above its own ground.
    fn volts_at(&self, pin: Pin) -> f64 {
        let ground = self.ground.map_or(0.0, |p| self.volts[p]);
        pin.map_or(0.0, |p| self.volts[p] - ground)
    }

    /// The level of a pin, or `open` if nothing is connected to it.
    fn is_high(&self, pin: Pin, open: bool) -> bool {
        pin.map_or(open, |p| self.high[p])
    }

    fn put(&mut self, pin: Pin, out: Out) {
        if let Some(p) = pin {
            self.soon.retain(|(_, q, _)| *q != p);
            if self.out[p] != out {
                self.out[p] = out;
                self.changed = true;
            }
        }
    }

    fn level(&mut self, pin: Pin, high: bool) {
        self.put(pin, if high { Out::High } else { Out::Low });
    }

    fn put_later(&mut self, after: f64, pin: Pin, out: Out) {
        if let Some(p) = pin {
            let t = self.now + after;
            let at = self.soon.partition_point(|(u, ..)| *u <= t);
            self.soon.insert(at, (t, p, out));
        }
    }

    fn let_go(&mut self) {
        self.soon.clear();
        for p in 0..self.out.len() {
            self.put(Some(p), Out::Open);
        }
    }

    /// The address that three pins choose.
    fn strapped(&self, pins: &[Pin]) -> u8 {
        (0..)
            .zip(pins)
            .map(|(k, p)| u8::from(self.is_high(*p, false)) << k)
            .sum()
    }

    /// A pin that chooses between four addresses by what it is wired to: ground, the supply, the
    /// data or the clock.
    fn wired_to(&self, pin: Pin, data: Pin, clock: Pin) -> u8 {
        let node = |p: Pin| p.map(|p| &self.nodes[p]);
        if node(pin).is_none() {
            0
        } else if node(pin) == node(data) {
            2
        } else if node(pin) == node(clock) {
            3
        } else {
            u8::from(self.is_high(pin, false))
        }
    }
}

/// What makes one kind of chip different from the others.
trait Chip: Debug + Send {
    /// It gets its supply.
    fn start(&mut self, io: &mut Io);
    /// The level of a pin changed.
    fn edge(&mut self, io: &mut Io, pin: usize, up: bool);
    /// Time has passed or a voltage has changed.
    fn wake(&mut self, _io: &mut Io) {}
    fn describe(&self, _io: &Io, _state: &mut DeviceState) {}
    /// What it measures changed.
    fn sense(&mut self, _settings: &Settings) {}
    /// A wire that also powers it.
    fn feeds_from(&self) -> Pin {
        None
    }
    fn boxed(&self) -> Box<dyn Chip>;
}

/// Makes a chip, once its pins are known.
type Make = fn(&Io, &str, &Settings) -> Box<dyn Chip>;

/// What a sensor measures: the values that were set, or else ordinary ones.
#[derive(Debug, Clone)]
struct Settings(Vec<Sense>);

impl Settings {
    fn of(&self, key: &str) -> f64 {
        self.0
            .iter()
            .find(|s| s.key == key)
            .map_or(0.0, |s| s.value)
    }
}

/// Key, name, unit, usual value, least and most.
type Measured = (&'static str, &'static str, &'static str, f64, f64, f64);

const TEMPERATURE: Measured = ("temp", "Temperature", "°C", 25.0, -40.0, 125.0);
const HUMIDITY: Measured = ("humidity", "Humidity", "%", 50.0, 0.0, 100.0);

struct Kind {
    make: Make,
    measures: &'static [Measured],
    about: &'static str,
}

fn kind_of(part: &str, pins: &[&str]) -> Option<Kind> {
    let up = part.to_ascii_uppercase();
    let has = |name: &str| pins.iter().any(|p| p.trim_start_matches('~') == name);
    let kind = |make: Make, about: &'static str| {
        Some(Kind {
            make,
            measures: &[],
            about,
        })
    };
    if let Some(found) = logic::kind_of(&up, &has) {
        return kind(found, "");
    }
    let on_i2c = has("SDA") || has("SDI");
    spi::kind_of(&up, &has)
        .or_else(|| wire::kind_of(&up, &has))
        .or_else(|| sensors::kind_of(&up).filter(|_| on_i2c))
        .or_else(|| i2c::kind_of(&up).filter(|_| on_i2c))
}

/// What to know about how a part is simulated, if it is one of these devices. The names of its pins
/// are those of a `DeviceSpec`.
#[must_use]
pub fn device_note(part: &str, pins: &[&str]) -> Option<&'static str> {
    kind_of(part, pins).map(|k| k.about)
}

/// Whether a chip ever puts anything on a pin of this name. Supplies and plain inputs need nothing
/// in the circuit to do so.
#[must_use]
pub fn device_drives(pin: &str) -> bool {
    let name = pin.trim_start_matches('~');
    let numbered = |letters: &[&str]| {
        letters.iter().any(|l| {
            name.strip_prefix(l)
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
    };
    let input = [
        "SCL", "SCK", "CLK", "SCLK", "CP", "SRCLK", "RCLK", "SHCP", "STCP", "CS", "CS/SHDN",
        "LOAD", "LDAC", "SHDN", "DIN", "MOSI", "WP", "WC", "HOLD", "ADDR", "SA0", "OE", "SRCLR",
        "SER", "DS", "DSA", "DSB", "MR", "CLR", "RESET", "PL", "CE", "LE", "C", "D", "S", "R",
        "CKEN", "CP0", "CP1", "VREF", "VREFA", "VREFB", "IN+", "IN-", "INA+", "INA-", "INB+",
        "INB-", "T+", "T-", "RATE", "PDSCK", "CSB", "VBAT", "NC", "EP", "PAD", "EXTCLK", "ISET",
    ];
    !(SUPPLIES.contains(&name)
        || GROUNDS.contains(&name)
        || input.contains(&name)
        || numbered(&["A", "E", "D", "AD", "ADD", "CH", "AIN", "SEG", "DIG"]))
}

/// The quantities a part measures, with the usual values.
#[must_use]
pub fn device_senses(part: &str, pins: &[&str], set: &BTreeMap<String, f64>) -> Vec<Sense> {
    let measures = kind_of(part, pins).map_or(&[] as &[Measured], |k| k.measures);
    measures
        .iter()
        .map(|&(key, name, unit, usual, min, max)| Sense {
            key: key.to_string(),
            name: name.to_string(),
            unit: unit.to_string(),
            value: set.get(key).map_or(usual, |v| v.clamp(min, max)),
            min,
            max,
        })
        .collect()
}

const SUPPLIES: &[&str] = &[
    "VCC", "VDD", "V+", "VDDIO", "VS", "+VS", "VLOGIC", "DVDD", "AVDD", "VIN", "3V3", "VDD/VREF",
];
const GROUNDS: &[&str] = &["GND", "VSS", "DGND", "AGND", "AVSS", "VS-", "PAD/VSS"];

/// Below this a chip is off.
const LEAST_SUPPLY_V: f64 = 1.5;

/// How long a chip that lives from its data wire goes on without it.
const STORE_LASTS_S: f64 = 5e-3;

/// A device, run along with the circuit.
#[derive(Debug)]
pub struct Device {
    reference: String,
    part: String,
    io: Io,
    chip: Box<dyn Chip>,
    /// As it was made.
    new_chip: Box<dyn Chip>,
    on: bool,
    senses: Settings,
}

impl Clone for Device {
    fn clone(&self) -> Self {
        Self {
            reference: self.reference.clone(),
            part: self.part.clone(),
            io: self.io.clone(),
            chip: self.chip.boxed(),
            new_chip: self.new_chip.boxed(),
            on: self.on,
            senses: self.senses.clone(),
        }
    }
}

impl Device {
    /// None for a part that is not known.
    #[must_use]
    pub fn new(spec: &DeviceSpec) -> Option<Self> {
        let names: Vec<&str> = spec.pins.iter().map(|(n, _)| n.as_str()).collect();
        let kind = kind_of(&spec.part, &names)?;
        let count = names.len();
        let first = |known: &[&str]| known.iter().find_map(|k| names.iter().position(|n| n == k));
        let clocks = [
            "SCL", "SCK", "CLK", "SCLK", "CP", "C", "SRCLK", "SHCP", "CP0", "PDSCK",
        ];
        let mut order: Vec<usize> = (0..count).collect();
        order.sort_by_key(|p| !clocks.contains(&names[*p]));
        let mut io = Io {
            order,
            supply: first(SUPPLIES),
            ground: first(GROUNDS),
            names: names.iter().map(ToString::to_string).collect(),
            nodes: spec.pins.iter().map(|(_, n)| n.clone()).collect(),
            volts: vec![0.0; count],
            high: vec![false; count],
            out: vec![Out::Open; count],
            now: 0.0,
            soon: Vec::new(),
            changed: false,
            feeds_from: None,
            stored: (0.0, 0.0),
        };
        let senses = Settings(device_senses(&spec.part, &names, &spec.settings));
        let new_chip = (kind.make)(&io, &spec.part.to_ascii_uppercase(), &senses);
        io.feeds_from = new_chip.feeds_from();
        Some(Self {
            reference: spec.reference.clone(),
            part: spec.part.clone(),
            chip: new_chip.boxed(),
            new_chip,
            io,
            on: false,
            senses,
        })
    }

    /// As before the first moment, for another run.
    pub fn reset(&mut self) {
        self.chip = self.new_chip.boxed();
        let count = self.io.volts.len();
        self.io.volts = vec![0.0; count];
        self.io.high = vec![false; count];
        self.io.out = vec![Out::Open; count];
        self.io.now = 0.0;
        self.io.soon.clear();
        self.io.changed = false;
        self.io.stored = (0.0, 0.0);
        self.on = false;
    }

    /// Other things to measure from now on.
    pub fn set_senses(&mut self, settings: &BTreeMap<String, f64>) {
        let names: Vec<&str> = self.io.names.iter().map(String::as_str).collect();
        let senses = Settings(device_senses(&self.part, &names, settings));
        if senses.0 != self.senses.0 {
            self.chip.sense(&senses);
            self.new_chip.sense(&senses);
            self.senses = senses;
        }
    }

    /// The voltage of a pin, by its place in the `DeviceSpec`.
    pub fn set_volts(&mut self, pin: usize, volts: f64) {
        if let Some(v) = self.io.volts.get_mut(pin) {
            *v = volts;
        }
    }

    /// Settle the time up to `t`, with the voltages that were set.
    pub fn advance_to(&mut self, t: f64) {
        let io = &mut self.io;
        io.changed = false;
        io.now = io.now.max(t);
        let due = io.soon.partition_point(|(u, ..)| *u <= t + 1e-12);
        for (_, pin, out) in io.soon.drain(..due).collect::<Vec<_>>() {
            io.changed |= io.out[pin] != out;
            io.out[pin] = out;
        }
        if io.feeds_from.is_some() {
            io.store();
        }
        let supply = io.supply_volts();
        if supply < LEAST_SUPPLY_V {
            if self.on {
                self.on = false;
                io.let_go();
            }
            return;
        }
        let level = |volts: f64, before: bool| volts > supply * if before { 0.45 } else { 0.55 };
        if !self.on {
            self.on = true;
            for p in 0..io.volts.len() {
                io.high[p] = level(io.volts_at(Some(p)), false);
            }
            self.chip.start(io);
        }
        for k in 0..io.order.len() {
            let p = io.order[k];
            let now = level(io.volts_at(Some(p)), io.high[p]);
            if now != io.high[p] {
                io.high[p] = now;
                self.chip.edge(io, p, now);
            }
        }
        self.chip.wake(io);
    }

    /// What it does with a pin at a time that is not settled yet.
    #[must_use]
    pub fn drive(&self, pin: usize, t: f64) -> McuPinDrive {
        let io = &self.io;
        let out = io
            .soon
            .iter()
            .rfind(|(u, p, _)| *p == pin && *u < t)
            .map(|(.., out)| *out)
            .or_else(|| io.out.get(pin).copied())
            .unwrap_or(Out::Open);
        let ground = io.ground.map_or(0.0, |p| io.volts[p]);
        let supply = ground + io.supply_volts();
        let (voltage_v, conductance_s, mode_tag) = match out {
            Out::Open => (ground, 1e-9, "Z"),
            Out::High => (supply, 1.0 / 45.0, "H"),
            Out::Low => (ground, 1.0 / 45.0, "L"),
            Out::PullUp(ohms) => (supply, 1.0 / ohms, "PU"),
            Out::Volts(v) => (ground + v, 1.0, "A"),
        };
        McuPinDrive {
            voltage_v,
            conductance_s,
            mode_tag,
        }
    }

    /// How long a step from now may be, so that a change is at its start: `edge` right after one.
    #[must_use]
    pub fn step(&self, step: f64, edge: f64) -> f64 {
        if self.io.changed {
            return step.min(edge);
        }
        match self.io.soon.first() {
            Some((t, ..)) if *t < self.io.now + step => (t - self.io.now).max(edge / 8.0),
            _ => step,
        }
    }

    #[must_use]
    pub const fn time_s(&self) -> f64 {
        self.io.now
    }

    #[must_use]
    pub fn state(&self) -> DeviceState {
        let mut state = DeviceState {
            reference: self.reference.clone(),
            part: self.part.clone(),
            senses: self.senses.0.clone(),
            powered: self.on,
            ..DeviceState::default()
        };
        if self.on {
            self.chip.describe(&self.io, &mut state);
        }
        state
    }
}

/// CRC-8 as Dallas (`reflected`) and Sensirion use it.
fn crc8(bytes: &[u8], reflected: bool) -> u8 {
    bytes
        .iter()
        .fold(if reflected { 0 } else { 0xFF }, |crc: u8, b| {
            (0..8).fold(crc ^ b, |c, _| {
                if reflected {
                    c >> 1 ^ if c & 1 != 0 { 0x8C } else { 0 }
                } else {
                    c << 1 ^ if c & 0x80 != 0 { 0x31 } else { 0 }
                }
            })
        })
}
