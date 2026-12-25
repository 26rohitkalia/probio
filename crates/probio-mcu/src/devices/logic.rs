//! Logic that remembers: flip-flops, latches, shift registers and counters.

use super::{Chip, DeviceState, Io, Make, Out, Pin};

pub(super) fn kind_of(up: &str, has: &dyn Fn(&str) -> bool) -> Option<Make> {
    let number = |n: &str| {
        // `74HC595`, `SN74AHCT595`, `CD4017BE`, `74HC4017`
        up.find(n).is_some_and(|at| {
            let (before, after) = (&up[..at], &up[at + n.len()..]);
            !after.starts_with(|c: char| c.is_ascii_digit())
                && (before.contains("74") || (n.starts_with("40") && before.len() <= 3))
                && !before.ends_with(|c: char| c.is_ascii_digit() && !before.ends_with("74"))
        })
    };
    if number("595") && has("SER") {
        Some(|io, _, _| Box::new(ShiftOut::new(io)))
    } else if number("165") {
        Some(|io, _, _| Box::new(ShiftIn::new(io)))
    } else if number("164") {
        Some(|io, _, _| Box::new(Shift164::new(io)))
    } else if (up.starts_with("74") || up.starts_with("SN74"))
        && up.trim_end_matches(char::is_alphabetic).ends_with("74")
        && has("D")
        || number("4013")
    {
        Some(|io, _, _| Box::new(FlipFlop::new(io)))
    } else if ["273", "373", "374", "573", "574"]
        .iter()
        .any(|n| number(n))
    {
        Some(|io, _, _| Box::new(Register::new(io)))
    } else if number("4017") {
        Some(|io, _, _| Box::new(Decade::new(io)))
    } else if number("4020") || number("4040") || number("4060") {
        Some(|io, up, _| Box::new(Ripple::new(io, up.contains("4060"))))
    } else {
        None
    }
}

fn bits(pins: &[Pin], io: &Io) -> u8 {
    io.strapped(pins)
}

fn show(io: &mut Io, pins: &[Pin], value: u8, enabled: bool) {
    for (k, pin) in pins.iter().enumerate() {
        if enabled {
            io.level(*pin, value >> k & 1 == 1);
        } else {
            io.put(*pin, Out::Open);
        }
    }
}

fn fact(state: &mut DeviceState, name: &str, value: String) {
    state.facts.push((name.to_string(), value));
}

/// 74x595: serial in, eight outputs behind a latch.
#[derive(Debug, Clone)]
struct ShiftOut {
    data: Pin,
    clock: Pin,
    latch: Pin,
    clear: Pin,
    enable: Pin,
    out: [Pin; 8],
    next: Pin,
    shift: u8,
    held: u8,
}

impl ShiftOut {
    fn new(io: &Io) -> Self {
        Self {
            data: io.pin(&["SER", "DS"]),
            clock: io.pin(&["SRCLK", "SHCP"]),
            latch: io.pin(&["RCLK", "STCP"]),
            clear: io.pin(&["SRCLR", "MR"]),
            enable: io.pin(&["OE"]),
            out: std::array::from_fn(|k| io.pin(&[&format!("Q{}", (b'A' + k as u8) as char)])),
            next: io.pin(&["QH'", "Q7S"]),
            shift: 0,
            held: 0,
        }
    }

    fn settle(&self, io: &mut Io) {
        let enabled = !io.is_high(self.enable, true);
        show(io, &self.out, self.held, enabled);
        io.level(self.next, self.shift & 0x80 != 0);
    }
}

impl Chip for ShiftOut {
    fn start(&mut self, io: &mut Io) {
        self.settle(io);
    }

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        let clear = !io.is_high(self.clear, true);
        if up && Some(pin) == self.latch {
            self.held = self.shift;
        }
        if clear {
            self.shift = 0;
        } else if up && Some(pin) == self.clock {
            self.shift = self.shift << 1 | u8::from(io.is_high(self.data, false));
        }
        self.settle(io);
    }

    fn describe(&self, _io: &Io, state: &mut DeviceState) {
        fact(state, "Outputs, H to A", format!("{:08b}", self.held));
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

/// 74x165: eight inputs, serial out.
#[derive(Debug, Clone)]
struct ShiftIn {
    load: Pin,
    clock: Pin,
    inhibit: Pin,
    data: Pin,
    inputs: [Pin; 8],
    out: Pin,
    inverted: Pin,
    shift: u8,
}

impl ShiftIn {
    fn new(io: &Io) -> Self {
        let exact = |name: &str| io.names.iter().position(|n| n == name);
        Self {
            load: io.pin(&["PL", "SH/LD"]),
            clock: io.pin(&["CP", "CLK"]),
            inhibit: io.pin(&["CE", "CLKINH"]),
            data: io.pin(&["DS", "SER"]),
            inputs: io.row(&["D"]),
            out: exact("Q7").or_else(|| exact("QH")),
            inverted: exact("~Q7").or_else(|| exact("~QH")),
            shift: 0,
        }
    }

    fn settle(&mut self, io: &mut Io) {
        if !io.is_high(self.load, true) {
            self.shift = bits(&self.inputs, io);
        }
        io.level(self.out, self.shift & 0x80 != 0);
        io.level(self.inverted, self.shift & 0x80 == 0);
    }
}

impl Chip for ShiftIn {
    fn start(&mut self, io: &mut Io) {
        self.settle(io);
    }

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        let clocked = Some(pin) == self.clock && !io.is_high(self.inhibit, false)
            || Some(pin) == self.inhibit && io.is_high(self.clock, false);
        if up && clocked && io.is_high(self.load, true) {
            self.shift = self.shift << 1 | u8::from(io.is_high(self.data, false));
        }
        self.settle(io);
    }

    fn describe(&self, io: &Io, state: &mut DeviceState) {
        let inputs = bits(&self.inputs, io);
        fact(state, "Inputs, 7 to 0", format!("{inputs:08b}"));
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

/// 74x164: serial in, eight outputs that follow at once.
#[derive(Debug, Clone)]
struct Shift164 {
    data: [Pin; 2],
    clock: Pin,
    clear: Pin,
    out: [Pin; 8],
    shift: u8,
}

impl Shift164 {
    fn new(io: &Io) -> Self {
        Self {
            data: [io.pin(&["DSA", "A"]), io.pin(&["DSB", "B"])],
            clock: io.pin(&["CP", "CLK"]),
            clear: io.pin(&["MR", "CLR"]),
            out: io.row(&["Q"]),
            shift: 0,
        }
    }
}

impl Chip for Shift164 {
    fn start(&mut self, io: &mut Io) {
        show(io, &self.out, self.shift, true);
    }

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if !io.is_high(self.clear, true) {
            self.shift = 0;
        } else if up && Some(pin) == self.clock {
            let bit = self.data.iter().all(|d| io.is_high(*d, true));
            self.shift = self.shift << 1 | u8::from(bit);
        }
        show(io, &self.out, self.shift, true);
    }

    fn describe(&self, _io: &Io, state: &mut DeviceState) {
        fact(state, "Outputs, 7 to 0", format!("{:08b}", self.shift));
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

/// One half of a 74x74 or a 4013.
#[derive(Debug, Clone)]
struct FlipFlop {
    data: Pin,
    clock: Pin,
    set: Pin,
    reset: Pin,
    /// The level at which those two act.
    acts_high: bool,
    out: [Pin; 2],
    held: bool,
}

impl FlipFlop {
    fn new(io: &Io) -> Self {
        let exact = |name: &str| io.names.iter().position(|n| n == name);
        Self {
            data: io.pin(&["D"]),
            clock: io.pin(&["C", "CP", "CLK"]),
            set: io.pin(&["S", "PRE", "SD"]),
            reset: io.pin(&["R", "CLR", "RD"]),
            acts_high: exact("R").is_some(),
            out: [exact("Q"), exact("~Q")],
            held: false,
        }
    }

    fn settle(&mut self, io: &mut Io) {
        let acts = |pin| io.is_high(pin, !self.acts_high) == self.acts_high;
        let (set, reset) = (acts(self.set), acts(self.reset));
        if set || reset {
            self.held = set;
        }
        io.level(self.out[0], self.held);
        io.level(self.out[1], if set && reset { true } else { !self.held });
    }
}

impl Chip for FlipFlop {
    fn start(&mut self, io: &mut Io) {
        self.settle(io);
    }

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if up && Some(pin) == self.clock {
            self.held = io.is_high(self.data, false);
        }
        self.settle(io);
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

/// 74x273, 373, 374, 573 and 574: eight bits, taken over at an edge or while a pin is high.
#[derive(Debug, Clone)]
struct Register {
    clock: Pin,
    /// It follows its inputs while this is high.
    follow: Pin,
    clear: Pin,
    enable: Pin,
    inputs: [Pin; 8],
    out: [Pin; 8],
    held: u8,
}

impl Register {
    fn new(io: &Io) -> Self {
        Self {
            clock: io.pin(&["CP", "CLK"]),
            follow: io.pin(&["LE", "LOAD"]),
            clear: io.pin(&["MR", "CLR"]),
            enable: io.pin(&["OE"]),
            inputs: io.row(&["D"]),
            out: io.row(&["Q", "O"]),
            held: 0,
        }
    }

    fn settle(&mut self, io: &mut Io) {
        if !io.is_high(self.clear, true) {
            self.held = 0;
        } else if io.is_high(self.follow, false) {
            self.held = bits(&self.inputs, io);
        }
        let enabled = self.enable.is_none() || !io.is_high(self.enable, true);
        show(io, &self.out, self.held, enabled);
    }
}

impl Chip for Register {
    fn start(&mut self, io: &mut Io) {
        self.settle(io);
    }

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if up && Some(pin) == self.clock {
            self.held = bits(&self.inputs, io);
        }
        self.settle(io);
    }

    fn describe(&self, _io: &Io, state: &mut DeviceState) {
        fact(state, "Holds, 7 to 0", format!("{:08b}", self.held));
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

/// 4017: one output of ten.
#[derive(Debug, Clone)]
struct Decade {
    clock: Pin,
    inhibit: Pin,
    reset: Pin,
    out: [Pin; 10],
    carry: Pin,
    count: usize,
}

impl Decade {
    fn new(io: &Io) -> Self {
        Self {
            clock: io.pin(&["CLK", "CP0"]),
            inhibit: io.pin(&["CKEN", "CP1"]),
            reset: io.pin(&["RESET", "MR"]),
            out: io.row(&["Q"]),
            carry: io.pin(&["COUT", "CO"]),
            count: 0,
        }
    }

    fn settle(&mut self, io: &mut Io) {
        if io.is_high(self.reset, false) {
            self.count = 0;
        }
        for (k, pin) in self.out.iter().enumerate() {
            io.level(*pin, k == self.count);
        }
        io.level(self.carry, self.count < 5);
    }
}

impl Chip for Decade {
    fn start(&mut self, io: &mut Io) {
        self.settle(io);
    }

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        let counts = up && Some(pin) == self.clock && !io.is_high(self.inhibit, false)
            || !up && Some(pin) == self.inhibit && io.is_high(self.clock, false);
        if counts {
            self.count = (self.count + 1) % 10;
        }
        self.settle(io);
    }

    fn describe(&self, _io: &Io, state: &mut DeviceState) {
        fact(state, "Count", self.count.to_string());
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

/// 4020, 4040 and 4060: a chain of dividers by two.
#[derive(Debug, Clone)]
struct Ripple {
    clock: Pin,
    reset: Pin,
    /// The two outputs of the oscillator in a 4060: the clock inverted, and as it is.
    oscillator: [Pin; 2],
    /// A pin and its bit.
    out: Vec<(Pin, u32)>,
    count: u32,
}

impl Ripple {
    fn new(io: &Io, oscillates: bool) -> Self {
        let exact = |name: &str| io.names.iter().position(|n| n == name);
        // A 4060 numbers its outputs from 1.
        let first = u32::from(oscillates);
        let out = (first..=14)
            .map(|k| (io.pin(&[&format!("Q{k}")]), k - first))
            .filter(|(p, _)| p.is_some())
            .collect();
        Self {
            clock: if oscillates {
                exact("~Φ1")
            } else {
                io.pin(&["CLK", "CP"])
            },
            reset: io.pin(&["RESET", "MR", "CLR"]),
            oscillator: if oscillates {
                [exact("Φ0"), exact("~Φ0")]
            } else {
                [None; 2]
            },
            out,
            count: 0,
        }
    }

    fn settle(&mut self, io: &mut Io) {
        let reset = io.is_high(self.reset, false);
        if reset {
            self.count = 0;
        }
        for (pin, bit) in &self.out {
            io.level(*pin, self.count >> bit & 1 == 1);
        }
        let clock = io.is_high(self.clock, false) && !reset;
        io.level(self.oscillator[0], !clock);
        io.level(self.oscillator[1], clock);
    }
}

impl Chip for Ripple {
    fn start(&mut self, io: &mut Io) {
        self.settle(io);
    }

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if !up && Some(pin) == self.clock {
            self.count = self.count.wrapping_add(1) & 0x3FFF;
        }
        self.settle(io);
    }

    fn describe(&self, _io: &Io, state: &mut DeviceState) {
        fact(state, "Count", self.count.to_string());
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}
