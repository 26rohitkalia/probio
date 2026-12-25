//! Sensors on I²C.

use super::i2c::{Bus, OnI2c, Words};
use super::{crc8, DeviceState, Io, Kind, Make, Measured, Pin, Settings, HUMIDITY, TEMPERATURE};

const PRESSURE: Measured = ("pressure", "Pressure", "hPa", 1013.25, 300.0, 1100.0);
const LIGHT: Measured = ("lux", "Light", "lx", 300.0, 0.0, 54_000.0);
const MOTION: &[Measured] = &[
    ("ax", "Acceleration X", "g", 0.0, -16.0, 16.0),
    ("ay", "Acceleration Y", "g", 0.0, -16.0, 16.0),
    ("az", "Acceleration Z", "g", 1.0, -16.0, 16.0),
    ("gx", "Turning X", "°/s", 0.0, -2000.0, 2000.0),
    ("gy", "Turning Y", "°/s", 0.0, -2000.0, 2000.0),
    ("gz", "Turning Z", "°/s", 0.0, -2000.0, 2000.0),
    TEMPERATURE,
];

pub(super) fn kind_of(up: &str) -> Option<Kind> {
    let has = |words: &[&str]| words.iter().any(|w| up.contains(w));
    let kind = |make: Make, measures: &'static [Measured]| {
        Some(Kind {
            make,
            measures,
            about: "",
        })
    };
    if has(&["BME280", "BMP280"]) {
        const BOTH: &[Measured] = &[TEMPERATURE, HUMIDITY, PRESSURE];
        kind(
            |io, up, s| Box::new(OnI2c::new(io, Bosch::new(io, up.contains("BME"), s))),
            if has(&["BME"]) {
                BOTH
            } else {
                &[TEMPERATURE, PRESSURE]
            },
        )
    } else if has(&["LM75", "TMP102", "TMP117", "MCP9808", "TMP75"]) {
        kind(
            |io, up, s| Box::new(OnI2c::new(io, Thermometer::new(io, up, s))),
            &[TEMPERATURE],
        )
    } else if has(&["SHT30", "SHT31", "SHT35", "SHT3X", "SHTC3", "SHT4"]) {
        kind(
            |io, up, s| Box::new(OnI2c::new(io, Sensirion::new(io, up, s))),
            &[TEMPERATURE, HUMIDITY],
        )
    } else if has(&["SI7021", "HTU21", "SHT21", "HTU20"]) {
        kind(
            |io, _, s| Box::new(OnI2c::new(io, Si7021::new(s))),
            &[TEMPERATURE, HUMIDITY],
        )
    } else if has(&["AHT10", "AHT20", "AHT21"]) {
        kind(
            |io, _, s| Box::new(OnI2c::new(io, Aht20::new(s))),
            &[TEMPERATURE, HUMIDITY],
        )
    } else if has(&["BH1750"]) {
        kind(
            |io, _, s| Box::new(OnI2c::new(io, Bh1750::new(io, s))),
            &[LIGHT],
        )
    } else if has(&["MPU-6050", "MPU6050", "GY-521"]) {
        kind(
            |io, _, s| Box::new(OnI2c::new(io, Mpu6050::new(io, s))),
            MOTION,
        )
    } else if has(&["INA219"]) {
        kind(|io, _, _| Box::new(OnI2c::new(io, Ina219::new(io))), &[])
    } else {
        None
    }
}

/// BME280 and BMP280. A program undoes the errors of its chip with numbers it reads from it, so the
/// raw values are those that come out right with the numbers here.
#[derive(Debug, Clone)]
struct Bosch {
    choice: Pin,
    registers: [u8; 256],
    data: [u8; 8],
    at: u8,
    addressed: bool,
}

const DIG_T: [f64; 3] = [27_504.0, 26_435.0, -1000.0];
const DIG_P: [f64; 9] = [
    36_477.0, -10_685.0, 3024.0, 2855.0, 140.0, -7.0, 15_500.0, -14_600.0, 6000.0,
];
const DIG_H: [f64; 6] = [75.0, 362.0, 0.0, 313.0, 50.0, 30.0];

/// The formulas of the datasheet: a temperature on a finer scale, the pressure and the humidity.
fn fine_temperature(raw: f64) -> f64 {
    let a = (raw / 16_384.0 - DIG_T[0] / 1024.0) * DIG_T[1];
    let b = raw / 131_072.0 - DIG_T[0] / 8192.0;
    a + b * b * DIG_T[2]
}

fn pressure(raw: f64, fine: f64) -> f64 {
    let p = &DIG_P;
    let a = fine / 2.0 - 64_000.0;
    let b = (a * a * p[5] / 32_768.0 + a * p[4] * 2.0) / 4.0 + p[3] * 65_536.0;
    let c = (p[2] * a * a / 524_288.0 + p[1] * a) / 524_288.0;
    let c = (1.0 + c / 32_768.0) * p[0];
    let x = (1_048_576.0 - raw - b / 4096.0) * 6250.0 / c;
    x + (p[8] * x * x / 2_147_483_648.0 + x * p[7] / 32_768.0 + p[6]) / 16.0
}

fn humidity(raw: f64, fine: f64) -> f64 {
    let h = &DIG_H;
    let a = fine - 76_800.0;
    let x = (raw - (h[3] * 64.0 + h[4] / 16_384.0 * a))
        * (h[1] / 65_536.0 * (1.0 + h[5] / 67_108_864.0 * a * (1.0 + h[2] / 67_108_864.0 * a)));
    x * (1.0 - h[0] * x / 524_288.0)
}

/// The raw value at which a formula gives `wanted`.
fn solve(wanted: f64, most: f64, formula: impl Fn(f64) -> f64) -> u32 {
    let rising = formula(most) > formula(0.0);
    let (mut low, mut high) = (0.0, most);
    for _ in 0..40 {
        let middle = (low + high) / 2.0;
        if (formula(middle) < wanted) == rising {
            low = middle;
        } else {
            high = middle;
        }
    }
    low.round() as u32
}

impl Bosch {
    /// Pressure, temperature and humidity as its registers have them.
    fn raw(s: &Settings) -> [u8; 8] {
        let t = solve(s.of("temp") * 5120.0, 1_048_575.0, fine_temperature);
        let fine = fine_temperature(f64::from(t));
        let p = solve(s.of("pressure") * 100.0, 1_048_575.0, |r| pressure(r, fine));
        let h = solve(s.of("humidity"), 65_535.0, |r| humidity(r, fine));
        let twenty = |v: u32| [(v >> 12) as u8, (v >> 4) as u8, (v << 4) as u8];
        let ([p0, p1, p2], [t0, t1, t2]) = (twenty(p), twenty(t));
        [p0, p1, p2, t0, t1, t2, (h >> 8) as u8, h as u8]
    }

    fn new(io: &Io, damp: bool, s: &Settings) -> Self {
        let mut registers = [0; 256];
        let words = DIG_T.iter().chain(&DIG_P).enumerate();
        for (k, value) in words {
            let [low, high] = (*value as i32 as u16).to_le_bytes();
            registers[0x88 + 2 * k] = low;
            registers[0x89 + 2 * k] = high;
        }
        registers[0xD0] = if damp { 0x60 } else { 0x58 };
        if damp {
            let h = DIG_H.map(|v| v as i32);
            registers[0xA1] = h[0] as u8;
            registers[0xE1] = h[1] as u8;
            registers[0xE2] = (h[1] >> 8) as u8;
            registers[0xE3] = h[2] as u8;
            registers[0xE4] = (h[3] >> 4) as u8;
            registers[0xE5] = (h[3] & 0xF | (h[4] & 0xF) << 4) as u8;
            registers[0xE6] = (h[4] >> 4) as u8;
            registers[0xE7] = h[5] as u8;
        }
        Self {
            choice: io.pin(&["SDO", "ADDR"]),
            registers,
            data: Self::raw(s),
            at: 0,
            addressed: false,
        }
    }

    /// Before the first measurement it has these.
    fn forget(&mut self) {
        self.registers[0xF7..0xFF].copy_from_slice(&[0x80, 0, 0, 0x80, 0, 0, 0x80, 0]);
        self.registers[0xF2..0xF6].fill(0);
    }
}

impl Bus for Bosch {
    fn sense(&mut self, s: &Settings) {
        self.data = Self::raw(s);
        // It measures all the time in this mode.
        if self.registers[0xF4] & 3 == 3 {
            self.registers[0xF7..0xFF].copy_from_slice(&self.data);
        }
    }

    fn address(&self, io: &Io, _: Pin, _: Pin) -> u8 {
        0x76 | u8::from(io.is_high(self.choice, false))
    }

    fn start(&mut self, _: &mut Io) {
        self.forget();
    }

    fn begin(&mut self, _: &mut Io, read: bool) {
        self.addressed = read;
    }

    fn take(&mut self, _: &mut Io, byte: u8) -> bool {
        // Each value comes with its own register number.
        if !self.addressed {
            self.at = byte;
            self.addressed = true;
            return true;
        }
        self.addressed = false;
        match self.at {
            0xE0 if byte == 0xB6 => self.forget(),
            0xF2 | 0xF4 | 0xF5 => {
                self.registers[usize::from(self.at)] = byte;
                if self.at == 0xF4 && byte & 3 != 0 {
                    self.registers[0xF7..0xFF].copy_from_slice(&self.data);
                    // A single measurement is over by the time anybody asks.
                    if byte & 3 != 3 {
                        self.registers[0xF4] &= !3;
                    }
                }
            }
            _ => {}
        }
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        let byte = self.registers[usize::from(self.at)];
        self.at = self.at.wrapping_add(1);
        byte
    }
}

#[derive(Debug, Clone)]
struct Thermometer {
    base: u8,
    straps: [Pin; 3],
    /// It chooses between four addresses with one pin.
    choice: Pin,
    temperature: f64,
    kind: Degrees,
    words: Words,
    settings: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Degrees {
    Lm75,
    Tmp102,
    Tmp117,
    Mcp9808,
}

impl Thermometer {
    fn new(io: &Io, up: &str, s: &Settings) -> Self {
        let kind = if up.contains("MCP9808") {
            Degrees::Mcp9808
        } else if up.contains("TMP117") {
            Degrees::Tmp117
        } else if up.contains("TMP102") {
            Degrees::Tmp102
        } else {
            Degrees::Lm75
        };
        Self {
            base: if kind == Degrees::Mcp9808 { 0x18 } else { 0x48 },
            straps: io.row(&["A"]),
            choice: io.pin(&["ADD0"]),
            temperature: s.of("temp"),
            kind,
            words: Words::default(),
            settings: match kind {
                Degrees::Tmp102 => 0x60A0,
                Degrees::Tmp117 => 0x2220,
                _ => 0,
            },
        }
    }

    fn reading(&self) -> u16 {
        let t = self.temperature;
        let steps = |per_degree: f64, shift: u32| ((t * per_degree).round() as i16) << shift;
        match self.kind {
            Degrees::Lm75 => steps(8.0, 5) as u16,
            Degrees::Tmp102 => steps(16.0, 4) as u16,
            Degrees::Tmp117 => steps(128.0, 0) as u16,
            Degrees::Mcp9808 => steps(16.0, 0) as u16 & 0x1FFF,
        }
    }
}

impl Bus for Thermometer {
    fn sense(&mut self, s: &Settings) {
        self.temperature = s.of("temp");
    }

    fn address(&self, io: &Io, data: Pin, clock: Pin) -> u8 {
        self.base
            | if self.choice.is_some() {
                io.wired_to(self.choice, data, clock)
            } else {
                io.strapped(&self.straps)
            }
    }

    fn begin(&mut self, _: &mut Io, read: bool) {
        self.words.begin(read);
    }

    fn take(&mut self, _: &mut Io, byte: u8) -> bool {
        if let Some((1, value)) = self.words.take(byte) {
            self.settings = value;
        }
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        let (kind, reading, settings) = (self.kind, self.reading(), self.settings);
        self.words.give(|at| match (kind, at) {
            (Degrees::Mcp9808, 6) => 0x0054,
            (Degrees::Mcp9808, 7) => 0x0400,
            (Degrees::Mcp9808, 0) => 0x001F,
            (Degrees::Tmp117, 0xF) => 0x0117,
            (Degrees::Tmp117, 1) => settings | 0x2000,
            (Degrees::Mcp9808, 5) | (_, 0) => reading,
            (_, 1) => settings,
            _ => 0,
        })
    }
}

/// SHT3x and SHTC3: commands of two bytes, results with a checksum after every two.
#[derive(Debug, Clone)]
struct Sensirion {
    kind: Sensirions,
    choice: Pin,
    results: [[u8; 3]; 2],
    command: Vec<u8>,
    answer: Vec<u8>,
    given: usize,
    ready_at: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sensirions {
    Sht3x,
    Shtc3,
    Sht4x,
}

fn checked(value: u16) -> [u8; 3] {
    let [high, low] = value.to_be_bytes();
    [high, low, crc8(&[high, low], false)]
}

impl Sensirion {
    fn results(kind: Sensirions, s: &Settings) -> [[u8; 3]; 2] {
        let part = |x: f64| (x.clamp(0.0, 1.0) * 65_535.0).round() as u16;
        let h = s.of("humidity");
        let damp = if kind == Sensirions::Sht4x {
            part((h + 6.0) / 125.0)
        } else {
            part(h / 100.0)
        };
        [checked(part((s.of("temp") + 45.0) / 175.0)), checked(damp)]
    }

    fn new(io: &Io, up: &str, s: &Settings) -> Self {
        let kind = if up.contains("SHTC3") {
            Sensirions::Shtc3
        } else if up.contains("SHT4") {
            Sensirions::Sht4x
        } else {
            Sensirions::Sht3x
        };
        Self {
            kind,
            choice: io.pin(&["ADDR"]),
            results: Self::results(kind, s),
            command: Vec::new(),
            answer: Vec::new(),
            given: 0,
            ready_at: 0.0,
        }
    }

    fn run(&mut self, now: f64, command: u16) {
        let [t, h] = self.results;
        let both = [t, h].concat();
        self.given = 0;
        let (answer, seconds) = match (self.kind, command >> 8, command) {
            (Sensirions::Sht3x, 0x24 | 0x2C, _) => (both, 13e-3),
            (Sensirions::Sht3x, 0xE0, _) => (both, 0.0),
            (Sensirions::Sht3x, 0xF3, 0xF32D) => (checked(0).to_vec(), 0.0),
            (Sensirions::Shtc3, _, 0x7866 | 0x7CA2 | 0x609C | 0x6458) => (both, 11e-3),
            (Sensirions::Shtc3, _, 0x58E0 | 0x5C24 | 0x401A | 0x44DE) => ([h, t].concat(), 11e-3),
            (Sensirions::Shtc3, _, 0xEFC8) => (checked(0x0887).to_vec(), 0.0),
            (Sensirions::Sht4x, _, 0xFD | 0xF6 | 0xE0) => (both, 8e-3),
            (Sensirions::Sht4x, _, 0x89) => ([checked(0x0F1A), checked(0x4B2D)].concat(), 0.0),
            _ => (Vec::new(), 0.0),
        };
        self.answer = answer;
        self.ready_at = now + seconds;
    }
}

impl Bus for Sensirion {
    fn sense(&mut self, s: &Settings) {
        self.results = Self::results(self.kind, s);
    }

    fn address(&self, io: &Io, _: Pin, _: Pin) -> u8 {
        match self.kind {
            Sensirions::Shtc3 => 0x70,
            _ => 0x44 | u8::from(io.is_high(self.choice, false)),
        }
    }

    /// It doesn't answer while it has nothing to say.
    fn answers(&mut self, io: &Io, own: u8, called: u8, read: bool) -> bool {
        own == called && (!read || !self.answer.is_empty() && io.now >= self.ready_at)
    }

    fn begin(&mut self, _: &mut Io, _: bool) {
        self.command.clear();
    }

    fn take(&mut self, io: &mut Io, byte: u8) -> bool {
        self.command.push(byte);
        if self.kind == Sensirions::Sht4x {
            self.run(io.now, u16::from(byte));
        } else if let [high, low] = self.command[..] {
            self.run(io.now, u16::from_be_bytes([high, low]));
        }
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        self.given += 1;
        self.answer.get(self.given - 1).copied().unwrap_or(0xFF)
    }
}

#[derive(Debug, Clone)]
struct Si7021 {
    temperature: u16,
    humidity: u16,
    answer: Vec<u8>,
    given: usize,
}

impl Si7021 {
    fn new(s: &Settings) -> Self {
        let part = |x: f64| (x.clamp(0.0, 1.0) * 65_535.0).round() as u16 & !3;
        Self {
            temperature: part((s.of("temp") + 46.85) / 175.72),
            // The bit says which of the two it is.
            humidity: part((s.of("humidity") + 6.0) / 125.0) | 2,
            answer: Vec::new(),
            given: 0,
        }
    }
}

impl Bus for Si7021 {
    fn sense(&mut self, s: &Settings) {
        let new = Self::new(s);
        (self.temperature, self.humidity) = (new.temperature, new.humidity);
    }

    fn address(&self, _: &Io, _: Pin, _: Pin) -> u8 {
        0x40
    }

    fn begin(&mut self, _: &mut Io, _: bool) {
        self.given = 0;
    }

    fn take(&mut self, _: &mut Io, byte: u8) -> bool {
        // This one's checksum starts at zero.
        let with_check = |v: u16| {
            let [high, low] = v.to_be_bytes();
            let mut c = 0u8;
            for b in [high, low] {
                c ^= b;
                for _ in 0..8 {
                    c = c << 1 ^ if c & 0x80 != 0 { 0x31 } else { 0 };
                }
            }
            vec![high, low, c]
        };
        self.answer = match byte {
            0xE3 | 0xF3 | 0xE0 => with_check(self.temperature),
            0xE5 | 0xF5 => with_check(self.humidity),
            0xE7 => vec![0x3A],
            0xFC => vec![0x15, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF],
            _ => Vec::new(),
        };
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        self.given += 1;
        self.answer.get(self.given - 1).copied().unwrap_or(0xFF)
    }
}

#[derive(Debug, Clone)]
struct Aht20 {
    data: [u8; 5],
    measured: bool,
    busy_until: f64,
    first: bool,
    given: usize,
}

impl Aht20 {
    fn new(s: &Settings) -> Self {
        let part = |x: f64| (x.clamp(0.0, 0.999_999) * 1_048_576.0) as u32;
        let (h, t) = (
            part(s.of("humidity") / 100.0),
            part((s.of("temp") + 50.0) / 200.0),
        );
        Self {
            data: [
                (h >> 12) as u8,
                (h >> 4) as u8,
                (h << 4) as u8 | (t >> 16) as u8,
                (t >> 8) as u8,
                t as u8,
            ],
            measured: false,
            busy_until: 0.0,
            first: true,
            given: 0,
        }
    }
}

impl Bus for Aht20 {
    fn sense(&mut self, s: &Settings) {
        self.data = Self::new(s).data;
    }

    fn address(&self, _: &Io, _: Pin, _: Pin) -> u8 {
        0x38
    }

    fn begin(&mut self, _: &mut Io, _: bool) {
        self.first = true;
        self.given = 0;
    }

    fn take(&mut self, io: &mut Io, byte: u8) -> bool {
        if std::mem::take(&mut self.first) && byte == 0xAC {
            self.measured = true;
            self.busy_until = io.now + 75e-3;
        }
        true
    }

    fn give(&mut self, io: &mut Io) -> u8 {
        let status = 0x18 | u8::from(io.now < self.busy_until) << 7;
        self.given += 1;
        match self.given {
            1 => status,
            k @ 2..=6 if self.measured => self.data[k - 2],
            7 if self.measured => {
                let mut all = vec![status];
                all.extend(self.data);
                crc8(&all, false)
            }
            _ => 0,
        }
    }
}

#[derive(Debug, Clone)]
struct Bh1750 {
    choice: Pin,
    lux: f64,
    fine: bool,
    measured: bool,
    given: usize,
}

impl Bh1750 {
    fn new(io: &Io, s: &Settings) -> Self {
        Self {
            choice: io.pin(&["ADDR", "ADD"]),
            lux: s.of("lux"),
            fine: false,
            measured: false,
            given: 0,
        }
    }
}

impl Bus for Bh1750 {
    fn sense(&mut self, s: &Settings) {
        self.lux = s.of("lux");
    }

    fn address(&self, io: &Io, _: Pin, _: Pin) -> u8 {
        if io.is_high(self.choice, false) {
            0x5C
        } else {
            0x23
        }
    }

    fn begin(&mut self, _: &mut Io, _: bool) {
        self.given = 0;
    }

    fn take(&mut self, _: &mut Io, byte: u8) -> bool {
        if matches!(byte, 0x10 | 0x11 | 0x13 | 0x20 | 0x21 | 0x23) {
            self.measured = true;
            self.fine = byte & 3 == 1;
        }
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        let counts = self.lux * 1.2 * if self.fine { 2.0 } else { 1.0 };
        let raw = if self.measured {
            counts.round().min(65_535.0) as u16
        } else {
            0
        };
        self.given += 1;
        raw.to_be_bytes()
            .get(self.given - 1)
            .copied()
            .unwrap_or(0xFF)
    }
}

#[derive(Debug, Clone)]
struct Mpu6050 {
    choice: Pin,
    /// Three of acceleration, three of turning, and the temperature.
    motion: [f64; 7],
    registers: [u8; 128],
    at: u8,
    addressed: bool,
}

const MOVES: [&str; 7] = ["ax", "ay", "az", "gx", "gy", "gz", "temp"];

impl Mpu6050 {
    fn new(io: &Io, s: &Settings) -> Self {
        Self {
            choice: io.pin(&["AD0"]),
            motion: MOVES.map(|k| s.of(k)),
            registers: [0; 128],
            at: 0,
            addressed: false,
        }
    }

    fn refresh(&mut self) {
        let r = &mut self.registers;
        if r[0x6B] & 0x40 != 0 {
            return;
        }
        let g = 16_384.0 / f64::from(1 << (r[0x1C] >> 3 & 3));
        let turn = 131.0 / f64::from(1 << (r[0x1B] >> 3 & 3));
        let m = self.motion;
        let values = [
            m[0] * g,
            m[1] * g,
            m[2] * g,
            (m[6] - 36.53) * 340.0,
            m[3] * turn,
            m[4] * turn,
            m[5] * turn,
        ];
        for (k, v) in values.into_iter().enumerate() {
            let word = v.round().clamp(-32_768.0, 32_767.0) as i16;
            r[0x3B + 2 * k..0x3D + 2 * k].copy_from_slice(&word.to_be_bytes());
        }
        // New data is there.
        r[0x3A] |= 1;
    }
}

impl Bus for Mpu6050 {
    fn sense(&mut self, s: &Settings) {
        self.motion = MOVES.map(|k| s.of(k));
    }

    fn address(&self, io: &Io, _: Pin, _: Pin) -> u8 {
        0x68 | u8::from(io.is_high(self.choice, false))
    }

    fn start(&mut self, _: &mut Io) {
        self.registers = [0; 128];
        self.registers[0x6B] = 0x40;
        self.registers[0x75] = 0x68;
    }

    fn begin(&mut self, _: &mut Io, read: bool) {
        self.addressed = read;
        self.refresh();
    }

    fn take(&mut self, io: &mut Io, byte: u8) -> bool {
        if !self.addressed {
            self.addressed = true;
            self.at = byte & 0x7F;
            return true;
        }
        if self.at == 0x6B && byte & 0x80 != 0 {
            self.start(io);
        } else if !matches!(self.at, 0x3A..=0x60 | 0x75) {
            self.registers[usize::from(self.at)] = byte;
        }
        self.at = (self.at + 1) & 0x7F;
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        let byte = self.registers[usize::from(self.at)];
        self.at = (self.at + 1) & 0x7F;
        byte
    }
}

/// It measures the drop over a resistor in the circuit, and the voltage behind it.
#[derive(Debug, Clone)]
struct Ina219 {
    choice: [Pin; 2],
    ends: [Pin; 2],
    words: Words,
    settings: u16,
    calibration: u16,
    measured: [f64; 2],
}

impl Ina219 {
    fn new(io: &Io) -> Self {
        Self {
            choice: [io.pin(&["A0"]), io.pin(&["A1"])],
            ends: [io.pin(&["IN+"]), io.pin(&["IN-"])],
            words: Words::default(),
            settings: 0x399F,
            calibration: 0,
            measured: [0.0; 2],
        }
    }
}

impl Bus for Ina219 {
    fn address(&self, io: &Io, data: Pin, clock: Pin) -> u8 {
        let [a0, a1] = self.choice.map(|p| io.wired_to(p, data, clock));
        0x40 | a0 | a1 << 2
    }

    fn begin(&mut self, _: &mut Io, read: bool) {
        self.words.begin(read);
    }

    fn take(&mut self, _: &mut Io, byte: u8) -> bool {
        match self.words.take(byte) {
            Some((0, v)) if v & 0x8000 != 0 => {
                self.settings = 0x399F;
                self.calibration = 0;
            }
            Some((0, v)) => self.settings = v,
            Some((5, v)) => self.calibration = v & !1,
            _ => {}
        }
        true
    }

    fn give(&mut self, _: &mut Io) -> u8 {
        let most = 4000.0 * f64::from(1u16 << (self.settings >> 11 & 3));
        let drop = (self.measured[0] / 10e-6).round().clamp(-most, most);
        let bus = (self.measured[1] / 4e-3).round().clamp(0.0, 8000.0);
        let current = (drop * f64::from(self.calibration) / 4096.0)
            .trunc()
            .clamp(-32_768.0, 32_767.0);
        let (settings, calibration) = (self.settings, self.calibration);
        self.words.give(|at| match at {
            0 => settings,
            1 => drop as i16 as u16,
            2 => (bus as u16) << 3 | 2,
            3 => (current * bus / 5000.0).abs() as u16,
            4 => current as i16 as u16,
            5 => calibration,
            _ => 0,
        })
    }

    fn settle(&mut self, io: &mut Io) {
        let [plus, minus] = self.ends.map(|p| io.volts_at(p));
        self.measured = [plus - minus, minus];
    }

    fn describe(&self, _: &Io, state: &mut DeviceState) {
        state.facts.push((
            "Measures".to_string(),
            format!(
                "{:.3} mV of drop at {:.3} V",
                self.measured[0] * 1e3,
                self.measured[1]
            ),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bme280_gives_back_what_was_set() {
        for (t, p, h) in [
            (25.0, 1013.25, 50.0),
            (-10.0, 870.0, 12.0),
            (60.0, 1040.0, 93.0),
        ] {
            let raw = solve(t * 5120.0, 1_048_575.0, fine_temperature);
            let fine = fine_temperature(f64::from(raw));
            assert!((fine / 5120.0 - t).abs() < 0.01);
            let raw = solve(p * 100.0, 1_048_575.0, |r| pressure(r, fine));
            assert!((pressure(f64::from(raw), fine) / 100.0 - p).abs() < 0.1);
            let raw = solve(h, 65_535.0, |r| humidity(r, fine));
            assert!((humidity(f64::from(raw), fine) - h).abs() < 0.05, "{h}");
        }
    }

    #[test]
    fn the_checksum_is_that_of_the_datasheet() {
        assert_eq!(crc8(&[0xBE, 0xEF], false), 0x92);
        assert_eq!(checked(0xBEEF), [0xBE, 0xEF, 0x92]);
    }
}
