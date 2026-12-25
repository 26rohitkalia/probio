//! Each device spoken to over its wires, the way a driver for the real one does it.

// Registers hold signed numbers as bits, and pins are named in lists.
#![allow(clippy::cast_possible_wrap, clippy::format_collect)]
#![allow(clippy::cast_precision_loss, clippy::many_single_char_names)]

use std::collections::BTreeMap;

use probio_mcu::{Device, DeviceSpec};

/// Devices on common wires, and what the other side does with each wire: high, low, or nothing.
struct Board {
    devices: Vec<(Device, Vec<String>)>,
    held: BTreeMap<String, Option<f64>>,
    pulled_up: Vec<String>,
    volts: BTreeMap<String, f64>,
    t: f64,
}

impl Board {
    fn new(parts: &[(&str, &str)]) -> Self {
        Self::with(parts, &[])
    }

    /// Parts with `PIN=node` for each pin, and what they measure.
    fn with(parts: &[(&str, &str)], settings: &[(&str, f64)]) -> Self {
        let mut board = Self {
            devices: Vec::new(),
            held: BTreeMap::new(),
            pulled_up: vec!["sda".into(), "scl".into(), "one".into()],
            volts: BTreeMap::new(),
            t: 0.0,
        };
        for (part, pins) in parts {
            let pins: Vec<(String, String)> = pins
                .split_whitespace()
                .map(|p| p.rsplit_once('=').expect("PIN=node"))
                .map(|(p, n)| (p.to_string(), n.to_string()))
                .collect();
            let nodes = pins.iter().map(|(_, n)| n.clone()).collect();
            let device = Device::new(&DeviceSpec {
                reference: "U1".to_string(),
                part: (*part).to_string(),
                pins,
                settings: settings
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), *v))
                    .collect(),
            });
            board.devices.push((device.expect(part), nodes));
        }
        board.set("vcc", 5.0);
        board.set("gnd", 0.0);
        board.run(1e-4);
        board
    }

    fn set(&mut self, node: &str, volts: f64) {
        self.held.insert(node.to_string(), Some(volts));
        self.settle();
    }

    fn let_go(&mut self, node: &str) {
        self.held.insert(node.to_string(), None);
        self.settle();
    }

    /// The voltage of a node, from the strongest that drives it.
    fn solve(&self, node: &str) -> f64 {
        if let Some(Some(v)) = self.held.get(node) {
            return *v;
        }
        let (mut current, mut conductance) = (0.0, 1e-9);
        if self.pulled_up.iter().any(|n| n == node) {
            current += 5.0 / 4700.0;
            conductance += 1.0 / 4700.0;
        }
        for (device, nodes) in &self.devices {
            for (pin, _) in nodes.iter().enumerate().filter(|(_, n)| *n == node) {
                let drive = device.drive(pin, self.t);
                current += drive.voltage_v * drive.conductance_s;
                conductance += drive.conductance_s;
            }
        }
        current / conductance
    }

    fn settle(&mut self) {
        for _ in 0..6 {
            let nodes: Vec<String> = self
                .devices
                .iter()
                .flat_map(|(_, n)| n.iter().cloned())
                .chain(self.held.keys().cloned())
                .collect();
            self.volts = nodes.iter().map(|n| (n.clone(), self.solve(n))).collect();
            for (device, nodes) in &mut self.devices {
                for (pin, node) in nodes.iter().enumerate() {
                    device.set_volts(pin, self.volts[node]);
                }
                device.advance_to(self.t);
            }
        }
    }

    fn run(&mut self, seconds: f64) {
        let end = self.t + seconds;
        while self.t < end - 1e-12 {
            let step = self
                .devices
                .iter()
                .fold(end - self.t, |s, (d, _)| d.step(s, 1e-7));
            self.t += step.max(1e-9);
            self.settle();
        }
    }

    fn high(&mut self, node: &str) -> bool {
        self.settle();
        self.volts.get(node).is_some_and(|v| *v > 2.5)
    }

    fn state(&self) -> probio_mcu::DeviceState {
        self.devices[0].0.state()
    }

    fn fact(&self, name: &str) -> String {
        let state = self.state();
        let found = state.facts.iter().find(|(n, _)| n == name);
        found
            .unwrap_or_else(|| panic!("{name} in {:?}", state.facts))
            .1
            .clone()
    }

    // --- I²C ---

    fn line(&mut self, node: &str, high: bool) {
        if high {
            self.let_go(node);
        } else {
            self.set(node, 0.0);
        }
        self.run(1e-6);
    }

    fn start(&mut self) {
        for (node, high) in [("sda", true), ("scl", true), ("sda", false), ("scl", false)] {
            self.line(node, high);
        }
    }

    fn stop(&mut self) {
        for (node, high) in [("sda", false), ("scl", true), ("sda", true)] {
            self.line(node, high);
        }
    }

    fn bit(&mut self, bit: bool) -> bool {
        self.line("sda", bit);
        self.line("scl", true);
        let read = self.high("sda");
        self.line("scl", false);
        read
    }

    fn send(&mut self, byte: u8) -> bool {
        for k in (0..8).rev() {
            self.bit(byte >> k & 1 == 1);
        }
        !self.bit(true)
    }

    fn receive(&mut self, more: bool) -> u8 {
        let byte = (0..8).fold(0, |b, _| b << 1 | u8::from(self.bit(true)));
        self.bit(!more);
        byte
    }

    /// Whether every byte was acknowledged.
    fn write(&mut self, address: u8, bytes: &[u8]) -> bool {
        self.start();
        let mut all = self.send(address << 1);
        for b in bytes {
            all = all && self.send(*b);
        }
        self.stop();
        all
    }

    fn read(&mut self, address: u8, count: usize) -> Vec<u8> {
        self.start();
        assert!(self.send(address << 1 | 1), "0x{address:02X} answers");
        let bytes = (0..count).map(|k| self.receive(k + 1 < count)).collect();
        self.stop();
        bytes
    }

    /// From a register on, with a start in between and no stop.
    fn read_from(&mut self, address: u8, register: &[u8], count: usize) -> Vec<u8> {
        self.start();
        assert!(self.send(address << 1), "0x{address:02X} answers");
        for b in register {
            assert!(self.send(*b));
        }
        self.read(address, count)
    }

    fn word(&mut self, address: u8, register: u8) -> u16 {
        let b = self.read_from(address, &[register], 2);
        u16::from_be_bytes([b[0], b[1]])
    }

    // --- SPI ---

    fn spi(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.set("cs", 0.0);
        self.run(1e-7);
        let got = bytes.iter().map(|b| self.exchange(*b)).collect();
        self.set("cs", 5.0);
        self.run(1e-7);
        got
    }

    fn exchange(&mut self, byte: u8) -> u8 {
        (0..8).rev().fold(0, |got, k| {
            self.set("mosi", f64::from(byte >> k & 1) * 5.0);
            self.run(1e-7);
            self.set("sck", 5.0);
            let bit = self.high("miso");
            self.run(1e-7);
            self.set("sck", 0.0);
            got << 1 | u8::from(bit)
        })
    }

    fn pulse(&mut self, node: &str) {
        self.set(node, 5.0);
        self.run(1e-6);
        self.set(node, 0.0);
        self.run(1e-6);
    }
}

const I2C: &str = "VCC=vcc GND=gnd SDA=sda SCL=scl";

#[test]
fn shift_registers_move_bits_to_pins_and_back() {
    let outs: String = (0..8)
        .map(|k| format!(" Q{}=q{k}", (b'A' + k) as char))
        .collect();
    let mut b = Board::new(&[(
        "74HC595",
        &format!("VCC=vcc GND=gnd SER=mosi SRCLK=sck RCLK=cs ~SRCLR=vcc ~OE=oe QH'=next{outs}"),
    )]);
    b.set("oe", 0.0);
    b.set("sck", 0.0);
    b.spi(&[0xA5]);
    let shown = (0..8).fold(0u8, |v, k| v | u8::from(b.high(&format!("q{k}"))) << k);
    assert_eq!(shown, 0xA5);
    assert_eq!(b.fact("Outputs, H to A"), "10100101");
    assert!(b.high("next"), "the bit for the next one");
    b.set("oe", 5.0);
    assert!(b.solve("q0") < 0.1, "off when it is not enabled");

    let ins: String = (0..8).map(|k| format!(" D{k}=d{k}")).collect();
    let mut b = Board::new(&[(
        "74HC165",
        &format!("VCC=vcc GND=gnd ~PL=load CP=sck ~CE=gnd DS=gnd Q7=miso ~Q7=not{ins}"),
    )]);
    b.set("sck", 0.0);
    b.set("load", 0.0);
    for k in 0..8 {
        b.set(&format!("d{k}"), f64::from(0x5Cu8 >> k & 1) * 5.0);
    }
    b.run(1e-6);
    b.set("load", 5.0);
    // It is read before the clock moves it on.
    let mut got = 0u8;
    for _ in 0..8 {
        got = got << 1 | u8::from(b.high("miso"));
        b.pulse("sck");
    }
    assert_eq!(got, 0x5C);
}

#[test]
fn counters_and_flip_flops_count() {
    let outs: String = (0..10).map(|k| format!(" Q{k}=q{k}")).collect();
    let mut b = Board::new(&[(
        "CD4017BE",
        &format!("VDD=vcc VSS=gnd CLK=clk CKEN=gnd RESET=gnd COUT=carry{outs}"),
    )]);
    b.set("clk", 0.0);
    for _ in 0..13 {
        b.pulse("clk");
    }
    let high: Vec<usize> = (0..10).filter(|k| b.high(&format!("q{k}"))).collect();
    assert_eq!(high, [3]);

    let mut b = Board::new(&[(
        "4040",
        "VDD=vcc VSS=gnd CLK=clk RESET=gnd Q0=q0 Q1=q1 Q2=q2",
    )]);
    b.set("clk", 0.0);
    for _ in 0..5 {
        b.pulse("clk");
    }
    assert_eq!(
        [b.high("q0"), b.high("q1"), b.high("q2")],
        [true, false, true]
    );

    // Its inverted output fed back halves the clock.
    let half = "VCC=vcc GND=gnd ~R=vcc ~S=vcc D=back C=clk Q=q ~Q=back";
    let mut b = Board::new(&[("74HC74", half)]);
    b.set("clk", 0.0);
    let seen: Vec<bool> = (0..4)
        .map(|_| {
            b.pulse("clk");
            b.high("q")
        })
        .collect();
    assert_eq!(seen, [true, false, true, false]);
    let mut b = Board::new(&[("4013", "VDD=vcc VSS=gnd R=gnd S=set D=gnd C=clk Q=q ~Q=n")]);
    b.set("clk", 0.0);
    b.pulse("set");
    assert!(b.high("q") && !b.high("n"));
    b.pulse("clk");
    assert!(!b.high("q"));
}

#[test]
fn a_register_holds_or_follows() {
    let pins: String = (0..8).map(|k| format!(" D{k}=d{k} Q{k}=q{k}")).collect();
    let mut b = Board::new(&[("74HC573", &format!("VCC=vcc GND=gnd ~OE=gnd LE=le{pins}"))]);
    for k in 0..8 {
        b.set(&format!("d{k}"), 0.0);
    }
    b.set("le", 5.0);
    b.set("d2", 5.0);
    assert!(b.high("q2"));
    b.set("le", 0.0);
    b.set("d2", 0.0);
    assert!(b.high("q2"), "held");
}

#[test]
fn an_eeprom_keeps_bytes_and_is_busy_while_it_writes() {
    let mut b = Board::new(&[("24LC256", &format!("{I2C} A0=vcc A1=gnd A2=gnd WP=gnd"))]);
    assert!(!b.write(0x50, &[0]), "its address is 0x51");
    assert!(b.write(0x51, &[0x12, 0x3F, 1, 2, 3]));
    assert!(!b.write(0x51, &[0]), "busy");
    b.run(4e-3);
    // The page of 64 bytes ended after the first one.
    assert_eq!(b.read_from(0x51, &[0x12, 0x3F], 2), [1, 0xFF]);
    assert_eq!(b.read_from(0x51, &[0x12, 0x00], 3), [2, 3, 0xFF]);
    assert_eq!(b.state().other_addresses, [0x50]);

    // The small ones have one byte of address, and more in the address of the chip.
    let mut b = Board::new(&[("24LC04", &format!("{I2C} A0=vcc A1=gnd A2=gnd WP=vcc"))]);
    assert!(b.write(0x51, &[7, 0xAA]));
    assert_eq!(b.read_from(0x51, &[7], 1), [0xFF], "write-protected");
}

#[test]
fn a_clock_tells_the_time_it_was_set_to() {
    let mut b = Board::with(&[("DS3231M", I2C)], &[("temp", 23.25)]);
    assert_eq!(b.read_from(0x68, &[0], 7), [0, 0, 0, 5, 1, 1, 0x26]);
    assert_eq!(b.read_from(0x68, &[0x11], 2), [23, 0x40]);
    assert!(b.write(0x68, &[0, 0x59, 0x59, 0x23, 7, 0x28, 0x02, 0x28]));
    b.run(1.5);
    // The day after, in a leap year.
    assert_eq!(b.read_from(0x68, &[0], 7), [0, 0, 0, 1, 0x29, 0x02, 0x28]);
    assert_eq!(b.fact("Time"), "2028-02-29 00:00:00");
}

#[test]
fn expanders_drive_and_read_pins_and_ask_for_attention() {
    let pins: String = (0..8).map(|k| format!(" P{k}=p{k}")).collect();
    let mut b = Board::new(&[(
        "PCF8574AT",
        &format!("{I2C} A0=gnd A1=gnd A2=gnd ~INT=one{pins}"),
    )]);
    assert!(b.write(0x38, &[0xF0]));
    assert_eq!([b.high("p0"), b.high("p7")], [false, true]);
    assert_eq!(b.read(0x38, 1), [0xF0]);
    assert!(b.high("one"));
    b.set("p7", 0.0);
    b.run(1e-6);
    assert!(!b.high("one"), "a button was pressed");
    assert_eq!(b.read(0x38, 1), [0x70]);
    assert!(b.high("one"));

    let pins: String = (0..8)
        .map(|k| format!(" GPA{k}=a{k} GPB{k}=b{k}"))
        .collect();
    let mut b = Board::new(&[(
        "MCP23017",
        &format!("VDD=vcc VSS=gnd SCK=scl SDA=sda A0=gnd A1=gnd A2=vcc ~RESET=vcc INTA=ia{pins}"),
    )]);
    // Port A as outputs, pull-ups on B, and then a pattern on A.
    assert!(b.write(0x24, &[0, 0]));
    assert!(b.write(0x24, &[0x0D, 0xFF]));
    assert!(b.write(0x24, &[0x12, 0x81]));
    assert_eq!(
        [b.high("a0"), b.high("a1"), b.high("a7")],
        [true, false, true]
    );
    b.set("b3", 0.0);
    assert_eq!(b.read_from(0x24, &[0x13], 1), [0xF7]);
}

#[test]
fn converters_measure_the_circuit() {
    let mut b = Board::new(&[(
        "ADS1115IDGS",
        "VDD=vcc GND=gnd SDA=sda SCL=scl ADDR=scl AIN0=x AIN1=gnd AIN2=gnd AIN3=gnd",
    )]);
    b.set("x", 1.5);
    // Input 0 against ground, up to 4.096 V, once, at 860 a second.
    assert!(b.write(0x4B, &[1, 0xC3, 0xE3]));
    assert_eq!(b.word(0x4B, 1) & 0x8000, 0, "at work");
    b.run(2e-3);
    assert_ne!(b.word(0x4B, 1) & 0x8000, 0, "done");
    assert_eq!(b.word(0x4B, 0), 12000);

    let mut b = Board::new(&[(
        "MCP3008",
        "VDD=vcc VREF=vcc AGND=gnd DGND=gnd ~CS/SHDN=cs CLK=sck DIN=mosi DOUT=miso CH0=gnd CH5=x",
    )]);
    b.set("cs", 5.0);
    b.set("sck", 0.0);
    b.set("x", 2.0);
    let got = b.spi(&[1, 0xD0, 0]);
    assert_eq!(u16::from(got[1] & 3) << 8 | u16::from(got[2]), 409);
    let mut b = Board::new(&[(
        "MCP3202",
        "VDD/VREF=vcc VSS=gnd ~CS/SHDN=cs CLK=sck DIN=mosi DOUT=miso CH0=gnd CH1=x",
    )]);
    b.set("cs", 5.0);
    b.set("sck", 0.0);
    b.set("x", 1.25);
    let got = b.spi(&[1, 0xE0, 0]);
    assert_eq!(u16::from(got[1] & 15) << 8 | u16::from(got[2]), 1024);
}

#[test]
fn converters_put_out_a_voltage() {
    let mut b = Board::new(&[("MCP4725", &format!("{I2C} A0=gnd VOUT=out"))]);
    assert!((b.solve("out") - 2.5).abs() < 0.01);
    assert!(b.write(0x60, &[0x04, 0x00]));
    b.run(1e-6);
    assert!((b.solve("out") - 1.25).abs() < 0.01);
    assert!(b.write(0x60, &[0x40, 0xC0, 0x00]));
    b.run(1e-6);
    assert!((b.solve("out") - 3.75).abs() < 0.01);

    let mut b = Board::new(&[(
        "MCP4922",
        "VDD=vcc VSS=gnd ~CS=cs SCK=sck SDI=mosi ~LDAC=gnd ~SHDN=vcc VREFA=vcc VREFB=vcc VA=oa VB=ob",
    )]);
    b.set("cs", 5.0);
    b.set("sck", 0.0);
    b.spi(&[0x38, 0x00]);
    b.spi(&[0xB4, 0x00]);
    b.run(1e-6);
    assert!((b.solve("oa") - 2.5).abs() < 0.01);
    assert!((b.solve("ob") - 1.25).abs() < 0.01);
}

#[test]
fn pwm_outputs_have_the_period_and_width_that_were_set() {
    let mut b = Board::new(&[(
        "PCA9685PW",
        &format!("{I2C} A0=gnd ~OE=gnd EXTCLK=gnd LED0=p LED1=on"),
    )]);
    // 50 Hz, as for a servo.
    assert!(b.write(0x40, &[0xFE, 121]));
    assert!(b.write(0x40, &[0, 0x20]));
    assert!(b.write(0x40, &[6, 0, 0, 0x33, 0x01, 0, 0x10, 0, 0]));
    let (mut high, mut rises, mut before) = (0, 0, true);
    for _ in 0..10_000 {
        b.run(1e-5);
        let now = b.high("p");
        high += u32::from(now);
        rises += u32::from(now && !before);
        before = now;
    }
    assert_eq!(rises, 5);
    assert!((740..760).contains(&high), "{high}: 1.5 ms of 20");
    assert!(b.high("on"));
}

#[test]
fn a_display_shows_the_dots_in_its_memory() {
    let mut b = Board::new(&[("SSD1306", I2C)]);
    // The usual beginning: horizontal addressing, the right way up.
    let begin = [
        0, 0xAE, 0xD5, 0x80, 0xA8, 0x3F, 0x20, 0, 0xA1, 0xC8, 0xDA, 0x12, 0xAF,
    ];
    assert!(b.write(0x3C, &begin));
    assert!(b.write(0x3C, &[0, 0x21, 0, 127, 0x22, 0, 7]));
    let mut dots = vec![0x40];
    dots.extend([0u8; 128]);
    // The top left dot of the second page, and one eight below and to the right.
    dots.extend([0x01, 0x80]);
    assert!(b.write(0x3C, &dots));
    let screen = b.state().screen.expect("a picture");
    let row = |y: usize| &screen.dots[y * 32..y * 32 + 32];
    assert_eq!(&row(8)[..2], "80");
    assert_eq!(&row(15)[..2], "40");
    assert_eq!(screen.dots.matches(|c| c != '0').count(), 2);
}

/// The compensation as in Bosch's own driver, with integers.
fn bme280(b: &mut Board) -> (f64, f64, f64) {
    let c = b.read_from(0x76, &[0x88], 26);
    let h = b.read_from(0x76, &[0xE1], 7);
    let u = |k: usize| i64::from(u16::from_le_bytes([c[k], c[k + 1]]));
    let s = |k: usize| i64::from(i16::from_le_bytes([c[k], c[k + 1]]));
    let d = b.read_from(0x76, &[0xF7], 8);
    let twenty =
        |k: usize| i64::from(d[k]) << 12 | i64::from(d[k + 1]) << 4 | i64::from(d[k + 2]) >> 4;
    let (p, t) = (twenty(0), twenty(3));
    let v1 = (((t >> 3) - (u(0) << 1)) * s(2)) >> 11;
    let v2 = (((((t >> 4) - u(0)) * ((t >> 4) - u(0))) >> 12) * s(4)) >> 14;
    let fine = v1 + v2;
    let celsius = ((fine * 5 + 128) >> 8) as f64 / 100.0;
    let v1 = fine - 128_000;
    let v2 = v1 * v1 * s(16) + ((v1 * s(14)) << 17) + (s(12) << 35);
    let v1 = ((v1 * v1 * s(10)) >> 8) + ((v1 * s(8)) << 12);
    let v1 = (((1_i64 << 47) + v1) * u(6)) >> 33;
    let x = (((1_048_576 - p) << 31) - v2) * 3125 / v1;
    let v1 = (s(22) * (x >> 13) * (x >> 13)) >> 25;
    let v2 = (s(20) * x) >> 19;
    let pascal = (((x + v1 + v2) >> 8) + (s(18) << 4)) as f64 / 256.0;
    let h1 = i64::from(c[25]);
    let h2 = i64::from(i16::from_le_bytes([h[0], h[1]]));
    let h3 = i64::from(h[2]);
    let h4 = i64::from(h[3] as i8) << 4 | i64::from(h[4] & 0xF);
    let h5 = i64::from(h[5] as i8) << 4 | i64::from(h[4] >> 4);
    let h6 = i64::from(h[6] as i8);
    let raw = i64::from(d[6]) << 8 | i64::from(d[7]);
    let x = fine - 76_800;
    let x = (((raw << 14) - (h4 << 20) - h5 * x + 16_384) >> 15)
        * (((((((x * h6) >> 10) * (((x * h3) >> 11) + 32_768)) >> 10) + 2_097_152) * h2 + 8192)
            >> 14);
    let x = x - (((((x >> 15) * (x >> 15)) >> 7) * h1) >> 4);
    (celsius, pascal / 100.0, (x >> 12) as f64 / 1024.0)
}

#[test]
fn a_weather_sensor_measures_what_was_set() {
    for (t, p, h) in [(21.5, 998.0, 44.0), (-12.0, 700.0, 80.0)] {
        let set = [("temp", t), ("pressure", p), ("humidity", h)];
        let mut b = Board::with(
            &[("BME280", "VDD=vcc GND=gnd CSB=vcc SDI=sda SCK=scl SDO=gnd")],
            &set,
        );
        assert_eq!(b.read_from(0x76, &[0xD0], 1), [0x60]);
        assert!(b.write(0x76, &[0xF2, 1, 0xF4, 0x27]));
        let got = bme280(&mut b);
        assert!((got.0 - t).abs() < 0.05, "{} °C for {t}", got.0);
        assert!((got.1 - p).abs() < 0.3, "{} hPa for {p}", got.1);
        assert!((got.2 - h).abs() < 0.3, "{} % for {h}", got.2);
    }
}

#[test]
fn thermometers_and_hygrometers_measure_what_was_set() {
    let set = [("temp", -7.5), ("humidity", 61.0)];
    let i2c = |part: &str, more: &str| Board::with(&[(part, &format!("{I2C} {more}"))], &set);
    let mut b = i2c("LM75B", "A0=vcc A1=gnd A2=gnd");
    assert!((f64::from(b.word(0x49, 0) as i16) / 256.0 + 7.5).abs() < 1e-9);
    let mut b = i2c("TMP102xxDRL", "ADD0=gnd");
    assert!((f64::from(b.word(0x48, 0) as i16 >> 4) / 16.0 + 7.5).abs() < 1e-9);
    let mut b = i2c("MCP9808_MSOP", "A0=gnd A1=gnd A2=gnd");
    let raw = b.word(0x18, 5);
    assert_ne!(raw & 0x1000, 0, "below zero");
    assert!((f64::from(raw & 0xFFF) / 16.0 - 256.0 + 7.5).abs() < 1e-9);

    let mut b = i2c("SHT31-DIS", "ADDR=gnd ~RESET=vcc");
    assert!(b.write(0x44, &[0x24, 0]));
    b.start();
    assert!(!b.send(0x89), "not ready");
    b.stop();
    b.run(15e-3);
    let d = b.read(0x44, 6);
    let word = |k: usize| f64::from(u16::from_be_bytes([d[k], d[k + 1]])) / 65_535.0;
    assert!((word(0) * 175.0 - 45.0 + 7.5).abs() < 0.01);
    assert!((word(3) * 100.0 - 61.0).abs() < 0.01);

    let mut b = i2c("Si7021-A20", "");
    let d = b.read_from(0x40, &[0xE5], 2);
    let damp = f64::from(u16::from_be_bytes([d[0], d[1]])) / 65_536.0 * 125.0 - 6.0;
    assert!((damp - 61.0).abs() < 0.02);

    let mut b = i2c("AHT20", "");
    assert!(b.write(0x38, &[0xAC, 0x33, 0]));
    b.run(80e-3);
    let d = b.read(0x38, 6);
    assert_eq!(d[0] & 0x80, 0);
    let t = u32::from(d[3] & 0xF) << 16 | u32::from(d[4]) << 8 | u32::from(d[5]);
    assert!((f64::from(t) / 1_048_576.0 * 200.0 - 50.0 + 7.5).abs() < 0.01);
}

#[test]
fn a_motion_sensor_wakes_up_and_measures() {
    let mut b = Board::with(
        &[(
            "MPU-6050",
            "VDD=vcc VLOGIC=vcc GND=gnd SDA=sda SCL=scl AD0=gnd",
        )],
        &[("az", 1.0), ("gx", -100.0)],
    );
    assert_eq!(b.read_from(0x68, &[0x75], 1), [0x68]);
    assert_eq!(b.word(0x68, 0x3F), 0, "asleep");
    assert!(b.write(0x68, &[0x6B, 0]));
    assert_eq!(b.word(0x68, 0x3F), 16_384);
    assert_eq!(b.word(0x68, 0x43) as i16, -13_100);
}

#[test]
fn a_current_sensor_measures_the_drop_over_its_resistor() {
    let mut b = Board::new(&[(
        "INA219AxD",
        "VS=vcc GND=gnd SDA=sda SCL=scl A0=vcc A1=gnd IN+=a IN-=b",
    )]);
    b.set("a", 12.05);
    b.set("b", 12.0);
    // 0.1 Ω and 0.1 mA per step.
    assert!(b.write(0x41, &[5, 0x10, 0x00]));
    assert_eq!(b.word(0x41, 1), 5000);
    assert_eq!(b.word(0x41, 2) >> 3, 3000);
    assert_eq!(b.word(0x41, 4), 5000);
}

#[test]
fn memories_on_spi_are_written_and_read() {
    let pins = "VCC=vcc GND=gnd ~CS=cs MISO=miso MOSI=mosi SCK=sck ~WP=vcc ~HOLD=vcc";
    let mut b = Board::new(&[("25LC256", pins)]);
    b.set("cs", 5.0);
    b.set("sck", 0.0);
    b.spi(&[2, 0x01, 0x00, 9]);
    assert_eq!(
        b.spi(&[3, 0x01, 0x00, 0])[3],
        0xFF,
        "not without permission"
    );
    b.spi(&[6]);
    b.spi(&[2, 0x01, 0x00, 0xC3, 0x5A]);
    assert_eq!(b.spi(&[5, 0])[1] & 1, 1, "busy");
    b.run(5e-3);
    assert_eq!(b.spi(&[3, 0x01, 0x00, 0, 0])[3..], [0xC3, 0x5A]);

    let pins = "VCC=vcc GND=gnd ~CS=cs DO/IO1=miso DI/IO0=mosi CLK=sck ~WP/IO2=vcc";
    let mut b = Board::new(&[("W25Q128JVS", pins)]);
    b.set("cs", 5.0);
    b.set("sck", 0.0);
    assert_eq!(b.spi(&[0x9F, 0, 0, 0])[1..], [0xEF, 0x40, 0x18]);
    b.spi(&[6]);
    b.spi(&[2, 0, 0x10, 0, 0xF0]);
    b.run(1e-3);
    b.spi(&[6]);
    b.spi(&[2, 0, 0x10, 0, 0x3C]);
    b.run(1e-3);
    assert_eq!(
        b.spi(&[3, 0, 0x10, 0, 0])[4],
        0x30,
        "ones only become zeros"
    );
    b.spi(&[6]);
    b.spi(&[0x20, 0, 0x10, 0]);
    b.run(50e-3);
    assert_eq!(b.spi(&[3, 0, 0x10, 0, 0])[4], 0xFF);
}

#[test]
fn other_chips_on_spi() {
    let pins = "VCC=vcc GND=gnd ~CS=cs SO=miso SCK=sck T+=a T-=gnd";
    let mut b = Board::with(&[("MAX31855KASA", pins)], &[("temp", -20.25)]);
    b.set("cs", 5.0);
    b.set("sck", 0.0);
    let d = b.spi(&[0; 4]);
    let word = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) as i32;
    assert!((f64::from(word >> 18) / 4.0 + 20.25).abs() < 1e-9);
    assert_eq!(word >> 4 & 0xFFF, 400);

    let mut b = Board::new(&[(
        "MAX7219",
        "V+=vcc GND=gnd DIN=mosi CLK=sck LOAD=cs DOUT=miso",
    )]);
    b.set("cs", 5.0);
    b.set("sck", 0.0);
    for pair in [[9, 0xFF], [11, 2], [12, 1], [1, 7], [2, 0x84], [3, 0xF]] {
        b.spi(&pair);
    }
    assert_eq!(b.fact("Shows"), " 4.7");
}

#[test]
fn a_bridge_converter_is_read_with_a_clock() {
    let pins = "DVDD=vcc AVDD=vcc AGND=gnd PDSCK=sck DOUT=miso RATE=vcc INA+=a INA-=b";
    let mut b = Board::new(&[("HX711", pins)]);
    b.set("sck", 0.0);
    b.set("a", 2.505);
    b.set("b", 2.500);
    b.run(1e-3);
    assert!(b.high("miso"), "not ready");
    b.run(30e-3);
    assert!(!b.high("miso"));
    let mut value = 0_i32;
    for k in 0..25 {
        b.set("sck", 5.0);
        b.run(1e-6);
        if k < 24 {
            value = value << 1 | i32::from(b.high("miso"));
        }
        b.set("sck", 0.0);
        b.run(1e-6);
    }
    // 5 mV, 128 times, of half the supply.
    let expected = 0.005 * 128.0 / 2.5 * f64::from(0x7F_FFFF);
    assert!(
        (f64::from(value) - expected).abs() < 10.0,
        "{value} for {expected}"
    );
    assert!(b.high("miso"));
}

#[test]
fn a_chain_of_lights_passes_on_what_is_not_its_own() {
    let mut b = Board::new(&[
        ("WS2812B", "VDD=vcc VSS=gnd DIN=in DOUT=mid"),
        ("WS2812B", "VDD=vcc VSS=gnd DIN=mid DOUT=out"),
    ]);
    b.set("in", 0.0);
    b.run(1e-4);
    for byte in [10u8, 255, 0, 3, 2, 1] {
        for k in (0..8).rev() {
            let one = byte >> k & 1 == 1;
            b.set("in", 5.0);
            b.run(if one { 0.8e-6 } else { 0.35e-6 });
            b.set("in", 0.0);
            b.run(if one { 0.45e-6 } else { 0.8e-6 });
        }
    }
    b.run(3e-4);
    // Green comes first on the wire.
    assert_eq!(b.devices[0].0.state().color, Some([255, 10, 0]));
    assert_eq!(b.devices[1].0.state().color, Some([2, 3, 1]));
}

#[test]
fn a_dht22_answers_with_pulses() {
    let set = [("temp", -3.5), ("humidity", 65.2)];
    let mut b = Board::with(&[("AM2302", "VDD=vcc GND=gnd SDA=one")], &set);
    b.set("one", 0.0);
    b.run(1.1e-3);
    b.let_go("one");
    let mut edges = Vec::new();
    let mut before = true;
    for _ in 0..12_000 {
        b.run(1e-6 / 2.0);
        let now = b.high("one");
        if now != before {
            edges.push(b.t);
            before = now;
        }
    }
    // Low and high of the greeting, and two for each bit.
    let highs: Vec<f64> = edges.chunks_exact(2).skip(1).map(|e| e[0]).collect();
    assert_eq!(highs.len(), 41);
    let mut bytes = [0u8; 5];
    for bit in 0..40 {
        let (up, down) = (edges[3 + 2 * bit], edges[4 + 2 * bit]);
        bytes[bit / 8] = bytes[bit / 8] << 1 | u8::from(down - up > 48e-6);
    }
    assert_eq!(bytes[..4], [0x02, 0x8C, 0x80, 0x23]);
    assert_eq!(
        bytes[4],
        bytes[..4].iter().fold(0u8, |a, b| a.wrapping_add(*b))
    );
}

/// One-wire, as in the application note of the maker.
struct OneWire(Board);

impl OneWire {
    fn reset(&mut self) -> bool {
        self.0.set("one", 0.0);
        self.0.run(480e-6);
        self.0.let_go("one");
        self.0.run(70e-6);
        let there = !self.0.high("one");
        self.0.run(410e-6);
        there
    }

    fn bit(&mut self, bit: bool) -> bool {
        self.0.set("one", 0.0);
        self.0.run(if bit { 6e-6 } else { 60e-6 });
        self.0.let_go("one");
        self.0.run(9e-6);
        let read = self.0.high("one");
        self.0.run(55e-6);
        read
    }

    fn send(&mut self, byte: u8) {
        for k in 0..8 {
            self.bit(byte >> k & 1 == 1);
        }
    }

    fn receive(&mut self) -> u8 {
        (0..8).fold(0, |b, k| b | u8::from(self.bit(true)) << k)
    }
}

#[test]
fn a_ds18b20_lives_from_its_data_wire() {
    for pins in ["VDD=gnd GND=gnd DQ=one", "GND=gnd DQ=one"] {
        let mut w = OneWire(Board::with(&[("DS18B20-PAR", pins)], &[("temp", -10.0)]));
        w.0.run(0.001);
        assert!(w.reset(), "{pins}");
        w.send(0xCC);
        w.send(0x44);
        w.0.run(0.76);
        assert!(w.reset());
        w.send(0xCC);
        w.send(0xBE);
        let raw = [w.receive(), w.receive()];
        assert_eq!(i16::from_le_bytes(raw), -160, "{pins}");
    }
}

#[test]
fn a_ds18b20_converts_and_is_found() {
    let parts = [("DS18B20", "VDD=vcc GND=gnd DQ=one")];
    let mut w = OneWire(Board::with(&parts, &[("temp", 85.5)]));
    assert!(w.reset());
    w.send(0xCC);
    w.send(0x44);
    assert!(!w.bit(true), "at work");
    w.0.run(0.75);
    assert!(w.bit(true), "done");
    assert!(w.reset());
    w.send(0xCC);
    w.send(0xBE);
    let d: Vec<u8> = (0..9).map(|_| w.receive()).collect();
    assert_eq!(i16::from_le_bytes([d[0], d[1]]), 1368);

    // The search for addresses: with one there, the two bits are always opposite.
    assert!(w.reset());
    w.send(0xF0);
    let mut rom = [0u8; 8];
    for k in 0..64 {
        let (bit, opposite) = (w.bit(true), w.bit(true));
        assert_ne!(bit, opposite);
        rom[k / 8] |= u8::from(bit) << (k % 8);
        w.bit(bit);
    }
    assert_eq!(rom[0], 0x28);
    let shown: String = rom.iter().map(|b| format!("{b:02X}")).collect();
    assert_eq!(w.0.fact("Address"), shown);
}

#[test]
fn without_a_supply_a_chip_does_nothing() {
    let mut b = Board::new(&[("24LC256", I2C)]);
    b.set("vcc", 0.0);
    assert!(!b.write(0x50, &[0]));
    assert!(!b.state().powered);
}
