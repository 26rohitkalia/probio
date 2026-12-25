//! Converters, memories and displays with a clock, a data input and output, and a select pin.

use super::i2c::{kilobits, Memory};
use super::{Chip, DeviceState, Io, Kind, Make, Measured, Out, Pin, Settings};

pub(super) fn kind_of(up: &str, has: &dyn Fn(&str) -> bool) -> Option<Kind> {
    let is = |words: &[&str]| words.iter().any(|w| up.contains(w));
    let kind = |make: Make, measures: &'static [Measured], about: &'static str| {
        Some(Kind {
            make,
            measures,
            about,
        })
    };
    let memory = "its memory is empty when the run begins";
    if is(&[
        "MCP3004", "MCP3008", "MCP3204", "MCP3208", "MCP3002", "MCP3202",
    ]) {
        kind(|io, up, _| Box::new(Adc::new(io, up)), &[], "")
    } else if is(&[
        "MCP4901", "MCP4911", "MCP4921", "MCP4902", "MCP4912", "MCP4922",
    ]) {
        kind(|io, _, _| Box::new(Dac::new(io)), &[], "")
    } else if is(&[
        "W25Q", "W25X", "AT25SF", "AT25DF", "AT25SL", "MX25", "GD25", "S25F", "SST25", "IS25",
    ]) && has("CS")
    {
        kind(
            |io, up, _| Box::new(OnSpi::new(io, Flash::new(up))),
            &[],
            memory,
        )
    } else if is(&["25LC", "25AA", "AT25", "M95", "25C", "FM25"]) && has("CS") {
        kind(
            |io, up, _| Box::new(OnSpi::new(io, Eeprom::new(up))),
            &[],
            memory,
        )
    } else if is(&["MAX31855", "MAX6675"]) {
        const HOT: &[Measured] = &[("temp", "Temperature", "°C", 25.0, -200.0, 1350.0)];
        kind(|io, up, s| Box::new(Thermocouple::new(io, up, s)), HOT, "")
    } else if is(&["MAX7219", "MAX7221"]) {
        kind(
            |io, _, _| Box::new(Digits::new(io)),
            &[],
            "it does not drive its LEDs. Its panel says what they would show",
        )
    } else if is(&["HX711"]) {
        kind(|io, _, _| Box::new(Hx711::new(io)), &[], "")
    } else {
        None
    }
}

fn select_pin(io: &Io) -> Pin {
    io.pin(&["CS", "CS/SHDN", "LOAD", "NCS", "SS"])
}

fn clock_pin(io: &Io) -> Pin {
    io.pin(&["SCK", "CLK", "SCLK"])
}

/// A chip that deals in whole bytes.
trait Bytes: std::fmt::Debug + Clone + Send + 'static {
    fn begin(&mut self, _io: &Io) {}
    /// A byte came in; the next one to give.
    fn next(&mut self, io: &Io, byte: u8) -> u8;
    fn end(&mut self, _io: &Io) {}
    fn describe(&self, state: &mut DeviceState);
}

/// Bits are read when the clock rises and put out when it falls: modes 0 and 3.
#[derive(Debug, Clone)]
struct OnSpi<B: Bytes> {
    chip: B,
    select: Pin,
    clock: Pin,
    data: Pin,
    out: Pin,
    shift: u8,
    giving: u8,
    count: u8,
    begun: bool,
}

impl<B: Bytes> OnSpi<B> {
    fn new(io: &Io, chip: B) -> Self {
        Self {
            chip,
            select: select_pin(io),
            clock: clock_pin(io),
            data: io.pin(&["MOSI", "SI", "DI", "DI/IO0", "SI/IO0", "DIN"]),
            out: io.pin(&["MISO", "SO", "DO", "DO/IO1", "SO/IO1", "DOUT"]),
            shift: 0,
            giving: 0xFF,
            count: 0,
            begun: false,
        }
    }
}

impl<B: Bytes> Chip for OnSpi<B> {
    fn start(&mut self, _: &mut Io) {}

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if Some(pin) == self.select {
            if up {
                io.put(self.out, Out::Open);
                // What was cut off within a byte doesn't count.
                if self.begun {
                    self.chip.end(io);
                }
            } else {
                self.chip.begin(io);
                (self.count, self.giving) = (0, 0xFF);
            }
            self.begun = !up;
        } else if Some(pin) == self.clock && self.begun {
            if up {
                self.shift = self.shift << 1 | u8::from(io.is_high(self.data, true));
                self.count += 1;
                if self.count == 8 {
                    self.count = 0;
                    self.giving = self.chip.next(io, self.shift);
                }
            } else {
                io.level(self.out, self.giving << self.count & 0x80 != 0);
            }
        }
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        self.chip.describe(state);
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

#[derive(Debug, Clone)]
struct Eeprom {
    memory: Memory,
    size: u32,
    page: u32,
    address_bytes: u8,
    can_write: bool,
    busy_until: f64,
    command: u8,
    got: u8,
    at: u32,
    waiting: Vec<(u32, u8)>,
}

impl Eeprom {
    fn new(up: &str) -> Self {
        let after = if up.contains("M95") { "95" } else { "25" };
        let kbit = kilobits(up, after).max(1);
        Self {
            memory: Memory::default(),
            size: if kbit >= 1024 { 131_072 } else { kbit * 128 },
            page: match kbit {
                0..=4 => 16,
                5..=64 => 32,
                65..=256 => 64,
                257..=512 => 128,
                _ => 256,
            },
            address_bytes: match kbit {
                0..=4 => 1,
                5..=512 => 2,
                _ => 3,
            },
            can_write: false,
            busy_until: 0.0,
            command: 0,
            got: 0,
            at: 0,
            waiting: Vec::new(),
        }
    }
}

impl Bytes for Eeprom {
    fn begin(&mut self, _: &Io) {
        (self.got, self.at) = (0, 0);
        self.waiting.clear();
    }

    fn next(&mut self, io: &Io, byte: u8) -> u8 {
        let busy = io.now < self.busy_until;
        self.got = self.got.saturating_add(1);
        if self.got == 1 {
            self.command = byte;
            // The small ones have a bit of the address in the command.
            self.at = u32::from(self.address_bytes == 1 && byte & 8 != 0);
            match byte {
                4 => self.can_write = false,
                6 if !busy => self.can_write = true,
                _ => {}
            }
        }
        let command = if self.address_bytes == 1 && self.command & 7 != 5 {
            self.command & !8
        } else {
            self.command
        };
        match command {
            5 => u8::from(busy) | u8::from(self.can_write) << 1,
            2 | 3 if !busy => {
                if (2..=self.address_bytes + 1).contains(&self.got) {
                    self.at = self.at << 8 | u32::from(byte);
                }
                if self.got <= self.address_bytes {
                    return 0xFF;
                }
                if command == 3 {
                    let byte = self.memory.read(self.at % self.size);
                    self.at += 1;
                    return byte;
                }
                if self.got > self.address_bytes + 1 && self.can_write {
                    let at = self.at % self.size;
                    self.waiting.push((at, byte));
                    self.at = at / self.page * self.page + (at + 1) % self.page;
                }
                0xFF
            }
            _ => 0xFF,
        }
    }

    fn end(&mut self, io: &Io) {
        let waiting = std::mem::take(&mut self.waiting);
        if !waiting.is_empty() {
            for (at, byte) in waiting {
                self.memory.write(at, byte);
            }
            self.can_write = false;
            self.busy_until = io.now + 3.5e-3;
        }
    }

    fn describe(&self, state: &mut DeviceState) {
        self.memory.describe(state);
    }
}

/// Serial flash as Winbond and others make it.
#[derive(Debug, Clone)]
struct Flash {
    memory: Memory,
    size: u32,
    maker: [u8; 2],
    can_write: bool,
    busy_until: f64,
    command: u8,
    got: u32,
    at: u32,
    waiting: Vec<(u32, u8)>,
}

impl Flash {
    fn new(up: &str) -> Self {
        // `W25Q128` is in megabits, `AT25SF041` and `MX25L3233` in other ways of saying it.
        let megabits = if up.contains("AT25") {
            match up.chars().filter(char::is_ascii_digit).nth(3) {
                Some('4') => 4,
                Some('1') => 16,
                Some('3') => 32,
                _ => 8,
            }
        } else {
            match kilobits(up, "25") {
                m @ (1 | 2 | 4 | 8 | 16 | 32 | 64 | 128) => m,
                m @ (10 | 20 | 40 | 80) => m / 10,
                256.. => 128,
                _ => 32,
            }
        };
        Self {
            memory: Memory::default(),
            size: megabits * 131_072,
            maker: if up.contains("W25") {
                [0xEF, 0x40]
            } else if up.contains("AT25") {
                [0x1F, 0x85]
            } else if up.contains("GD25") {
                [0xC8, 0x40]
            } else {
                [0xC2, 0x20]
            },
            can_write: false,
            busy_until: 0.0,
            command: 0,
            got: 0,
            at: 0,
            waiting: Vec::new(),
        }
    }

    fn erase(&mut self, io: &Io, length: u32, seconds: f64) {
        if self.can_write {
            let at = self.at % self.size;
            self.memory.erase(at / length * length, length);
            self.busy_until = io.now + seconds;
            self.can_write = false;
        }
    }
}

impl Bytes for Flash {
    fn begin(&mut self, _: &Io) {
        (self.got, self.at) = (0, 0);
        self.waiting.clear();
    }

    fn next(&mut self, io: &Io, byte: u8) -> u8 {
        let busy = io.now < self.busy_until;
        self.got += 1;
        if self.got == 1 {
            self.command = byte;
        } else if self.got <= 4 {
            self.at = self.at << 8 | u32::from(byte);
        }
        if self.command == 0x05 {
            return u8::from(busy) | u8::from(self.can_write) << 1;
        }
        if busy {
            return 0xFF;
        }
        // The size as a power of two.
        let size = self.size.trailing_zeros() as u8;
        let read = |flash: &mut Self| {
            let byte = flash.memory.read(flash.at % flash.size);
            flash.at += 1;
            byte
        };
        match (self.command, self.got) {
            (0x06, 1) => self.can_write = true,
            (0x04, 1) => self.can_write = false,
            (0x9F, k @ 1..=3) => return [self.maker[0], self.maker[1], size][k as usize - 1],
            (0x35 | 0x15, _) => return 0,
            (0x90, k @ 4..) => return [self.maker[0], size - 1][(k % 2) as usize],
            (0xAB, 4..) => return size - 1,
            (0x4B, k @ 5..) => return (0x10 + k) as u8,
            (0x03, 4..) | (0x0B, 5..) => return read(self),
            (0x02, 5..) if self.can_write => {
                let at = self.at % self.size;
                self.waiting.push((at, byte));
                self.at = at & !0xFF | (at + 1) & 0xFF;
            }
            _ => {}
        }
        0xFF
    }

    fn end(&mut self, io: &Io) {
        match (self.command, self.got) {
            (0x20, 4) => self.erase(io, 4096, 45e-3),
            (0x52, 4) => self.erase(io, 32_768, 120e-3),
            (0xD8, 4) => self.erase(io, 65_536, 150e-3),
            (0x60 | 0xC7, 1) => {
                self.at = 0;
                self.erase(io, self.size, 10.0);
            }
            _ => {}
        }
        let waiting = std::mem::take(&mut self.waiting);
        if !waiting.is_empty() {
            for (at, byte) in waiting {
                // Writing only turns ones into zeros.
                let before = self.memory.read(at);
                self.memory.write(at, before & byte);
            }
            self.can_write = false;
            self.busy_until = io.now + 0.7e-3;
        }
    }

    fn describe(&self, state: &mut DeviceState) {
        self.memory.describe(state);
    }
}

/// MCP3xxx: after a start bit, which input, and then the result.
#[derive(Debug, Clone)]
struct Adc {
    select: Pin,
    clock: Pin,
    data: Pin,
    out: Pin,
    inputs: [Pin; 8],
    reference: Pin,
    bits: u32,
    /// Those with two inputs are asked with three bits, the others with four.
    small: bool,
    /// Bits since the start bit.
    count: Option<u32>,
    asked: u8,
    result: u32,
}

impl Adc {
    fn new(io: &Io, up: &str) -> Self {
        Self {
            select: select_pin(io),
            clock: clock_pin(io),
            data: io.pin(&["DIN"]),
            out: io.pin(&["DOUT"]),
            inputs: io.row(&["CH"]),
            reference: io.pin(&["VREF", "VDD/VREF"]),
            bits: if up.contains("MCP32") { 12 } else { 10 },
            small: up.contains("002") || up.contains("202"),
            count: None,
            asked: 0,
            result: 0,
        }
    }

    fn measure(&self, io: &Io) -> u32 {
        // The last bit of the small ones only says which bit of the result comes first.
        let (single, channel) = if self.small {
            (self.asked & 4 != 0, usize::from(self.asked >> 1 & 1))
        } else {
            (self.asked & 8 != 0, usize::from(self.asked & 7))
        };
        let at = |k: usize| io.volts_at(self.inputs[k]);
        let volts = if single {
            at(channel)
        } else {
            at(channel) - at(channel ^ 1)
        };
        let reference = self
            .reference
            .map_or(io.supply_volts(), |_| io.volts_at(self.reference))
            .max(0.1);
        let steps = f64::from(1u32 << self.bits);
        (volts / reference * steps).floor().clamp(0.0, steps - 1.0) as u32
    }
}

impl Chip for Adc {
    fn start(&mut self, _: &mut Io) {}

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if Some(pin) == self.select {
            io.put(self.out, Out::Open);
            self.count = None;
            return;
        }
        if Some(pin) != self.clock || io.is_high(self.select, true) {
            return;
        }
        let asked = if self.small { 3 } else { 4 };
        // The larger ones take one more clock to sample.
        let null = asked + u32::from(!self.small);
        match (up, self.count) {
            (true, None) => {
                if io.is_high(self.data, false) {
                    self.count = Some(0);
                    self.asked = 0;
                }
            }
            (true, Some(k)) => {
                if k < asked {
                    self.asked = self.asked << 1 | u8::from(io.is_high(self.data, false));
                }
                self.count = Some(k + 1);
            }
            (false, Some(k)) if k >= null => {
                if k == null {
                    self.result = self.measure(io);
                }
                // A zero, and then the result from its highest bit on.
                let left = (null + self.bits).checked_sub(k);
                let bit = k > null && left.is_some_and(|n| self.result >> n & 1 == 1);
                io.level(self.out, bit);
            }
            _ => {}
        }
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        state
            .facts
            .push(("Last result".to_string(), self.result.to_string()));
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

/// MCP49xx: sixteen bits for one output.
#[derive(Debug, Clone)]
struct Dac {
    select: Pin,
    clock: Pin,
    data: Pin,
    load: Pin,
    references: [Pin; 2],
    outs: [Pin; 2],
    shift: u16,
    count: u8,
    waiting: [Option<u16>; 2],
    held: [Option<u16>; 2],
}

impl Dac {
    fn new(io: &Io) -> Self {
        Self {
            select: select_pin(io),
            clock: clock_pin(io),
            data: io.pin(&["SDI"]),
            load: io.pin(&["LDAC"]),
            references: [io.pin(&["VREFA", "VREF"]), io.pin(&["VREFB"])],
            outs: [io.pin(&["VOUTA", "VOUT", "VA"]), io.pin(&["VOUTB", "VB"])],
            shift: 0,
            count: 0,
            waiting: [None; 2],
            held: [None; 2],
        }
    }

    fn settle(&self, io: &mut Io) {
        for k in 0..2 {
            // Off until the first value, and with bit 12 at zero.
            let out = match self.held[k] {
                Some(word) if word & 0x1000 != 0 => {
                    let gain = if word & 0x2000 == 0 { 2.0 } else { 1.0 };
                    let volts = io.volts_at(self.references[k]) * f64::from(word & 0xFFF) / 4096.0;
                    Out::Volts((volts * gain).min(io.supply_volts()))
                }
                _ => Out::Open,
            };
            let now = self.outs[k].map(|p| io.out[p]);
            if !matches!((now, out), (Some(Out::Volts(a)), Out::Volts(b)) if (a - b).abs() < 2e-4) {
                io.put(self.outs[k], out);
            }
        }
    }

    fn take_over(&mut self) {
        for k in 0..2 {
            self.held[k] = self.waiting[k].or(self.held[k]);
        }
    }
}

impl Chip for Dac {
    fn start(&mut self, _: &mut Io) {}

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if Some(pin) == self.select {
            if up && self.count == 16 {
                self.waiting[usize::from(self.shift >> 15)] = Some(self.shift);
                if !io.is_high(self.load, false) {
                    self.take_over();
                }
            }
            self.count = 0;
        } else if Some(pin) == self.clock && up && !io.is_high(self.select, true) {
            if self.count < 16 {
                self.shift = self.shift << 1 | u16::from(io.is_high(self.data, false));
                self.count += 1;
            }
        } else if Some(pin) == self.load && !up {
            self.take_over();
        }
    }

    fn wake(&mut self, io: &mut Io) {
        self.settle(io);
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        for (k, held) in self.held.iter().enumerate() {
            if let Some(word) = held {
                state.facts.push((
                    format!("Output {}", ["A", "B"][k]),
                    format!("{} of 4096", word & 0xFFF),
                ));
            }
        }
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

/// MAX31855 and MAX6675: selecting them puts out the first bit of the temperature.
#[derive(Debug, Clone)]
struct Thermocouple {
    select: Pin,
    clock: Pin,
    out: Pin,
    word: u32,
    length: u32,
    given: u32,
}

impl Thermocouple {
    fn word(length: u32, s: &Settings) -> u32 {
        let quarters = (s.of("temp") * 4.0).round() as i32;
        if length == 16 {
            (quarters.max(0) as u32 & 0xFFF) << 3
        } else {
            // The chip itself is at 25 °C.
            (quarters as u32 & 0x3FFF) << 18 | (25 * 16) << 4
        }
    }

    fn new(io: &Io, up: &str, s: &Settings) -> Self {
        let length = if up.contains("6675") { 16 } else { 32 };
        Self {
            select: select_pin(io),
            clock: clock_pin(io),
            out: io.pin(&["SO", "DO", "MISO"]),
            word: Self::word(length, s),
            length,
            given: 0,
        }
    }

    fn put(&self, io: &mut Io) {
        let left = self.length.checked_sub(self.given + 1);
        io.level(self.out, left.is_some_and(|n| self.word >> n & 1 == 1));
    }
}

impl Chip for Thermocouple {
    fn sense(&mut self, s: &Settings) {
        self.word = Self::word(self.length, s);
    }

    fn start(&mut self, _: &mut Io) {}

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if Some(pin) == self.select {
            self.given = 0;
            if up {
                io.put(self.out, Out::Open);
            } else {
                self.put(io);
            }
        } else if Some(pin) == self.clock && !up && !io.is_high(self.select, true) {
            self.given += 1;
            self.put(io);
        }
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

/// MAX7219: eight digits of seven segments, or a matrix.
#[derive(Debug, Clone)]
struct Digits {
    load: Pin,
    clock: Pin,
    data: Pin,
    out: Pin,
    shift: u16,
    registers: [u8; 16],
}

impl Digits {
    fn new(io: &Io) -> Self {
        Self {
            load: select_pin(io),
            clock: clock_pin(io),
            data: io.pin(&["DIN"]),
            out: io.pin(&["DOUT"]),
            shift: 0,
            registers: [0; 16],
        }
    }
}

impl Chip for Digits {
    fn start(&mut self, io: &mut Io) {
        io.level(self.out, false);
    }

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if Some(pin) == self.clock {
            if up {
                self.shift = self.shift << 1 | u16::from(io.is_high(self.data, false));
            } else {
                // What went in comes out for the next one, sixteen clocks later.
                io.level(self.out, self.shift & 0x8000 != 0);
            }
        } else if Some(pin) == self.load && up {
            let [at, value] = self.shift.to_be_bytes();
            self.registers[usize::from(at & 0xF)] = value;
        }
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        let r = &self.registers;
        let shown = if r[12] & 1 == 0 {
            "off".to_string()
        } else if r[15] & 1 != 0 {
            "all on, for a test".to_string()
        } else {
            let lit = usize::from(r[11] & 7) + 1;
            (0..lit)
                .rev()
                .map(|k| {
                    let v = r[k + 1];
                    if r[9] >> k & 1 == 1 {
                        let digit = b"0123456789-EHLP "[usize::from(v & 0xF)] as char;
                        let dot = if v & 0x80 != 0 { "." } else { "" };
                        format!("{digit}{dot}")
                    } else {
                        format!("{v:08b} ")
                    }
                })
                .collect::<String>()
                .trim_end()
                .to_string()
        };
        state.facts.push(("Shows".to_string(), shown));
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

/// HX711: a slow converter for bridges that is read with nothing but a clock.
#[derive(Debug, Clone)]
struct Hx711 {
    clock: Pin,
    out: Pin,
    rate: Pin,
    reference: Pin,
    inputs: [Pin; 4],
    /// Clocks after the result choose the input and the gain of the next one.
    pulses: u32,
    chosen: u32,
    result: i32,
    ready_at: f64,
    ready: bool,
}

impl Hx711 {
    fn new(io: &Io) -> Self {
        Self {
            clock: io.pin(&["PDSCK", "PD_SCK", "SCK"]),
            out: io.pin(&["DOUT", "DT"]),
            rate: io.pin(&["RATE"]),
            reference: io.pin(&["AVDD"]),
            inputs: ["INA+", "INA-", "INB+", "INB-"].map(|n| io.pin(&[n])),
            pulses: 0,
            chosen: 25,
            result: 0,
            ready_at: 0.0,
            ready: false,
        }
    }

    fn seconds(&self, io: &Io) -> f64 {
        if io.is_high(self.rate, false) {
            12.5e-3
        } else {
            100e-3
        }
    }
}

impl Chip for Hx711 {
    fn start(&mut self, io: &mut Io) {
        io.level(self.out, true);
        // Its first results are not settled; they are not told apart here.
        self.ready_at = io.now + self.seconds(io);
    }

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if Some(pin) != self.clock || !up || !self.ready {
            return;
        }
        self.pulses += 1;
        let bit = self.pulses <= 24 && self.result >> (24 - self.pulses) & 1 == 1;
        io.level(self.out, bit || self.pulses > 24);
        if self.pulses >= 25 {
            self.chosen = self.pulses;
            if self.ready_at <= io.now {
                self.ready_at = io.now + self.seconds(io);
            }
        }
    }

    fn wake(&mut self, io: &mut Io) {
        let read = self.pulses >= 25 || !self.ready;
        if io.now < self.ready_at || !read {
            return;
        }
        let (at, gain) = match self.chosen {
            26 => (2, 32.0),
            27 => (0, 64.0),
            _ => (0, 128.0),
        };
        let volts = io.volts_at(self.inputs[at]) - io.volts_at(self.inputs[at + 1]);
        let reference = self
            .reference
            .map_or(io.supply_volts(), |_| io.volts_at(self.reference))
            .max(0.5);
        let most = f64::from(0x7F_FFFF);
        self.result = (volts * gain / (0.5 * reference) * most)
            .round()
            .clamp(-most - 1.0, most) as i32;
        (self.ready, self.pulses, self.ready_at) = (true, 0, f64::MAX);
        io.level(self.out, false);
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        state
            .facts
            .push(("Last result".to_string(), self.result.to_string()));
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}
