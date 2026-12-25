//! The answering side of I²C, and the memories, expanders, clocks, converters and displays on it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::{Chip, DeviceState, Io, Kind, Make, Measured, Out, Pin, Screen, Settings};

/// What a chip does with the bytes it gets, and what it gives back.
pub(super) trait Bus: std::fmt::Debug + Clone + Send + 'static {
    fn address(&self, io: &Io, data: Pin, clock: Pin) -> u8;
    /// A few memories have several addresses in a row.
    fn answers(&mut self, io: &Io, own: u8, called: u8, _read: bool) -> bool {
        let _ = io;
        own == called
    }
    fn begin(&mut self, _io: &mut Io, _read: bool) {}
    /// Whether it acknowledges the byte.
    fn take(&mut self, io: &mut Io, byte: u8) -> bool;
    fn give(&mut self, io: &mut Io) -> u8;
    fn end(&mut self, _io: &mut Io) {}
    /// Something changed on its other pins, or time has passed.
    fn settle(&mut self, _io: &mut Io) {}
    fn start(&mut self, _io: &mut Io) {}
    fn describe(&self, _io: &Io, _state: &mut DeviceState) {}
    fn sense(&mut self, _settings: &Settings) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Not spoken to.
    Rest,
    /// Bits come in: an address or data.
    Address,
    Taking,
    /// It holds the data low to say that it got the byte.
    Acknowledging,
    Giving,
    /// The other side says whether it wants more.
    Asking,
}

#[derive(Debug, Clone)]
pub(super) struct OnI2c<B: Bus> {
    chip: B,
    data: Pin,
    clock: Pin,
    phase: Phase,
    shift: u8,
    count: u8,
    reading: bool,
    more: bool,
    calls: u32,
    others: BTreeSet<u8>,
}

impl<B: Bus> OnI2c<B> {
    pub fn new(io: &Io, chip: B) -> Self {
        Self {
            chip,
            data: io.pin(&["SDA", "SDI"]),
            // Microchip calls it SCK on some.
            clock: io.pin(&["SCL", "SCK"]),
            phase: Phase::Rest,
            shift: 0,
            count: 0,
            reading: false,
            more: false,
            calls: 0,
            others: BTreeSet::new(),
        }
    }

    fn next_to_give(&mut self, io: &mut Io) {
        self.shift = self.chip.give(io);
        self.count = 0;
        self.phase = Phase::Giving;
        self.put_bit(io);
    }

    fn put_bit(&self, io: &mut Io) {
        let low = self.shift << self.count & 0x80 == 0;
        io.put(self.data, if low { Out::Low } else { Out::Open });
    }

    fn listen(&mut self, phase: Phase) {
        self.phase = phase;
        self.shift = 0;
        self.count = 0;
    }

    fn clock_rises(&mut self, io: &Io) {
        let bit = io.is_high(self.data, true);
        match self.phase {
            Phase::Address | Phase::Taking => {
                self.shift = self.shift << 1 | u8::from(bit);
                self.count += 1;
            }
            Phase::Asking => self.more = !bit,
            _ => {}
        }
    }

    fn clock_falls(&mut self, io: &mut Io) {
        match self.phase {
            Phase::Address if self.count == 8 => {
                let (called, read) = (self.shift >> 1, self.shift & 1 == 1);
                let own = self.chip.address(io, self.data, self.clock);
                if self.chip.answers(io, own, called, read) {
                    self.calls += 1;
                    self.reading = read;
                    self.chip.begin(io, read);
                    self.phase = Phase::Acknowledging;
                    io.put(self.data, Out::Low);
                } else {
                    if called != own && self.others.len() < 8 {
                        self.others.insert(called);
                    }
                    self.phase = Phase::Rest;
                }
            }
            Phase::Taking if self.count == 8 => {
                if self.chip.take(io, self.shift) {
                    self.phase = Phase::Acknowledging;
                    io.put(self.data, Out::Low);
                } else {
                    self.phase = Phase::Rest;
                }
            }
            Phase::Acknowledging => {
                io.put(self.data, Out::Open);
                if self.reading {
                    self.next_to_give(io);
                } else {
                    self.listen(Phase::Taking);
                }
            }
            Phase::Giving => {
                self.count += 1;
                if self.count < 8 {
                    self.put_bit(io);
                } else {
                    io.put(self.data, Out::Open);
                    self.more = false;
                    self.phase = Phase::Asking;
                }
            }
            Phase::Asking => {
                if self.more {
                    self.next_to_give(io);
                } else {
                    self.phase = Phase::Rest;
                }
            }
            _ => {}
        }
    }
}

impl<B: Bus> Chip for OnI2c<B> {
    fn start(&mut self, io: &mut Io) {
        self.phase = Phase::Rest;
        self.chip.start(io);
        self.chip.settle(io);
    }

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if Some(pin) == self.clock {
            if up {
                self.clock_rises(io);
            } else {
                self.clock_falls(io);
            }
        } else if Some(pin) == self.data && io.is_high(self.clock, false) {
            // The data only changes while the clock is high to begin or to end.
            io.put(self.data, Out::Open);
            if up {
                self.phase = Phase::Rest;
                self.chip.end(io);
            } else {
                self.listen(Phase::Address);
            }
        }
    }

    fn wake(&mut self, io: &mut Io) {
        self.chip.settle(io);
    }

    fn describe(&self, io: &Io, state: &mut DeviceState) {
        state.address = Some(self.chip.address(io, self.data, self.clock));
        state.calls = self.calls;
        state.other_addresses = self.others.iter().copied().collect();
        self.chip.describe(io, state);
    }

    fn sense(&mut self, settings: &Settings) {
        self.chip.sense(settings);
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

pub(super) fn kind_of(up: &str) -> Option<Kind> {
    let has = |words: &[&str]| words.iter().any(|w| up.contains(w));
    let kind = |make: Make, measures: &'static [Measured], about: &'static str| {
        Some(Kind {
            make,
            measures,
            about,
        })
    };
    if has(&[
        "24LC", "24AA", "24FC", "24C", "24CW", "24CS", "24MC", "FM24",
    ]) {
        kind(
            |io, up, _| Box::new(OnI2c::new(io, Eeprom::new(io, up))),
            &[],
            "its memory is empty when the run begins",
        )
    } else if has(&["PCF8574"]) {
        kind(
            |io, up, _| Box::new(OnI2c::new(io, Pcf8574::new(io, up.contains("8574A")))),
            &[],
            "",
        )
    } else if has(&["MCP23017", "MCP23008"]) {
        kind(
            |io, _, _| Box::new(OnI2c::new(io, Expander::new(io))),
            &[],
            "",
        )
    } else if has(&["DS1307", "DS3231", "DS3232", "PCF8563"]) {
        kind(
            |io, up, s| Box::new(OnI2c::new(io, Calendar::new(up, s))),
            &[super::TEMPERATURE],
            "its clock starts at midnight on 1 January 2026",
        )
    } else if has(&["ADS1115", "ADS1015", "ADS1113", "ADS1114"]) {
        kind(
            |io, up, _| Box::new(OnI2c::new(io, Ads1115::new(io, up.contains("ADS1015")))),
            &[],
            "",
        )
    } else if has(&["MCP4725"]) {
        kind(
            |io, _, _| Box::new(OnI2c::new(io, Mcp4725::new(io))),
            &[],
            "",
        )
    } else if has(&["PCA9685"]) {
        kind(
            |io, _, _| Box::new(OnI2c::new(io, Pca9685::new(io))),
            &[],
            "",
        )
    } else if has(&["SSD1306", "SSD1309", "SH1106", "OLED"]) {
        kind(
            |io, up, _| Box::new(OnI2c::new(io, Oled::new(up.contains("SH1106")))),
            &[],
            "the current its light takes is not simulated",
        )
    } else {
        None
    }
}

/// Bytes that are 0xFF until written.
#[derive(Debug, Clone, Default)]
pub(super) struct Memory {
    pages: BTreeMap<u32, [u8; 32]>,
    pub written: u32,
}

impl Memory {
    pub fn read(&self, at: u32) -> u8 {
        self.pages
            .get(&(at / 32))
            .map_or(0xFF, |p| p[(at % 32) as usize])
    }

    pub fn write(&mut self, at: u32, byte: u8) {
        self.written += 1;
        self.pages.entry(at / 32).or_insert([0xFF; 32])[(at % 32) as usize] = byte;
    }

    pub fn erase(&mut self, from: u32, length: u32) {
        self.pages
            .retain(|p, _| p * 32 < from || p * 32 >= from + length);
    }

    pub fn describe(&self, state: &mut DeviceState) {
        state
            .facts
            .push(("Bytes written".to_string(), self.written.to_string()));
        if let Some((page, bytes)) = self.pages.iter().next() {
            let shown: Vec<_> = bytes.iter().take(16).map(|b| format!("{b:02X}")).collect();
            state
                .facts
                .push((format!("From 0x{:04X}", page * 32), shown.join(" ")));
        }
    }
}

/// How many kilobits a memory has, from the digits at the end of its name: `24LC256`, `CAT24C04`.
pub(super) fn kilobits(up: &str, after: &str) -> u32 {
    let rest = up.split_once(after).map_or("", |(_, r)| r);
    let digits: String = rest
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().unwrap_or(256)
}

#[derive(Debug, Clone)]
struct Eeprom {
    memory: Memory,
    size: u32,
    page: u32,
    wide: bool,
    keeps_busy: bool,
    straps: [Pin; 3],
    protect: Pin,
    at: u32,
    /// Bytes of the address that came so far.
    address_bytes: u8,
    block: u32,
    waiting: Vec<(u32, u8)>,
    busy_until: f64,
}

impl Eeprom {
    fn new(io: &Io, up: &str) -> Self {
        let kbit = kilobits(up, "24");
        Self {
            memory: Memory::default(),
            // A 24LC00 has 16 bytes, a 24LC1025 its megabit in two halves.
            size: match kbit {
                0 => 16,
                1024.. => 131_072,
                k => k * 128,
            },
            page: match kbit {
                0..=2 => 8,
                3..=16 => 16,
                17..=64 => 32,
                65..=256 => 64,
                _ => 128,
            },
            wide: kbit > 16,
            keeps_busy: !up.contains("FM24"),
            straps: [
                io.pin(&["A0", "E0"]),
                io.pin(&["A1", "E1"]),
                io.pin(&["A2", "E2"]),
            ],
            protect: io.pin(&["WP", "WC"]),
            at: 0,
            address_bytes: 0,
            block: 0,
            waiting: Vec::new(),
            busy_until: 0.0,
        }
    }
}

impl Bus for Eeprom {
    fn address(&self, io: &Io, _: Pin, _: Pin) -> u8 {
        // Those with up to 2 kilobytes use the strap pins' place in the address for the block.
        let strapped = if self.wide || self.size <= 256 {
            io.strapped(&self.straps)
        } else {
            0
        };
        0x50 | strapped
    }

    fn answers(&mut self, io: &Io, own: u8, called: u8, _: bool) -> bool {
        let blocks = if self.wide {
            1
        } else {
            (self.size / 256).max(1) as u8
        };
        let hit = (own..own + blocks).contains(&called) && io.now >= self.busy_until;
        if hit {
            self.block = u32::from(called - own) * 256;
        }
        hit
    }

    fn begin(&mut self, _: &mut Io, read: bool) {
        if !read {
            self.address_bytes = 0;
        }
    }

    fn take(&mut self, _: &mut Io, byte: u8) -> bool {
        let needed = 1 + u8::from(self.wide);
        if self.address_bytes < needed {
            self.at = if self.address_bytes == 0 {
                self.block | u32::from(byte)
            } else {
                self.at << 8 | u32::from(byte)
            };
            self.address_bytes += 1;
            if self.address_bytes == needed {
                self.at %= self.size;
            }
        } else {
            self.waiting.push((self.at, byte));
            // Past the end of a page it goes on at its start, over what was sent before.
            let page = self.at / self.page * self.page;
            self.at = page + (self.at + 1) % self.page;
        }
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        let byte = self.memory.read(self.at);
        self.at = (self.at + 1) % self.size;
        byte
    }

    fn end(&mut self, io: &mut Io) {
        let waiting = std::mem::take(&mut self.waiting);
        if waiting.is_empty() || io.is_high(self.protect, false) {
            return;
        }
        for (at, byte) in waiting {
            self.memory.write(at, byte);
        }
        if self.keeps_busy {
            self.busy_until = io.now + 3.5e-3;
        }
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        self.memory.describe(state);
    }
}

/// Eight pins that are both: a one is a weak pull-up, which something outside can pull low.
#[derive(Debug, Clone)]
struct Pcf8574 {
    other: bool,
    straps: [Pin; 3],
    pins: [Pin; 8],
    interrupt: Pin,
    latch: u8,
    seen: u8,
}

impl Pcf8574 {
    fn new(io: &Io, other: bool) -> Self {
        Self {
            other,
            straps: io.row(&["A"]),
            pins: io.row(&["P"]),
            interrupt: io.pin(&["INT"]),
            latch: 0xFF,
            seen: 0xFF,
        }
    }

    fn read(&self, io: &Io) -> u8 {
        (0..8)
            .map(|k| u8::from(io.is_high(self.pins[k], self.latch >> k & 1 == 1)) << k)
            .sum()
    }
}

impl Bus for Pcf8574 {
    fn address(&self, io: &Io, _: Pin, _: Pin) -> u8 {
        (if self.other { 0x38 } else { 0x20 }) | io.strapped(&self.straps)
    }

    fn take(&mut self, io: &mut Io, byte: u8) -> bool {
        self.latch = byte;
        for (k, pin) in self.pins.iter().enumerate() {
            let one = byte >> k & 1 == 1;
            io.put(*pin, if one { Out::PullUp(5e4) } else { Out::Low });
        }
        true
    }

    fn give(&mut self, io: &mut Io) -> u8 {
        self.seen = self.read(io);
        self.seen
    }

    fn start(&mut self, io: &mut Io) {
        self.take(io, 0xFF);
        self.seen = 0xFF;
    }

    fn settle(&mut self, io: &mut Io) {
        let differs = (self.read(io) ^ self.seen) & self.latch != 0;
        io.put(self.interrupt, if differs { Out::Low } else { Out::Open });
    }

    fn describe(&self, io: &Io, state: &mut DeviceState) {
        state
            .facts
            .push(("Pins, 7 to 0".into(), format!("{:08b}", self.read(io))));
    }
}

/// MCP23008 and MCP23017, the second as two of the first.
#[derive(Debug, Clone)]
struct Expander {
    straps: [Pin; 3],
    ports: Vec<[Pin; 8]>,
    interrupts: [Pin; 2],
    /// By the numbers of the MCP23008: direction, polarity, interrupt enable, default, control,
    /// settings, pull-ups, flags, capture, port, latch.
    registers: [[u8; 11]; 2],
    last: [u8; 2],
    at: u8,
    addressed: bool,
}

impl Expander {
    fn new(io: &Io) -> Self {
        let ports: Vec<[Pin; 8]> = ["GPA", "GPB"]
            .iter()
            .map(|l| io.row(&[l]))
            .filter(|r: &[Pin; 8]| r.iter().any(Option::is_some))
            .collect();
        Self {
            straps: io.row(&["A"]),
            ports: if ports.is_empty() {
                vec![io.row(&["GP"])]
            } else {
                // The other row may be wired nowhere.
                vec![io.row(&["GPA"]), io.row(&["GPB"])]
            },
            interrupts: [io.pin(&["INTA", "INT"]), io.pin(&["INTB"])],
            registers: [[0; 11]; 2],
            last: [0; 2],
            at: 0,
            addressed: false,
        }
    }

    /// Port and register at the current address.
    fn place(&self) -> Option<(usize, usize)> {
        let (port, register) = match (self.ports.len(), self.registers[0][5] & 0x80 != 0) {
            (1, _) => (0, self.at),
            (_, false) => (self.at & 1, self.at >> 1),
            (_, true) => (self.at >> 4, self.at & 0xF),
        };
        (port < 2 && register < 11).then_some((port.into(), register.into()))
    }

    fn step(&mut self) {
        // Bit 5 of the settings keeps the address where it is.
        if self.registers[0][5] & 0x20 == 0 {
            let end = if self.ports.len() == 1 { 11 } else { 22 };
            self.at = (self.at + 1) % end;
        }
    }

    fn read_port(&self, io: &Io, port: usize) -> u8 {
        let r = &self.registers[port];
        let level: u8 = (0..8)
            .map(|k| {
                let open = if r[0] >> k & 1 == 1 {
                    r[6] >> k & 1 == 1
                } else {
                    r[10] >> k & 1 == 1
                };
                u8::from(io.is_high(self.ports[port][k], open)) << k
            })
            .sum();
        level ^ r[1]
    }

    fn show(&self, io: &mut Io) {
        for (port, pins) in self.ports.iter().enumerate() {
            let r = self.registers[port];
            for (k, pin) in pins.iter().enumerate() {
                let bit = |register: usize| r[register] >> k & 1 == 1;
                let out = match (bit(0), bit(6), bit(10)) {
                    (true, true, _) => Out::PullUp(1e5),
                    (true, false, _) => Out::Open,
                    (false, _, true) => Out::High,
                    (false, _, false) => Out::Low,
                };
                io.put(*pin, out);
            }
        }
    }
}

impl Bus for Expander {
    fn address(&self, io: &Io, _: Pin, _: Pin) -> u8 {
        0x20 | io.strapped(&self.straps)
    }

    fn begin(&mut self, _: &mut Io, read: bool) {
        self.addressed = read;
    }

    fn take(&mut self, io: &mut Io, byte: u8) -> bool {
        if !self.addressed {
            self.addressed = true;
            self.at = byte;
            return true;
        }
        if let Some((port, register)) = self.place() {
            match register {
                // The settings are one register for both.
                5 => {
                    self.registers = self.registers.map(|mut r| {
                        r[5] = byte;
                        r
                    });
                }
                7 | 8 => {}
                // Writing to the port writes the latch.
                9 => self.registers[port][10] = byte,
                r => self.registers[port][r] = byte,
            }
        }
        self.show(io);
        self.step();
        true
    }

    fn give(&mut self, io: &mut Io) -> u8 {
        let byte = self.place().map_or(0, |(port, register)| {
            if matches!(register, 8 | 9) {
                self.registers[port][7] = 0;
            }
            if register == 9 {
                self.last[port] = self.read_port(io, port);
                self.last[port]
            } else {
                self.registers[port][register]
            }
        });
        self.step();
        byte
    }

    fn start(&mut self, io: &mut Io) {
        self.registers = [[0; 11]; 2];
        for r in &mut self.registers {
            r[0] = 0xFF;
        }
        self.show(io);
    }

    fn settle(&mut self, io: &mut Io) {
        let mut asks = [false; 2];
        for port in 0..self.ports.len() {
            let now = self.read_port(io, port);
            let r = &mut self.registers[port];
            let compared = self.last[port] & !r[4] | r[3] & r[4];
            let hit = (now ^ compared) & r[2];
            if hit != 0 && r[7] == 0 {
                r[7] = hit;
                r[8] = now;
            }
            self.last[port] = now;
            asks[port] = r[7] != 0;
        }
        let settings = self.registers[0][5];
        if settings & 0x40 != 0 {
            asks = [asks[0] || asks[1]; 2];
        }
        for (pin, asks) in self.interrupts.into_iter().zip(asks) {
            let out = match (asks, settings & 4 != 0, settings & 2 != 0) {
                (false, true, _) => Out::Open,
                (true, true, _) | (true, _, false) | (false, _, true) => Out::Low,
                _ => Out::High,
            };
            io.put(pin, out);
        }
    }

    fn describe(&self, io: &Io, state: &mut DeviceState) {
        for port in 0..self.ports.len() {
            let name = if self.ports.len() == 1 {
                "Pins, 7 to 0".to_string()
            } else {
                format!("Port {}, 7 to 0", ["A", "B"][port])
            };
            state
                .facts
                .push((name, format!("{:08b}", self.read_port(io, port))));
        }
    }
}

/// Days since 1 January 2000 as year, month and day.
fn date(mut days: u32) -> (u32, u32, u32) {
    let leap = |y: u32| y % 4 == 0;
    let mut year = 0;
    while days >= 365 + u32::from(leap(year)) {
        days -= 365 + u32::from(leap(year));
        year += 1;
    }
    let mut month = 1;
    loop {
        let length = month_days(year, month);
        if days < length {
            return (year, month, days + 1);
        }
        days -= length;
        month += 1;
    }
}

fn month_days(year: u32, month: u32) -> u32 {
    match month {
        2 => 28 + u32::from(year % 4 == 0),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn days(year: u32, month: u32, day: u32) -> u32 {
    let years: u32 = (0..year).map(|y| 365 + u32::from(y % 4 == 0)).sum();
    let months: u32 = (1..month.min(13)).map(|m| month_days(year, m)).sum();
    years + months + day.max(1) - 1
}

fn to_bcd(n: u32) -> u8 {
    (((n / 10 % 10) << 4) | (n % 10)) as u8
}

fn from_bcd(b: u8) -> u32 {
    u32::from(b >> 4) * 10 + u32::from(b & 0xF)
}

#[derive(Debug, Clone)]
struct Calendar {
    /// PCF8563: other registers in another order.
    philips: bool,
    /// DS3231: it has a thermometer.
    thermometer: bool,
    temperature: f64,
    registers: [u8; 64],
    /// Seconds since 2000 when `since` was the time.
    set: f64,
    since: f64,
    weekday: u32,
    at: u8,
    addressed: bool,
    touched: bool,
}

impl Calendar {
    fn new(up: &str, settings: &Settings) -> Self {
        Self {
            philips: up.contains("8563"),
            thermometer: up.contains("323"),
            temperature: settings.of("temp"),
            registers: [0; 64],
            set: f64::from(days(26, 1, 1)) * 86_400.0,
            since: 0.0,
            // 1 January 2026 is a Thursday, and Sunday is day 1.
            weekday: 5,
            at: 0,
            addressed: false,
            touched: false,
        }
    }

    fn first(&self) -> usize {
        if self.philips {
            2
        } else {
            0
        }
    }

    fn seconds(&self, now: f64) -> f64 {
        self.set + (now - self.since)
    }

    /// Seconds, minutes, hours, then the date in the order of the chip.
    fn load(&mut self, now: f64) {
        let total = self.seconds(now).max(0.0) as u64;
        let (day, second) = ((total / 86_400) as u32, (total % 86_400) as u32);
        let (year, month, of_month) = date(day);
        let passed = day - (self.set / 86_400.0) as u32;
        let weekday = (self.weekday - 1 + passed) % 7 + 1;
        let f = self.first();
        let r = &mut self.registers;
        r[f] = to_bcd(second % 60);
        r[f + 1] = to_bcd(second / 60 % 60);
        r[f + 2] = to_bcd(second / 3600);
        if self.philips {
            r[f + 3] = to_bcd(of_month);
            r[f + 4] = (weekday - 1) as u8;
        } else {
            r[f + 3] = weekday as u8;
            r[f + 4] = to_bcd(of_month);
        }
        r[f + 5] = to_bcd(month);
        r[f + 6] = to_bcd(year);
        if self.thermometer {
            let quarters = (self.temperature * 4.0).round() as i16;
            r[0x11] = (quarters >> 2) as u8;
            r[0x12] = (quarters as u8 & 3) << 6;
        }
    }

    fn store(&mut self, now: f64) {
        let f = self.first();
        let r = &self.registers;
        let hours = if r[f + 2] & 0x40 != 0 && !self.philips {
            // Twelve hours and a bit for the afternoon.
            from_bcd(r[f + 2] & 0x1F) % 12 + if r[f + 2] & 0x20 != 0 { 12 } else { 0 }
        } else {
            from_bcd(r[f + 2] & 0x3F)
        };
        let (weekday, day) = if self.philips {
            (u32::from(r[f + 4] & 7) + 1, r[f + 3])
        } else {
            (u32::from(r[f + 3] & 7).max(1), r[f + 4])
        };
        self.weekday = weekday;
        let day = days(
            from_bcd(r[f + 6]),
            from_bcd(r[f + 5] & 0x1F),
            from_bcd(day & 0x3F),
        );
        let seconds = from_bcd(r[f] & 0x7F) + 60 * from_bcd(r[f + 1] & 0x7F) + 3600 * hours;
        self.set = f64::from(day) * 86_400.0 + f64::from(seconds);
        self.since = now;
    }
}

impl Bus for Calendar {
    fn address(&self, _: &Io, _: Pin, _: Pin) -> u8 {
        if self.philips {
            0x51
        } else {
            0x68
        }
    }

    fn begin(&mut self, io: &mut Io, read: bool) {
        self.addressed = read;
        self.load(io.now);
    }

    fn sense(&mut self, settings: &Settings) {
        self.temperature = settings.of("temp");
    }

    fn take(&mut self, _: &mut Io, byte: u8) -> bool {
        if self.addressed {
            let at = usize::from(self.at) % 64;
            self.registers[at] = byte;
            self.touched |= (self.first()..self.first() + 7).contains(&at);
            self.at = (self.at + 1) % 64;
        } else {
            self.addressed = true;
            self.at = byte % 64;
        }
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        let byte = self.registers[usize::from(self.at)];
        self.at = (self.at + 1) % 64;
        byte
    }

    fn end(&mut self, io: &mut Io) {
        if std::mem::take(&mut self.touched) {
            self.store(io.now);
        }
    }

    fn describe(&self, io: &Io, state: &mut DeviceState) {
        let total = self.seconds(io.now).max(0.0) as u64;
        let (year, month, day) = date((total / 86_400) as u32);
        let second = total % 86_400;
        state.facts.push((
            "Time".to_string(),
            format!(
                "20{year:02}-{month:02}-{day:02} {:02}:{:02}:{:02}",
                second / 3600,
                second / 60 % 60,
                second % 60
            ),
        ));
    }
}

/// Registers of 16 bits behind a pointer, the higher byte first.
#[derive(Debug, Clone, Default)]
pub(super) struct Words {
    pub at: u8,
    addressed: bool,
    high: Option<u8>,
    low_next: Option<u8>,
}

impl Words {
    pub fn begin(&mut self, read: bool) {
        self.addressed = read;
        self.high = None;
        self.low_next = None;
    }

    /// A register that was written to, once both bytes are there.
    pub fn take(&mut self, byte: u8) -> Option<(u8, u16)> {
        if !self.addressed {
            self.addressed = true;
            self.at = byte;
            return None;
        }
        match self.high.take() {
            None => {
                self.high = Some(byte);
                None
            }
            Some(high) => Some((self.at, u16::from_be_bytes([high, byte]))),
        }
    }

    pub fn give(&mut self, value: impl FnOnce(u8) -> u16) -> u8 {
        if let Some(low) = self.low_next.take() {
            return low;
        }
        let [high, low] = value(self.at).to_be_bytes();
        self.low_next = Some(low);
        high
    }
}

#[derive(Debug, Clone)]
struct Ads1115 {
    twelve_bits: bool,
    choice: Pin,
    inputs: [Pin; 4],
    words: Words,
    settings: u16,
    limits: [u16; 2],
    result: i16,
    ready_at: f64,
    pending: bool,
}

impl Ads1115 {
    fn new(io: &Io, twelve_bits: bool) -> Self {
        Self {
            twelve_bits,
            choice: io.pin(&["ADDR"]),
            inputs: io.row(&["AIN"]),
            words: Words::default(),
            settings: 0x8583,
            limits: [0x8000, 0x7FFF],
            result: 0,
            ready_at: 0.0,
            pending: false,
        }
    }

    fn measure(&mut self, io: &Io) {
        let at = |k: usize| io.volts_at(self.inputs[k]);
        let volts = match self.settings >> 12 & 7 {
            0 => at(0) - at(1),
            1 => at(0) - at(3),
            2 => at(1) - at(3),
            3 => at(2) - at(3),
            k => at(usize::from(k) - 4),
        };
        let most = match self.settings >> 9 & 7 {
            0 => 6.144,
            1 => 4.096,
            2 => 2.048,
            3 => 1.024,
            4 => 0.512,
            _ => 0.256,
        };
        let code = (volts / most * 32_768.0).round().clamp(-32_768.0, 32_767.0) as i16;
        self.result = if self.twelve_bits { code & !0xF } else { code };
    }

    fn seconds(&self) -> f64 {
        let rate = usize::from(self.settings >> 5 & 7);
        let rates = if self.twelve_bits {
            [128, 250, 490, 920, 1600, 2400, 3300, 3300]
        } else {
            [8, 16, 32, 64, 128, 250, 475, 860]
        };
        1.0 / f64::from(rates[rate])
    }
}

impl Bus for Ads1115 {
    fn address(&self, io: &Io, data: Pin, clock: Pin) -> u8 {
        0x48 | io.wired_to(self.choice, data, clock)
    }

    fn begin(&mut self, _: &mut Io, read: bool) {
        self.words.begin(read);
    }

    fn take(&mut self, io: &mut Io, byte: u8) -> bool {
        match self.words.take(byte) {
            Some((1, value)) => {
                self.settings = value;
                if value & 0x8000 != 0 || value & 0x100 == 0 {
                    self.pending = true;
                    self.ready_at = io.now + self.seconds();
                }
            }
            Some((at @ (2 | 3), value)) => self.limits[usize::from(at) - 2] = value,
            _ => {}
        }
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        let done = u16::from(!self.pending) << 15;
        let (settings, limits, result) = (self.settings, self.limits, self.result);
        self.words.give(|at| match at & 3 {
            0 => result as u16,
            1 => settings & 0x7FFF | done,
            k => limits[usize::from(k) - 2],
        })
    }

    fn settle(&mut self, io: &mut Io) {
        if self.pending && io.now >= self.ready_at {
            self.measure(io);
            // One after the other, or a single one.
            self.pending = self.settings & 0x100 == 0;
            self.ready_at = io.now + self.seconds();
        }
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        state
            .facts
            .push(("Last result".to_string(), self.result.to_string()));
    }
}

#[derive(Debug, Clone)]
struct Mcp4725 {
    strap: Pin,
    out: Pin,
    code: u16,
    got: Vec<u8>,
    given: usize,
}

impl Mcp4725 {
    fn new(io: &Io) -> Self {
        Self {
            strap: io.pin(&["A0"]),
            out: io.pin(&["VOUT", "OUT"]),
            // Half of the supply, as it leaves the factory.
            code: 2048,
            got: Vec::new(),
            given: 0,
        }
    }
}

impl Bus for Mcp4725 {
    fn address(&self, io: &Io, _: Pin, _: Pin) -> u8 {
        // Two bits are fixed in the factory: `MCP4725A0` is the usual one.
        0x60 | u8::from(io.is_high(self.strap, false))
    }

    fn begin(&mut self, _: &mut Io, _: bool) {
        self.got.clear();
        self.given = 0;
    }

    fn take(&mut self, _: &mut Io, byte: u8) -> bool {
        self.got.push(byte);
        let code = match self.got[..] {
            [first, low] if first & 0xC0 == 0 => Some(u16::from(first & 0xF) << 8 | u16::from(low)),
            [first, high, low] if first & 0xC0 == 0x40 => {
                Some(u16::from(high) << 4 | u16::from(low >> 4))
            }
            _ => None,
        };
        if let Some(code) = code {
            self.code = code;
            self.got.clear();
        }
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        let c = self.code;
        self.given += 1;
        match self.given {
            1 => 0xC0,
            2 | 4 => (c >> 4) as u8,
            _ => (c << 4) as u8,
        }
    }

    fn settle(&mut self, io: &mut Io) {
        let volts = io.supply_volts() * f64::from(self.code) / 4096.0;
        // Only for a new value: a supply that moves a little would never let the solver rest.
        let now = io.out.get(self.out.unwrap_or(usize::MAX)).copied();
        if !matches!(now, Some(Out::Volts(v)) if (v - volts).abs() < 2e-4) {
            io.put(self.out, Out::Volts(volts));
        }
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        state
            .facts
            .push(("Code".to_string(), format!("{} of 4096", self.code)));
    }
}

/// Sixteen PWM outputs.
#[derive(Debug, Clone)]
struct Pca9685 {
    straps: [Pin; 6],
    enable: Pin,
    pins: [Pin; 16],
    registers: [u8; 256],
    at: u8,
    addressed: bool,
    began: f64,
    /// The end of the period up to which its edges are planned.
    planned: f64,
}

impl Pca9685 {
    fn new(io: &Io) -> Self {
        let mut registers = [0; 256];
        registers[0] = 0x11;
        registers[1] = 0x04;
        registers[0xFE] = 0x1E;
        Self {
            straps: io.row(&["A"]),
            enable: io.pin(&["OE"]),
            pins: io.row(&["LED"]),
            registers,
            at: 0,
            addressed: false,
            began: 0.0,
            planned: 0.0,
        }
    }

    fn period(&self) -> f64 {
        f64::from(u32::from(self.registers[0xFE].max(3)) + 1) * 4096.0 / 25e6
    }

    /// When in the period an output goes on and off, in steps of 4096. The bits above say always.
    fn times(&self, k: usize) -> (u16, u16) {
        let r = &self.registers[6 + 4 * k..10 + 4 * k];
        (
            u16::from_le_bytes([r[0], r[1]]) & 0x1FFF,
            u16::from_le_bytes([r[2], r[3]]) & 0x1FFF,
        )
    }

    fn level(&self, on: bool) -> Out {
        // Bit 4 of the second register turns the outputs around.
        if on == (self.registers[1] & 0x10 == 0) {
            Out::High
        } else {
            Out::Low
        }
    }

    fn plan(&mut self, io: &mut Io) {
        let asleep = self.registers[0] & 0x10 != 0 || io.is_high(self.enable, false);
        let period = self.period();
        let phase = (io.now - self.began).rem_euclid(period);
        self.planned = io.now - phase + period;
        for (k, pin) in self.pins.into_iter().enumerate() {
            let (on, off) = self.times(k);
            if asleep || off & 0x1000 != 0 || on == off && on & 0x1000 == 0 {
                io.put(pin, self.level(false));
                continue;
            }
            if on & 0x1000 != 0 {
                io.put(pin, self.level(true));
                continue;
            }
            let at = |count: u16| f64::from(count) / 4096.0 * period;
            let (rise, fall) = (at(on), at(off));
            let is_on = if rise < fall {
                (rise..fall).contains(&phase)
            } else {
                !(fall..rise).contains(&phase)
            };
            io.put(pin, self.level(is_on));
            for (t, level) in [(rise, true), (fall, false)] {
                if t > phase {
                    io.put_later(t - phase, pin, self.level(level));
                }
            }
        }
    }
}

impl Bus for Pca9685 {
    fn address(&self, io: &Io, _: Pin, _: Pin) -> u8 {
        0x40 | io.strapped(&self.straps)
    }

    fn begin(&mut self, _: &mut Io, read: bool) {
        self.addressed = read;
    }

    fn take(&mut self, io: &mut Io, byte: u8) -> bool {
        if !self.addressed {
            self.addressed = true;
            self.at = byte;
            return true;
        }
        match self.at {
            // The frequency only changes while it is asleep.
            0xFE if self.registers[0] & 0x10 == 0 => {}
            0xFA..=0xFD => {
                for k in 0..16 {
                    self.registers[6 + 4 * k + usize::from(self.at - 0xFA)] = byte;
                }
            }
            0 => {
                if self.registers[0] & 0x10 != 0 && byte & 0x10 == 0 {
                    self.began = io.now;
                }
                self.registers[0] = byte & 0x7F;
            }
            at => self.registers[usize::from(at)] = byte,
        }
        self.step();
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        let byte = self.registers[usize::from(self.at)];
        self.step();
        byte
    }

    fn end(&mut self, io: &mut Io) {
        self.plan(io);
    }

    fn start(&mut self, io: &mut Io) {
        self.plan(io);
    }

    fn settle(&mut self, io: &mut Io) {
        if io.now >= self.planned - 1e-12 {
            self.plan(io);
        }
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        let hertz = 1.0 / self.period();
        let asleep = self.registers[0] & 0x10 != 0;
        let text = if asleep {
            "asleep".to_string()
        } else {
            format!("{hertz:.0} Hz")
        };
        state.facts.push(("PWM".to_string(), text));
    }
}

impl Pca9685 {
    fn step(&mut self) {
        if self.registers[0] & 0x20 != 0 {
            self.at = self.at.wrapping_add(1);
        }
    }
}

/// SSD1306 and SH1106.
#[derive(Debug, Clone)]
pub(super) struct Oled {
    /// SH1106: its memory is 132 wide, with the picture in the middle, and it only fills a page.
    wide: bool,
    dots: Vec<[u8; 132]>,
    page: usize,
    column: usize,
    pages: [usize; 2],
    columns: [usize; 2],
    mode: u8,
    on: bool,
    inverted: bool,
    all: bool,
    mirrored: bool,
    upside_down: bool,
    command: Vec<u8>,
    /// What the next byte is: a control byte, or commands or dots until the end.
    next: Next,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Control,
    One { dots: bool },
    Rest { dots: bool },
}

impl Oled {
    fn new(wide: bool) -> Self {
        Self {
            wide,
            dots: vec![[0; 132]; 8],
            page: 0,
            column: 0,
            pages: [0, 7],
            columns: [0, 127],
            mode: 2,
            on: false,
            inverted: false,
            all: false,
            mirrored: true,
            upside_down: true,
            command: Vec::new(),
            next: Next::Control,
        }
    }

    fn arguments(command: u8) -> usize {
        match command {
            0x21 | 0x22 | 0xA3 => 2,
            0x26 | 0x27 => 6,
            0x29 | 0x2A => 5,
            0x20 | 0x81 | 0x8D | 0xA8 | 0xAD | 0xD3 | 0xD5 | 0xD9 | 0xDA | 0xDB => 1,
            _ => 0,
        }
    }

    fn command(&mut self, byte: u8) {
        self.command.push(byte);
        if self.command.len() <= Self::arguments(self.command[0]) {
            return;
        }
        let c = std::mem::take(&mut self.command);
        match c[0] {
            0x00..=0x0F => self.column = self.column & 0xF0 | usize::from(c[0]),
            0x10..=0x1F => self.column = self.column & 0x0F | usize::from(c[0] & 0xF) << 4,
            0x20 => self.mode = c[1] & 3,
            0x21 => {
                self.columns = [usize::from(c[1] & 0x7F), usize::from(c[2] & 0x7F)];
                self.column = self.columns[0];
            }
            0x22 => {
                self.pages = [usize::from(c[1] & 7), usize::from(c[2] & 7)];
                self.page = self.pages[0];
            }
            // As modules are mounted, both of these on is the right way up.
            0xA0 | 0xA1 => self.mirrored = c[0] == 0xA0,
            0xC0 | 0xC8 => self.upside_down = c[0] == 0xC0,
            0xA4 | 0xA5 => self.all = c[0] == 0xA5,
            0xA6 | 0xA7 => self.inverted = c[0] == 0xA7,
            0xAE | 0xAF => self.on = c[0] == 0xAF,
            0xB0..=0xB7 => self.page = usize::from(c[0] & 7),
            _ => {}
        }
    }

    fn put(&mut self, byte: u8) {
        self.dots[self.page][self.column.min(131)] = byte;
        let mode = if self.wide { 2 } else { self.mode };
        let next = |at: &mut usize, [from, to]: [usize; 2]| {
            let end = *at >= to;
            *at = if end { from } else { *at + 1 };
            end
        };
        match mode {
            0 => {
                if next(&mut self.column, self.columns) {
                    next(&mut self.page, self.pages);
                }
            }
            1 => {
                if next(&mut self.page, self.pages) {
                    next(&mut self.column, self.columns);
                }
            }
            _ => self.column = (self.column + 1) % if self.wide { 132 } else { 128 },
        }
    }

    fn screen(&self) -> Screen {
        let mut dots = String::with_capacity(2048);
        let left = if self.wide { 2 } else { 0 };
        for y in 0..64 {
            let row = if self.upside_down { 63 - y } else { y };
            for eight in 0..16 {
                let byte: u8 = (0..8)
                    .map(|k| {
                        let x = eight * 8 + k;
                        let x = if self.mirrored { 127 - x } else { x };
                        let lit = self.dots[row / 8][left + x] >> (row % 8) & 1 == 1;
                        u8::from(self.on && ((lit || self.all) != self.inverted)) << (7 - k)
                    })
                    .sum();
                let _ = write!(dots, "{byte:02X}");
            }
        }
        Screen {
            width: 128,
            height: 64,
            dots,
        }
    }
}

impl Bus for Oled {
    fn address(&self, io: &Io, _: Pin, _: Pin) -> u8 {
        0x3C | u8::from(io.is_high(io.pin(&["SA0", "ADDR", "D/C", "DC"]), false))
    }

    fn begin(&mut self, _: &mut Io, _: bool) {
        self.next = Next::Control;
    }

    fn take(&mut self, _: &mut Io, byte: u8) -> bool {
        match self.next {
            Next::Control => {
                let dots = byte & 0x40 != 0;
                self.next = if byte & 0x80 != 0 {
                    Next::One { dots }
                } else {
                    Next::Rest { dots }
                };
            }
            Next::One { dots } | Next::Rest { dots } => {
                if dots {
                    self.put(byte);
                } else {
                    self.command(byte);
                }
                if matches!(self.next, Next::One { .. }) {
                    self.next = Next::Control;
                }
            }
        }
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        u8::from(!self.on) << 6
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        state.facts.push((
            "Display".to_string(),
            if self.on { "on" } else { "off" }.into(),
        ));
        state.screen = Some(self.screen());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_become_dates_and_back() {
        for (day, expected) in [
            (0, (0, 1, 1)),
            (59, (0, 2, 29)),
            (366, (1, 1, 1)),
            (9497, (26, 1, 1)),
        ] {
            assert_eq!(date(day), expected);
            let (y, m, d) = expected;
            assert_eq!(days(y, m, d), day);
        }
    }

    #[test]
    fn a_memory_says_its_size_in_its_name() {
        for (part, kbit) in [
            ("24LC256", 256),
            ("CAT24C04", 4),
            ("M24C02-FMN", 2),
            ("AT24CS32", 32),
        ] {
            assert_eq!(kilobits(part, "24"), kbit, "{part}");
        }
    }
}
