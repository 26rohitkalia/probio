//! Devices that speak on a single wire, where the length of a pulse says what it means.

use super::{crc8, Chip, DeviceState, Io, Kind, Make, Measured, Out, Pin, Settings};
use super::{HUMIDITY, TEMPERATURE};

pub(super) fn kind_of(up: &str, has: &dyn Fn(&str) -> bool) -> Option<Kind> {
    let is = |words: &[&str]| words.iter().any(|w| up.contains(w));
    let kind = |make: Make, measures: &'static [Measured], about: &'static str| {
        Some(Kind {
            make,
            measures,
            about,
        })
    };
    if is(&["DS18B20", "DS18S20", "DS1822"]) && has("DQ") {
        kind(|io, _, s| Box::new(Ds18b20::new(io, s)), &[TEMPERATURE], "")
    } else if is(&["DHT11", "DHT22", "AM2302", "AM2301"]) && (has("DATA") || has("SDA")) {
        kind(
            |io, up, s| Box::new(Dht::new(io, up.contains("DHT11"), s)),
            &[TEMPERATURE, HUMIDITY],
            "",
        )
    } else if is(&["WS2812", "WS2811", "WS2813", "SK6812", "WS2815"]) && has("DIN") {
        kind(
            |io, _, _| Box::new(Pixel::new(io)),
            &[],
            "the current its light takes is not simulated",
        )
    } else {
        None
    }
}

/// An RGB LED with a chip in it. It takes the first 24 bits and passes on the others.
#[derive(Debug, Clone)]
struct Pixel {
    input: Pin,
    out: Pin,
    rose: f64,
    fell: f64,
    count: u32,
    shift: u32,
    lit: u32,
    changes: u32,
}

impl Pixel {
    fn new(io: &Io) -> Self {
        Self {
            input: io.pin(&["DIN", "DI"]),
            out: io.pin(&["DOUT", "DO"]),
            rose: 0.0,
            fell: 0.0,
            count: 0,
            shift: 0,
            lit: 0,
            changes: 0,
        }
    }

    /// The end of a frame. Older chips wait for 50 µs, newer ones for 280.
    fn finish(&mut self, now: f64) {
        if self.count > 0 && now - self.fell > 50e-6 {
            if self.count >= 24 {
                self.changes += u32::from(self.lit != self.shift);
                self.lit = self.shift;
            }
            self.count = 0;
        }
    }
}

impl Chip for Pixel {
    fn start(&mut self, io: &mut Io) {
        io.level(self.out, false);
    }

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if Some(pin) != self.input {
            return;
        }
        if up {
            self.finish(io.now);
            self.rose = io.now;
            if self.count >= 24 {
                io.level(self.out, true);
            }
            return;
        }
        self.fell = io.now;
        if self.count >= 24 {
            io.level(self.out, false);
        } else {
            let one = io.now - self.rose > 0.55e-6;
            self.shift = (self.shift << 1 | u32::from(one)) & 0xFF_FFFF;
        }
        self.count += 1;
    }

    fn wake(&mut self, io: &mut Io) {
        if !io.is_high(self.input, false) {
            self.finish(io.now);
        }
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        let [_, green, red, blue] = self.lit.to_be_bytes();
        state.color = Some([red, green, blue]);
        state.facts.push((
            "Colour".to_string(),
            format!("red {red}, green {green}, blue {blue}"),
        ));
        state
            .facts
            .push(("Changes".to_string(), self.changes.to_string()));
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

/// It waits until its line was held low for a while, and answers with 40 bits.
#[derive(Debug, Clone)]
struct Dht {
    data: Pin,
    coarse: bool,
    bytes: [u8; 5],
    fell: f64,
    talking_until: f64,
    answers: u32,
}

impl Dht {
    fn bytes(coarse: bool, s: &Settings) -> [u8; 5] {
        let (t, h) = (s.of("temp"), s.of("humidity"));
        let [h0, h1, t0, t1] = if coarse {
            let t = t.clamp(0.0, 60.0);
            [
                h.round() as u8,
                0,
                t as u8,
                (t.fract() * 10.0).round() as u8,
            ]
        } else {
            let [h0, h1] = ((h * 10.0).round() as u16).to_be_bytes();
            let [t0, t1] = ((t.abs() * 10.0).round() as u16).to_be_bytes();
            [h0, h1, t0 | u8::from(t < 0.0) << 7, t1]
        };
        let sum = [h0, h1, t0, t1].into_iter().fold(0u8, u8::wrapping_add);
        [h0, h1, t0, t1, sum]
    }

    fn new(io: &Io, coarse: bool, s: &Settings) -> Self {
        Self {
            data: io.pin(&["DATA", "SDA"]),
            coarse,
            bytes: Self::bytes(coarse, s),
            fell: f64::MAX,
            talking_until: 0.0,
            answers: 0,
        }
    }
}

impl Chip for Dht {
    fn sense(&mut self, s: &Settings) {
        self.bytes = Self::bytes(self.coarse, s);
    }

    fn start(&mut self, _: &mut Io) {}

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if Some(pin) != self.data || io.now < self.talking_until {
            return;
        }
        if !up {
            self.fell = io.now;
            return;
        }
        let needed = if self.coarse { 17e-3 } else { 0.8e-3 };
        if io.now - self.fell < needed {
            return;
        }
        let mut t = 30e-6;
        let mut pulse = |io: &mut Io, low: f64, high: f64| {
            io.put_later(t, self.data, Out::Low);
            io.put_later(t + low, self.data, Out::Open);
            t += low + high;
        };
        pulse(io, 80e-6, 80e-6);
        for byte in self.bytes {
            for k in (0..8).rev() {
                let one = byte >> k & 1 == 1;
                pulse(io, 50e-6, if one { 70e-6 } else { 26e-6 });
            }
        }
        pulse(io, 50e-6, 0.0);
        self.talking_until = io.now + t;
        self.answers += 1;
        self.fell = f64::MAX;
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        state
            .facts
            .push(("Answers".to_string(), self.answers.to_string()));
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Not spoken to until the next reset.
    Rest,
    Rom,
    /// The 64 bits of an address are compared.
    Match,
    /// Each bit of the address, its opposite, and which of the two to go on with.
    Search(u8),
    Function,
    Write,
    Read,
    /// It answers with ones once it is done.
    Convert,
}

#[derive(Debug, Clone)]
struct Ds18b20 {
    data: Pin,
    rom: [u8; 8],
    /// Temperature, two alarm limits, settings, three reserved bytes and a checksum.
    scratch: [u8; 9],
    temperature: f64,
    step: Step,
    bits: usize,
    shift: u8,
    fell: f64,
    mine: bool,
    done_at: f64,
    conversions: u32,
}

impl Ds18b20 {
    fn new(io: &Io, s: &Settings) -> Self {
        let mut rom: [u8; 8] = [0x28, 0x50, 0x72, 0x6F, 0x62, 0x69, 0x6F, 0];
        // Those on the same line need different numbers.
        for byte in io.nodes.iter().flat_map(|n| n.bytes()) {
            rom[6] = rom[6].wrapping_mul(31).wrapping_add(byte);
        }
        rom[7] = crc8(&rom[..7], true);
        let mut scratch = [0x50, 0x05, 0x4B, 0x46, 0x7F, 0xFF, 0x0C, 0x10, 0];
        scratch[8] = crc8(&scratch[..8], true);
        Self {
            data: io.pin(&["DQ"]),
            rom,
            scratch,
            temperature: s.of("temp"),
            step: Step::Rest,
            bits: 0,
            shift: 0,
            fell: 0.0,
            mine: false,
            done_at: 0.0,
            conversions: 0,
        }
    }

    fn go(&mut self, step: Step) {
        self.step = step;
        self.bits = 0;
        self.shift = 0;
    }

    /// The bit it puts in the slot that begins now, if it is its turn.
    fn says(&self, now: f64) -> Option<bool> {
        let bit = |bytes: &[u8]| {
            bytes
                .get(self.bits / 8)
                .map_or(true, |b| b >> (self.bits % 8) & 1 == 1)
        };
        match self.step {
            Step::Read => Some(bit(&self.scratch)),
            Step::Convert => Some(now >= self.done_at),
            Step::Search(0) => Some(bit(&self.rom)),
            Step::Search(1) => Some(!bit(&self.rom)),
            _ => None,
        }
    }

    fn hears(&mut self, now: f64, one: bool) {
        match self.step {
            Step::Rom | Step::Function | Step::Write => {
                self.shift = self.shift >> 1 | u8::from(one) << 7;
                self.bits += 1;
                if self.bits % 8 == 0 {
                    self.byte(now);
                }
            }
            Step::Match => {
                if (self.rom[self.bits / 8] >> (self.bits % 8) & 1 == 1) != one {
                    self.go(Step::Rest);
                    return;
                }
                self.bits += 1;
                if self.bits == 64 {
                    self.go(Step::Function);
                }
            }
            Step::Search(2) => {
                if (self.rom[self.bits / 8] >> (self.bits % 8) & 1 == 1) != one {
                    self.go(Step::Rest);
                    return;
                }
                self.bits += 1;
                self.step = if self.bits == 64 {
                    Step::Rest
                } else {
                    Step::Search(0)
                };
            }
            Step::Search(k) => self.step = Step::Search(k + 1),
            Step::Read => self.bits += 1,
            Step::Convert | Step::Rest => {}
        }
    }

    fn byte(&mut self, now: f64) {
        match (self.step, self.shift) {
            (Step::Rom, 0xCC) => self.go(Step::Function),
            (Step::Rom, 0x55) => self.go(Step::Match),
            (Step::Rom, 0xF0) => self.go(Step::Search(0)),
            (Step::Function, 0x44) => {
                let bits = u32::from(self.scratch[4] >> 5 & 3);
                self.done_at = now + 93.75e-3 * f64::from(1 << bits);
                let raw = (self.temperature * 16.0).round() as i16;
                let raw = raw >> (3 - bits) << (3 - bits);
                self.scratch[..2].copy_from_slice(&raw.to_le_bytes());
                self.scratch[8] = crc8(&self.scratch[..8], true);
                self.conversions += 1;
                self.go(Step::Convert);
            }
            (Step::Function, 0xBE) => self.go(Step::Read),
            (Step::Function, 0x4E) => self.go(Step::Write),
            (Step::Write, byte) => {
                self.scratch[1 + self.bits / 8] = byte;
                self.scratch[8] = crc8(&self.scratch[..8], true);
                if self.bits == 24 {
                    self.go(Step::Rest);
                }
            }
            _ => self.go(Step::Rest),
        }
    }
}

impl Chip for Ds18b20 {
    fn feeds_from(&self) -> Pin {
        self.data
    }

    fn sense(&mut self, s: &Settings) {
        self.temperature = s.of("temp");
    }

    fn start(&mut self, _: &mut Io) {}

    fn edge(&mut self, io: &mut Io, pin: usize, up: bool) {
        if Some(pin) != self.data {
            return;
        }
        if !up {
            self.fell = io.now;
            if self.mine {
                return;
            }
            if self.says(io.now) == Some(false) {
                io.put(self.data, Out::Low);
                io.put_later(30e-6, self.data, Out::Open);
            }
            return;
        }
        if std::mem::take(&mut self.mine) {
            return;
        }
        let low = io.now - self.fell;
        if low > 400e-6 {
            // A reset. It says that it is there.
            io.put_later(30e-6, self.data, Out::Low);
            io.put_later(150e-6, self.data, Out::Open);
            self.mine = true;
            self.go(Step::Rom);
        } else {
            self.hears(io.now, low < 15e-6);
        }
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        state
            .facts
            .push(("Conversions".to_string(), self.conversions.to_string()));
        let rom = format!("{:016X}", u64::from_be_bytes(self.rom));
        state.facts.push(("Address".to_string(), rom));
    }

    fn boxed(&self) -> Box<dyn Chip> {
        Box::new(self.clone())
    }
}
