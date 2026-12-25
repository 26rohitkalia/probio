//! The peripherals of an STM32F0 and an STM32G0, as registers that programs for them use.
//!
//! A part that is missing here keeps what is written to it and does nothing. Its name is noted, so
//! that the user learns why a program waits forever.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::avr::{adc_code, McuPinDrive};
use crate::serial::{I2c, Log, Spi, Uart};

pub(crate) const PORTS: usize = 6;

/// Kinds of the reads and writes: how many bytes.
type Width = u32;

#[derive(Debug, Clone, Default)]
struct Port {
    mode: u32,
    open_drain: u32,
    speed: u32,
    pull: u32,
    out: u32,
    function: [u32; 2],
}

const fn field(word: u32, bit: u32) -> u32 {
    word >> (2 * bit) & 3
}

#[derive(Debug, Clone, Default)]
struct Timer {
    control: [u32; 3],
    enable: u32,
    status: u32,
    modes: [u32; 2],
    outputs: u32,
    count: u32,
    prescale: u32,
    top: u32,
    compare: [u32; 4],
    main_output: u32,
    waited: u32,
    down: bool,
    held: [bool; 4],
}

const UPDATE: u32 = 1;

impl Timer {
    fn mode(&self, channel: usize) -> u32 {
        self.modes[channel / 2] >> (8 * (channel % 2) + 4) & 7
    }

    fn tick(&mut self, cycles: u32) {
        self.waited += cycles;
        while self.waited > self.prescale && self.control[0] & 1 != 0 {
            self.waited -= self.prescale + 1;
            self.count_once();
        }
    }

    fn count_once(&mut self) {
        // With a top of 0 it stands still.
        if self.top == 0 {
            return;
        }
        let up_and_down = self.control[0] >> 5 & 3 != 0;
        let mut wrapped = false;
        if up_and_down {
            if self.count >= self.top {
                self.down = true;
            } else if self.count == 0 {
                self.down = false;
            }
        } else {
            self.down = self.control[0] & 1 << 4 != 0;
        }
        if self.down {
            if self.count == 0 {
                self.count = self.top;
                wrapped = true;
            } else {
                self.count -= 1;
                wrapped = up_and_down && self.count == 0;
            }
        } else if self.count >= self.top {
            self.count = 0;
            wrapped = true;
        } else {
            self.count = self.count.wrapping_add(1);
            wrapped |= up_and_down && self.count == self.top;
        }
        if wrapped {
            self.update();
            if self.control[0] & 1 << 3 != 0 {
                self.control[0] &= !1; // One pulse only.
            }
        }
        for channel in 0..4 {
            if self.count == self.compare[channel] {
                self.status |= 1 << (channel + 1);
                match self.mode(channel) {
                    1 => self.held[channel] = true,
                    2 => self.held[channel] = false,
                    3 => self.held[channel] = !self.held[channel],
                    _ => {}
                }
            }
        }
    }

    fn update(&mut self) {
        if self.control[0] & 2 == 0 {
            self.status |= UPDATE;
        }
    }

    /// The level on the pin of a channel. `guarded` timers have a switch for all their outputs.
    fn output(&self, channel: usize, guarded: bool) -> Option<bool> {
        let switches = self.outputs >> (4 * channel);
        if switches & 1 == 0 || (guarded && self.main_output & 1 << 15 == 0) {
            return None;
        }
        let on = match self.mode(channel) {
            4 => false,
            5 => true,
            6 => self.count < self.compare[channel],
            7 => self.count >= self.compare[channel],
            _ => self.held[channel],
        };
        Some(on != (switches & 2 != 0))
    }

    fn read(&self, offset: u32) -> u32 {
        match offset {
            0x00..=0x08 => self.control[(offset / 4) as usize],
            0x0C => self.enable,
            0x10 => self.status,
            0x18 | 0x1C => self.modes[(offset / 4 - 6) as usize],
            0x20 => self.outputs,
            0x24 => self.count,
            0x28 => self.prescale,
            0x2C => self.top,
            0x34..=0x40 => self.compare[(offset / 4 - 13) as usize],
            0x44 => self.main_output,
            _ => 0,
        }
    }

    fn write(&mut self, offset: u32, val: u32, max: u32) {
        match offset {
            0x00..=0x08 => self.control[(offset / 4) as usize] = val,
            0x0C => self.enable = val,
            0x10 => self.status &= val,
            0x14 => {
                self.status |= val & 0x1E;
                if val & 1 != 0 {
                    self.count = 0;
                    self.waited = 0;
                    if self.control[0] & 1 << 2 == 0 {
                        self.update();
                    }
                }
            }
            0x18 | 0x1C => self.modes[(offset / 4 - 6) as usize] = val,
            0x20 => self.outputs = val,
            0x24 => self.count = val & max,
            0x28 => self.prescale = val & 0xFFFF,
            0x2C => self.top = val & max,
            0x34..=0x40 => self.compare[(offset / 4 - 13) as usize] = val & max,
            0x44 => self.main_output = val,
            _ => {}
        }
    }
}

struct TimerPlace {
    base: u32,
    max: u32,
    guarded: bool,
    irq: u8,
    /// TIM1 has another one for its channels.
    channel_irq: u8,
}

const fn place(base: u32, irq: u8) -> TimerPlace {
    TimerPlace {
        base,
        max: 0xFFFF,
        guarded: false,
        irq,
        channel_irq: irq,
    }
}

const fn guarded(base: u32, irq: u8, channel_irq: u8) -> TimerPlace {
    TimerPlace {
        base,
        max: 0xFFFF,
        guarded: true,
        irq,
        channel_irq,
    }
}

const TIM1: usize = 0;
const TIM2: usize = 1;
const TIM3: usize = 2;
const TIM14: usize = 5;
const TIM16: usize = 7;
const TIM17: usize = 8;
const TIMERS: [TimerPlace; 9] = [
    guarded(0x4001_2C00, 13, 14),
    TimerPlace {
        max: u32::MAX,
        ..place(0x4000_0000, 15)
    },
    place(0x4000_0400, 16),
    place(0x4000_1000, 17), // TIM6
    place(0x4000_1400, 18), // TIM7
    place(0x4000_2000, 19),
    guarded(0x4001_4000, 20, 20), // TIM15
    guarded(0x4001_4400, 21, 21),
    guarded(0x4001_4800, 22, 22),
];

#[derive(Debug, Clone, Default)]
struct Serial {
    uart: Uart,
    control: [u32; 3],
    divider: u32,
    /// Sent everything.
    complete: bool,
    last: u8,
}

const UARTS: [(u32, u8); 2] = [(0x4001_3800, 27), (0x4000_4400, 28)];

impl Serial {
    fn is_sending_on(&self) -> bool {
        self.control[0] & 0x9 == 0x9
    }

    fn is_listening(&self) -> bool {
        self.control[0] & 0x5 == 0x5
    }

    fn bit(&self) -> u32 {
        if self.control[0] & 1 << 15 == 0 {
            self.divider.max(16)
        } else {
            // Sampled eight times a bit, the divider is for half a bit and lacks its lowest digit.
            ((self.divider & 0xFFF0) | (self.divider & 7) << 1).max(16) / 2
        }
    }

    fn status(&self) -> u32 {
        u32::from(self.uart.has_received()) << 5
            | u32::from(self.complete) << 6
            | u32::from(self.uart.has_room()) << 7
            | u32::from(self.is_sending_on()) << 21
            | u32::from(self.is_listening()) << 22
    }
}

#[derive(Debug, Clone, Default)]
struct Converter {
    status: u32,
    enable: u32,
    control: u32,
    setup: [u32; 2],
    sampling: u32,
    channels: u32,
    data: u32,
    common: u32,
    /// Channels of this round that are still to do.
    todo: u32,
    left: u32,
}

#[derive(Debug, Clone, Default)]
struct Bus {
    control: [u32; 2],
    transfer: u32,
    timing: u32,
    status: u32,
    engine: I2c,
    step: BusStep,
    left: u32,
    received: u8,
    /// Cycles of the core to one of the clock it has.
    scale: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum BusStep {
    #[default]
    Rest,
    Start,
    Address,
    Data,
    Stop,
}

/// Voltages of the pins as the circuit has them.
#[derive(Debug, Clone, Default)]
pub(crate) struct Wires {
    pub volts: [[f64; 16]; PORTS],
    pub known: [u32; PORTS],
    pub high: [u32; PORTS],
    pub vdd: f64,
    pub gnd: f64,
    pub reference: Option<f64>,
}

#[derive(Debug, Clone)]
pub(crate) struct Peripherals {
    /// An STM32G0: some addresses and pins differ.
    g0: bool,
    ports: [Port; PORTS],
    /// The levels programs read, kept up to date.
    inputs: [u32; PORTS],
    timers: [Timer; 9],
    serial: [Serial; 2],
    converter: Converter,
    spi: Spi,
    spi_control: [u32; 2],
    spi_waiting: VecDeque<u8>,
    spi_received: VecDeque<u8>,
    bus: Bus,
    /// Lines for interrupts on pins: enabled, on a rising edge, on a falling edge, happened.
    lines: [u32; 4],
    line_ports: [u32; 4],
    /// Registers that only keep what is written to them, among them those of the clocks.
    kept: BTreeMap<u32, u32>,
    pub log: Log,
    pub typed: VecDeque<u8>,
    pub missing: BTreeSet<&'static str>,
    pub adc_last: u16,
    clock_hz: f64,
    /// Something runs and needs its ticks.
    pub busy: bool,
}

const RCC: u32 = 0x4002_1000;
const GPIO: u32 = 0x4800_0000;
const EXTI: u32 = 0x4001_0400;
const SYSCFG_LINES: u32 = 0x4001_0008;
const ADC: u32 = 0x4001_2400;
const SPI1: u32 = 0x4001_3000;
const I2C1: u32 = 0x4000_5400;

impl Peripherals {
    pub fn new(g0: bool, clock_hz: f64) -> Self {
        let mut ports: [Port; PORTS] = Default::default();
        if g0 {
            // Its pins start switched off.
            for port in &mut ports {
                port.mode = u32::MAX;
            }
            ports[0].mode = 0xEBFF_FFFF;
        } else {
            ports[0].mode = 0x2800_0000;
        }
        ports[0].pull = 0x2400_0000;
        let mut timers: [Timer; 9] = Default::default();
        for (timer, place) in timers.iter_mut().zip(&TIMERS) {
            timer.top = place.max;
        }
        Self {
            g0,
            ports,
            inputs: [0; PORTS],
            timers,
            serial: std::array::from_fn(|_| Serial {
                complete: true,
                ..Serial::default()
            }),
            converter: Converter::default(),
            spi: Spi::default(),
            spi_control: [0, 0x700],
            spi_waiting: VecDeque::new(),
            spi_received: VecDeque::new(),
            bus: Bus {
                status: 1,
                scale: 1.0,
                ..Bus::default()
            },
            lines: [0; 4],
            line_ports: [0; 4],
            kept: BTreeMap::new(),
            log: Log::default(),
            typed: VecDeque::new(),
            missing: BTreeSet::new(),
            adc_last: 0,
            clock_hz,
            busy: false,
        }
    }

    // ---- Pins ----

    /// What a pin has to do that is not a plain output: its level, how it shows, and whether it only
    /// pulls low.
    fn special(&self, port: usize, bit: u32) -> Option<(bool, [&'static str; 2], bool)> {
        let p = &self.ports[port];
        if field(p.mode, bit) != 2 {
            return None;
        }
        let function = p.function[(bit / 8) as usize] >> (4 * (bit % 8)) & 0xF;
        let timer = |timer: usize, channel: usize| {
            self.timers[timer]
                .output(channel, TIMERS[timer].guarded)
                .map(|high| (high, ["PWM·L", "PWM·H"], false))
        };
        let send = |n: usize| {
            self.serial[n]
                .is_sending_on()
                .then(|| (self.serial[n].uart.line(), ["TX·L", "TX·H"], false))
        };
        let clock = || {
            let rests_high = self.spi_control[0] & 2 != 0;
            (self.spi_control[0] & 1 << 6 != 0)
                .then(|| (self.spi.clock() != rests_high, ["SCK·L", "SCK·H"], false))
        };
        let data = || {
            (self.spi_control[0] & 1 << 6 != 0)
                .then(|| (self.spi.data(), ["MOSI·L", "MOSI·H"], false))
        };
        let scl = || Some((!self.bus.engine.clock_low, ["SCL·L", "SCL·Z"], true));
        let sda = || Some((!self.bus.engine.data_low, ["SDA·L", "SDA·Z"], true));
        let i2c = if self.g0 { 6 } else { 1 };
        match (port, bit, function) {
            (0, 8..=11, 2) => timer(TIM1, bit as usize - 8),
            (0, 0 | 5 | 15, 2) => timer(TIM2, 0),
            (0, 1, 2) | (1, 3, 2) => timer(TIM2, 1),
            (0, 2, 2) | (1, 10, 2) => timer(TIM2, 2),
            (0, 3, 2) | (1, 11, 2) => timer(TIM2, 3),
            (0, 6, 1) | (1, 4, 1) => timer(TIM3, 0),
            (0, 7, 1) | (1, 5, 1) => timer(TIM3, 1),
            (1, 0, 1) => timer(TIM3, 2),
            (1, 1, 1) => timer(TIM3, 3),
            (0, 4 | 7, 4) | (1, 1, 0) => timer(TIM14, 0),
            (0, 6, 5) | (1, 8, 2) => timer(TIM16, 0),
            (0, 7, 5) | (1, 9, 2) => timer(TIM17, 0),
            (0, 9, 1) | (1, 6, 0) => send(0),
            (0, 2 | 14, 1) => send(1),
            (0, 5, 0) | (1, 3, 0) => clock(),
            (0, 7, 0) | (1, 5, 0) => data(),
            (1, 6 | 8, f) if f == i2c => scl(),
            (1, 7 | 9, f) if f == i2c => sda(),
            (0, 9, 4) if !self.g0 => scl(),
            (0, 10, 4) if !self.g0 => sda(),
            (0, 9, 6) if self.g0 => scl(),
            (0, 10, 6) if self.g0 => sda(),
            _ => None,
        }
    }

    pub fn drive(&self, port: usize, bit: u32, wires: &Wires) -> McuPinDrive {
        let p = &self.ports[port];
        let pin = |high: bool, ohms: f64, mode_tag| McuPinDrive {
            voltage_v: if high { wires.vdd } else { wires.gnd },
            conductance_s: 1.0 / ohms,
            mode_tag,
        };
        let pull = |tags: [&'static str; 3]| match field(p.pull, bit) {
            1 => pin(true, 40e3, tags[0]),
            2 => pin(false, 40e3, tags[1]),
            _ => pin(false, 10e6, tags[2]),
        };
        let mode = field(p.mode, bit);
        if mode == 3 {
            return pin(false, 10e6, "AIN");
        }
        if mode == 0 {
            return pull(["IN·PU", "IN·PD", "IN·Z"]);
        }
        let (high, tags, only_low) = match self.special(port, bit) {
            Some(special) => special,
            // Switched to a part of the chip that is off or that is not simulated.
            None if mode == 2 => return pull(["AF·PU", "AF·PD", "AF·Z"]),
            None => (p.out >> bit & 1 != 0, ["OUT·L", "OUT·H"], false),
        };
        if high && (only_low || p.open_drain >> bit & 1 != 0) {
            let tag = if only_low { tags[1] } else { "OUT·Z" };
            return pull([tag; 3]);
        }
        pin(high, 30.0, tags[usize::from(high)])
    }

    /// Bring the levels programs read up to date, after the circuit or an output changed.
    pub fn read_pins(&mut self, wires: &Wires) {
        for port in 0..PORTS {
            let p = &self.ports[port];
            let mut now = wires.high[port] & wires.known[port];
            for bit in 0..16 {
                let mask = 1 << bit;
                let mode = field(p.mode, bit);
                if mode == 3 {
                    now &= !mask;
                } else if mode == 1 && p.open_drain & mask == 0 {
                    now = now & !mask | p.out & mask;
                } else if wires.known[port] & mask == 0 && field(p.pull, bit) == 1 {
                    now |= mask;
                }
            }
            let (rose, fell) = (now & !self.inputs[port], !now & self.inputs[port]);
            self.inputs[port] = now;
            let edges = rose & self.lines[1] | fell & self.lines[2];
            for bit in 0..16 {
                if edges >> bit & 1 != 0
                    && self.line_ports[bit / 4] >> (4 * (bit % 4)) & 0xF == port as u32
                {
                    self.lines[3] |= 1 << bit;
                }
            }
        }
    }

    fn is_high(&self, pins: [(usize, u32); 2]) -> Option<bool> {
        let (port, bit) = pins
            .into_iter()
            .find(|(port, bit)| field(self.ports[*port].mode, *bit) == 2)?;
        Some(self.inputs[port] >> bit & 1 != 0)
    }

    // ---- Time ----

    pub const fn spi_is_busy(&self) -> bool {
        self.spi.is_busy()
    }

    pub fn tick(&mut self, cycles: u32, wires: &Wires) {
        if !self.busy {
            return;
        }
        let mut busy = false;
        for timer in &mut self.timers {
            if timer.control[0] & 1 != 0 {
                timer.tick(cycles);
                busy = true;
            }
        }
        for n in 0..2 {
            let listening = self.serial[n].is_listening();
            if !listening && !self.serial[n].uart.is_sending() {
                continue;
            }
            busy = true;
            let pins = [[(0, 10), (1, 7)], [(0, 3), (0, 15)]][n];
            let wire = self
                .is_high(pins)
                .filter(|_| pins.iter().any(|(p, b)| wires.known[*p] >> b & 1 != 0));
            let port = &mut self.serial[n];
            if !port.uart.is_quiet(&self.typed, wire) {
                let sending = port.uart.is_sending();
                let bit = port.bit();
                port.uart
                    .tick(cycles, bit, listening, &mut self.typed, wire);
                port.complete |= sending && !port.uart.is_sending();
            }
        }
        if self.converter.left > 0 {
            busy = true;
            if cycles >= self.converter.left {
                self.converter.left = 0;
                self.finish_conversion(wires);
            } else {
                self.converter.left -= cycles;
            }
        }
        if self.spi.is_busy() {
            busy = true;
            let input = self.is_high([(0, 6), (1, 4)]).unwrap_or(true);
            if let Some(byte) = self.spi.tick(cycles, input) {
                if self.spi_received.len() < 4 {
                    self.spi_received.push_back(self.in_order(byte));
                }
                self.next_on_spi();
            }
        }
        if self.bus.engine.is_busy() {
            busy = true;
            let wire = self.is_high([(1, 7), (1, 9)]).unwrap_or(true);
            if let Some(byte) = self.bus.engine.tick(cycles, wire) {
                self.bus.advance(byte);
            }
        }
        self.busy = busy;
    }

    /// The interrupts that are asked for, by their number.
    pub fn interrupts(&self) -> u32 {
        let mut asked = 0;
        for (timer, place) in self.timers.iter().zip(&TIMERS) {
            let now = timer.status & timer.enable;
            asked |= u32::from(now & 1 != 0) << place.irq;
            asked |= u32::from(now & 0x1E != 0) << place.channel_irq;
        }
        for (port, (_, irq)) in self.serial.iter().zip(UARTS) {
            asked |= u32::from(port.status() & port.control[0] & 0xE0 != 0) << irq;
        }
        asked |= u32::from(self.converter.status & self.converter.enable & 0x1F != 0) << 12;
        let spi = self.spi_status() & self.spi_control[1] >> 6 & 3;
        asked |= u32::from(spi != 0) << 25;
        let bus = &self.bus;
        // The enabling bits are those of the flags, except the last, which is for two.
        let enabled = bus.control[0] & 0x7E;
        asked |= u32::from(bus.status & enabled != 0) << 23;
        let lines = self.lines[0] & self.lines[3];
        asked |= u32::from(lines & 0x3 != 0) << 5
            | u32::from(lines & 0xC != 0) << 6
            | u32::from(lines & 0xFFF0 != 0) << 7;
        asked
    }

    // ---- ADC ----

    fn conversion_cycles(&self) -> u32 {
        let sampling = [1.5, 7.5, 13.5, 28.5, 41.5, 55.5, 71.5, 239.5];
        let clocks = 12.5 + sampling[(self.converter.sampling & 7) as usize];
        (clocks * self.clock_hz / 14e6).ceil() as u32
    }

    fn finish_conversion(&mut self, wires: &Wires) {
        let c = &self.converter;
        let backwards = c.setup[0] & 4 != 0;
        let channel = if c.todo == 0 {
            0
        } else if backwards {
            c.todo.ilog2()
        } else {
            c.todo.trailing_zeros()
        };
        let pin = |port: usize, bit: u32| wires.volts[port][bit as usize] - wires.gnd;
        let supply = (wires.vdd - wires.gnd).max(0.1);
        let volts = match (self.g0, channel) {
            (_, 0..=7) => pin(0, channel),
            (_, 8 | 9) | (true, 10) => pin(1, channel - 8),
            (true, 11) => pin(1, 10),
            (false, 10..=15) => pin(2, channel - 10),
            // The temperature sensor at 25 °C, and the reference inside.
            (false, 16) => 1.45,
            (true, 12) => 0.76,
            (false, 17) => 1.23,
            (true, 13) => 1.212,
            (true, 15 | 16) => pin(0, channel - 4),
            _ => 0.0,
        };
        let reference = wires
            .reference
            .map_or(supply, |v| (v - wires.gnd).clamp(0.1, supply));
        let code = adc_code(volts / reference, 12);
        self.adc_last = code;
        let c = &mut self.converter;
        let resolution = c.setup[0] >> 3 & 3;
        c.data = u32::from(code) >> (2 * resolution);
        if c.setup[0] & 1 << 5 != 0 {
            c.data <<= 4 + 2 * resolution;
        }
        c.todo &= !(1_u32 << channel);
        c.status |= 1 << 1 | 1 << 2;
        if c.todo == 0 {
            c.status |= 1 << 3;
            if c.setup[0] & 1 << 13 == 0 {
                c.control &= !(1 << 2);
                return;
            }
            c.todo = c.channels;
        }
        self.converter.left = self.conversion_cycles();
    }

    // ---- SPI ----

    fn in_order(&self, byte: u8) -> u8 {
        if self.spi_control[0] & 1 << 7 == 0 {
            byte
        } else {
            byte.reverse_bits()
        }
    }

    fn next_on_spi(&mut self) {
        if self.spi.is_busy() || self.spi_control[0] & 0x44 != 0x44 {
            return;
        }
        if let Some(byte) = self.spi_waiting.pop_front() {
            let half = 1 << (self.spi_control[0] >> 3 & 7);
            let late = self.spi_control[0] & 1 != 0;
            self.spi.send(self.in_order(byte), half, late);
        }
    }

    fn spi_status(&self) -> u32 {
        u32::from(!self.spi_received.is_empty())
            | u32::from(self.spi_waiting.len() <= 2) << 1
            | u32::from(self.spi.is_busy()) << 7
            | (self.spi_received.len() as u32).min(3) << 9
            | (self.spi_waiting.len() as u32).min(3) << 11
    }

    // ---- Registers ----

    pub fn read(&mut self, addr: u32, width: Width) -> u32 {
        let addr = self.place(addr);
        let offset = addr & 0x3FF;
        if let Some(n) = port_at(addr) {
            let p = &self.ports[n];
            return match offset {
                0x00 => p.mode,
                0x04 => p.open_drain,
                0x08 => p.speed,
                0x0C => p.pull,
                0x10 => self.inputs[n],
                0x14 => p.out,
                0x20 => p.function[0],
                0x24 => p.function[1],
                _ => 0,
            };
        }
        if let Some(n) = timer_at(addr) {
            return self.timers[n].read(offset);
        }
        if let Some(n) = uart_at(addr) {
            let port = &mut self.serial[n];
            return match offset {
                0x00..=0x08 => port.control[(offset / 4) as usize],
                0x0C => port.divider,
                0x1C => port.status(),
                0x24 => {
                    port.last = port.uart.take().unwrap_or(port.last);
                    u32::from(port.last)
                }
                _ => 0,
            };
        }
        match addr {
            _ if addr & !0x3FF == ADC => self.converter.read(offset),
            _ if addr & !0x3FF == SPI1 => match offset {
                0x00 | 0x04 => self.spi_control[(offset / 4) as usize],
                0x08 => self.spi_status(),
                0x0C => {
                    let mut next = || u32::from(self.spi_received.pop_front().unwrap_or(0));
                    let first = next();
                    if width == 1 {
                        first
                    } else if self.spi_control[1] >> 8 & 0xF > 7 {
                        first << 8 | next()
                    } else {
                        first | next() << 8
                    }
                }
                _ => 0,
            },
            _ if addr & !0x3FF == I2C1 => match offset {
                0x00 => self.bus.control[0],
                0x04 => self.bus.transfer,
                0x08 => self.bus.control[1],
                0x10 => self.bus.timing,
                0x18 => self.bus.status,
                0x24 => {
                    self.bus.status &= !(1 << 2);
                    let byte = self.bus.received;
                    self.bus.go_on();
                    self.busy = true;
                    u32::from(byte)
                }
                _ => 0,
            },
            _ if (EXTI..EXTI + 0x18).contains(&addr) => match offset - (EXTI & 0x3FF) {
                0x00 => self.lines[0],
                0x08 => self.lines[1],
                0x0C => self.lines[2],
                0x14 => self.lines[3],
                _ => 0,
            },
            _ if (SYSCFG_LINES..SYSCFG_LINES + 16).contains(&addr) => {
                self.line_ports[((addr - SYSCFG_LINES) / 4) as usize]
            }
            _ => self.read_kept(addr),
        }
    }

    pub fn write(&mut self, addr: u32, val: u32, width: Width) {
        let addr = self.place(addr);
        let offset = addr & 0x3FF;
        self.busy = true;
        if let Some(n) = port_at(addr) {
            let p = &mut self.ports[n];
            match offset {
                0x00 => p.mode = val,
                0x04 => p.open_drain = val & 0xFFFF,
                0x08 => p.speed = val,
                0x0C => p.pull = val,
                0x14 => p.out = val & 0xFFFF,
                // To set wins over to clear.
                0x18 => p.out = p.out & !(val >> 16) | val & 0xFFFF,
                0x20 => p.function[0] = val,
                0x24 => p.function[1] = val,
                0x28 => p.out &= !(val & 0xFFFF),
                _ => {}
            }
            return;
        }
        if let Some(n) = timer_at(addr) {
            self.timers[n].write(offset, val, TIMERS[n].max);
            return;
        }
        if let Some(n) = uart_at(addr) {
            let port = &mut self.serial[n];
            match offset {
                0x00..=0x08 => port.control[(offset / 4) as usize] = val,
                0x0C => port.divider = val & 0xFFFF,
                0x18 if val & 1 << 3 != 0 => {
                    port.uart.take();
                }
                0x20 if val & 1 << 6 != 0 => port.complete = false,
                0x28 if port.is_sending_on() => {
                    let bit = port.bit();
                    port.uart.send(val as u8, bit);
                    port.complete = false;
                    self.log.push(val as u8);
                }
                _ => {}
            }
            return;
        }
        match addr {
            _ if addr & !0x3FF == ADC => self.write_converter(offset, val),
            _ if addr & !0x3FF == SPI1 => {
                match offset {
                    0x00 | 0x04 => self.spi_control[(offset / 4) as usize] = val,
                    0x0C if self.spi_waiting.len() < 4 => {
                        let [low, high] = (val as u16).to_le_bytes();
                        if width == 1 {
                            self.spi_waiting.push_back(low);
                        } else if self.spi_control[1] >> 8 & 0xF > 7 {
                            self.spi_waiting.extend([high, low]);
                        } else {
                            self.spi_waiting.extend([low, high]);
                        }
                    }
                    _ => {}
                }
                self.next_on_spi();
            }
            _ if addr & !0x3FF == I2C1 => {
                // On an STM32F0 it has the 8 MHz clock inside, unless told otherwise.
                let own = !self.g0 && self.read_kept(RCC + 0x30) & 1 << 4 == 0;
                self.bus.scale = if own { self.clock_hz / 8e6 } else { 1.0 };
                self.bus.write(offset, val);
            }
            _ if (EXTI..EXTI + 0x18).contains(&addr) => match offset - (EXTI & 0x3FF) {
                0x00 => self.lines[0] = val,
                0x08 => self.lines[1] = val,
                0x0C => self.lines[2] = val,
                0x10 => self.lines[3] |= val,
                0x14 => self.lines[3] &= !val,
                _ => {}
            },
            _ if (SYSCFG_LINES..SYSCFG_LINES + 16).contains(&addr) => {
                self.line_ports[((addr - SYSCFG_LINES) / 4) as usize] = val;
            }
            _ if self.choose_lines(addr, val) => {}
            _ => {
                self.kept.insert(addr, val);
                if let Some(name) = missing_at(addr) {
                    self.missing.insert(name);
                }
            }
        }
    }

    /// The address an STM32F0 has a register at.
    fn place(&self, addr: u32) -> u32 {
        if self.g0 && (0x5000_0000..0x5000_1800).contains(&addr) {
            return addr - 0x5000_0000 + GPIO;
        }
        if self.g0 && addr & !0x3FF == 0x4002_1800 {
            // The lines for interrupts on pins moved and have a flag for each edge.
            return match addr & 0x3FF {
                0x00 => EXTI + 0x08,
                0x04 => EXTI + 0x0C,
                0x08 => EXTI + 0x10,
                0x0C | 0x10 => EXTI + 0x14,
                0x80 => EXTI,
                _ => addr,
            };
        }
        addr
    }

    /// Clocks are ready as soon as they are switched on, and other registers keep their value.
    fn read_kept(&self, addr: u32) -> u32 {
        let get = |a: u32| self.kept.get(&a).copied().unwrap_or(0);
        let val = get(addr);
        let ready = |on: u32| val | (val >> on & 1) << (on + 1);
        match (self.g0, addr.wrapping_sub(RCC)) {
            (false, 0x00) => {
                let on = if self.kept.contains_key(&addr) {
                    val
                } else {
                    0x81
                };
                on & !0x0202_0002 | (on & 0x0101_0001) << 1
            }
            (true, 0x00) => {
                let on = if self.kept.contains_key(&addr) {
                    val
                } else {
                    0x100
                };
                on & !0x0202_0400 | (on & 0x0101_0000) << 1 | (on & 0x100) << 2
            }
            (false, 0x04) => val & !0xC | (val & 3) << 2,
            (true, 0x08) => val & !0x38 | (val & 7) << 3,
            // The slow clock inside and the one for the ADC.
            (false, 0x24 | 0x34) | (true, 0x60) => ready(0),
            // Switching a peripheral on in the G0 pin line selection.
            _ if self.g0 && (0x4002_1860..0x4002_1870).contains(&addr) => {
                let ports = self.line_ports[((addr - 0x4002_1860) / 4) as usize];
                (0..4).fold(0, |v, k| v | (ports >> (4 * k) & 0xF) << (8 * k))
            }
            _ => val,
        }
    }

    /// The G0 has a byte for each pin line.
    fn choose_lines(&mut self, addr: u32, val: u32) -> bool {
        if !self.g0 || !(0x4002_1860..0x4002_1870).contains(&addr) {
            return false;
        }
        self.line_ports[((addr - 0x4002_1860) / 4) as usize] =
            (0..4).fold(0, |v, k| v | (val >> (8 * k) & 0xF) << (4 * k));
        true
    }

    fn write_converter(&mut self, offset: u32, val: u32) {
        let c = &mut self.converter;
        match offset {
            0x00 => c.status &= !val,
            0x04 => c.enable = val,
            0x08 => {
                // Calibration takes no time. Bits that start something are cleared when it is done.
                if val & 1 << 31 != 0 {
                    c.status |= 1 << 11;
                }
                if val & 2 != 0 {
                    c.control &= !5;
                    c.status &= !1;
                    c.left = 0;
                } else if val & 1 != 0 {
                    c.control |= 1;
                    c.status |= 1;
                }
                if val & 1 << 4 != 0 {
                    c.control &= !(1 << 2);
                    c.left = 0;
                } else if val & 4 != 0 && c.control & 5 == 1 {
                    c.control |= 4;
                    c.todo = c.channels;
                    self.converter.left = self.conversion_cycles();
                }
                let keep = 1 << 28;
                self.converter.control = self.converter.control & !keep | val & keep;
            }
            0x0C | 0x10 => c.setup[(offset / 4 - 3) as usize] = val,
            0x14 => c.sampling = val,
            0x28 => {
                c.channels = val & 0x7_FFFF;
                c.status |= 1 << 13;
            }
            0x308 => c.common = val,
            _ => {}
        }
    }

    /// The core clock the program chose, in Hz, or None while it left that alone. `crystal` is the
    /// one on the board.
    pub fn clock_chosen(&self, crystal: f64) -> Option<f64> {
        let get = |offset: u32| self.kept.get(&(RCC + offset)).copied();
        let part = |word: Option<u32>, bit: u32, mask: u32| word.unwrap_or(0) >> bit & mask;
        let divided = |hz: f64, code: u32| match code {
            0..=7 => hz,
            8..=11 => hz / f64::from(1_u32 << (code - 7)),
            _ => hz / f64::from(1_u32 << (code - 6)),
        };
        if self.g0 {
            let config = get(0x08)?;
            let pll = get(0x0C);
            let hz = match config & 7 {
                0 => 16e6 / f64::from(1_u32 << part(get(0x00), 11, 7)),
                1 => crystal,
                2 => {
                    let source = if part(pll, 0, 3) == 3 { crystal } else { 16e6 };
                    source / f64::from(part(pll, 4, 7) + 1) * f64::from(part(pll, 8, 0x7F))
                        / f64::from(part(pll, 29, 7) + 1)
                }
                _ => return None,
            };
            return Some(divided(hz, config >> 8 & 0xF)).filter(|hz| *hz >= 1e3);
        }
        let config = get(0x04)?;
        let before = f64::from(part(get(0x2C), 0, 0xF) + 1);
        let hz = match config & 3 {
            0 => 8e6,
            1 => crystal,
            2 => {
                let source = match config >> 15 & 3 {
                    0 => 4e6,
                    1 => 8e6 / before,
                    2 => crystal / before,
                    _ => 48e6 / before,
                };
                source * f64::from((config >> 18 & 0xF).min(14) + 2)
            }
            _ => 48e6,
        };
        Some(divided(hz, config >> 4 & 0xF))
    }

    pub fn set_clock(&mut self, clock_hz: f64) {
        self.clock_hz = clock_hz;
    }
}

impl Converter {
    fn read(&mut self, offset: u32) -> u32 {
        match offset {
            0x00 => self.status,
            0x04 => self.enable,
            0x08 => self.control,
            0x0C | 0x10 => self.setup[(offset / 4 - 3) as usize],
            0x14 => self.sampling,
            0x28 => self.channels,
            0x40 => {
                self.status &= !(1 << 2);
                self.data
            }
            0x308 => self.common,
            _ => 0,
        }
    }
}

impl Bus {
    /// A clock period, from the times for low and high.
    fn period(&self) -> u32 {
        let t = self.timing;
        let clocks = ((t >> 28) + 1) * ((t & 0xFF) + (t >> 8 & 0xFF) + 2);
        (f64::from(clocks) * self.scale) as u32
    }

    fn write(&mut self, offset: u32, val: u32) {
        match offset {
            0x00 => {
                self.control[0] = val;
                if val & 1 == 0 {
                    self.engine = I2c::default();
                    self.step = BusStep::Rest;
                    self.status = 1;
                }
            }
            0x04 => {
                self.transfer = val;
                if self.control[0] & 1 == 0 {
                    return;
                }
                if val & 1 << 13 != 0 {
                    self.left = val >> 16 & 0xFF;
                    self.step = BusStep::Start;
                    self.status = self.status & !(1 << 6) | 1 << 15;
                    self.engine.start(self.period());
                } else if val & 1 << 14 != 0 {
                    self.stop();
                }
            }
            0x08 => self.control[1] = val,
            0x10 => self.timing = val,
            0x1C => self.status &= !(val & 0x3F38),
            0x28 if self.status & 2 != 0 => {
                self.status &= !3;
                self.step = BusStep::Data;
                self.engine.write(val as u8, self.period());
            }
            _ => {}
        }
    }

    fn stop(&mut self) {
        self.step = BusStep::Stop;
        self.engine.stop(self.period());
    }

    /// After the address or a byte: the next byte, or the end.
    fn go_on(&mut self) {
        if self.engine.is_busy() || !matches!(self.step, BusStep::Address | BusStep::Data) {
            return;
        }
        if self.left == 0 {
            if self.transfer & 1 << 25 != 0 {
                self.stop();
            } else {
                self.status |= 1 << 6;
            }
        } else if self.transfer & 1 << 10 == 0 {
            self.status |= 3;
        } else if self.status & 1 << 2 == 0 {
            self.step = BusStep::Data;
            self.engine.read(self.left > 1, self.period());
        }
    }

    fn advance(&mut self, byte: u8) {
        match self.step {
            BusStep::Start => {
                self.transfer &= !(1 << 13);
                self.step = BusStep::Address;
                let read = self.transfer >> 10 & 1;
                let address = (self.transfer & 0xFE | read) as u8;
                self.engine.write(address, self.period());
                return;
            }
            // Nobody answered: it says so and lets go of the bus by itself.
            BusStep::Address if !self.engine.acknowledged => {
                self.status |= 1 << 4;
                self.stop();
                return;
            }
            BusStep::Data => {
                if self.transfer & 1 << 10 == 0 && !self.engine.acknowledged {
                    self.status |= 1 << 4;
                    self.stop();
                    return;
                }
                self.left = self.left.saturating_sub(1);
                if self.transfer & 1 << 10 != 0 {
                    self.received = byte;
                    self.status |= 1 << 2;
                    // The last byte ends the transfer; others wait to be read.
                    if self.left > 0 {
                        return;
                    }
                }
            }
            BusStep::Stop => {
                self.transfer &= !(1 << 14);
                self.step = BusStep::Rest;
                self.status = self.status & !(1 << 15) | 1 << 5;
                return;
            }
            _ => {}
        }
        self.go_on();
    }
}

fn port_at(addr: u32) -> Option<usize> {
    let n = addr.checked_sub(GPIO)? as usize / 0x400;
    (n < PORTS).then_some(n)
}

fn timer_at(addr: u32) -> Option<usize> {
    TIMERS.iter().position(|t| t.base == addr & !0x3FF)
}

fn uart_at(addr: u32) -> Option<usize> {
    UARTS.iter().position(|u| u.0 == addr & !0x3FF)
}

/// Parts that a program may wait for or rely on. Others only keep settings.
fn missing_at(addr: u32) -> Option<&'static str> {
    Some(match addr & !0x3FF {
        0x4002_0000 => "DMA",
        0x4000_5800 => "I2C2",
        0x4000_3800 => "SPI2",
        0x4000_4800 | 0x4000_4C00 | 0x4000_5000 => "USART3 and higher",
        0x4000_2800 => "Real-time clock",
        0x4000_3000 | 0x4000_2C00 => "Watchdog",
        0x4000_5C00 | 0x4000_6000 => "USB",
        0x4000_6400 => "CAN",
        0x4000_7400 => "DAC",
        0x4000_8000 | 0x4000_7C00 | 0x4000_9400 => "Low-power timers and UART",
        0x4002_3000 => "CRC unit",
        0x4002_4000 => "Touch sensing",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(p: &mut Peripherals, cycles: u32) {
        let wires = Wires::default();
        for _ in 0..cycles / 4 {
            p.tick(4, &wires);
        }
    }

    /// The master side of I²C as ST's library does it: write a register number, then read two bytes
    /// after a repeated start.
    #[test]
    fn i2c_goes_through_the_states_a_driver_waits_for() {
        let mut p = Peripherals::new(false, 8e6);
        p.write(I2C1 + 0x10, 0x1042_C3C7, 4);
        p.write(I2C1, 1, 4);
        // PB7 is the data, and something holds it low.
        p.write(GPIO + 0x400, 2 << 14, 4);
        assert_eq!(p.read(I2C1 + 0x18, 4) & 1 << 15, 0);
        p.write(I2C1 + 0x04, 0x90 | 1 << 16 | 1 << 13, 4);
        assert_ne!(p.read(I2C1 + 0x18, 4) & 1 << 15, 0, "busy");
        run(&mut p, 20_000);
        assert_ne!(p.read(I2C1 + 0x18, 4) & 2, 0, "wants a byte");
        p.write(I2C1 + 0x28, 0x3B, 4);
        assert_eq!(p.read(I2C1 + 0x18, 4) & 1 << 6, 0);
        run(&mut p, 20_000);
        assert_ne!(p.read(I2C1 + 0x18, 4) & 1 << 6, 0, "transfer complete");
        p.write(I2C1 + 0x04, 0x90 | 1 << 10 | 2 << 16 | 1 << 13 | 1 << 25, 4);
        for _ in 0..2 {
            run(&mut p, 20_000);
            assert_ne!(p.read(I2C1 + 0x18, 4) & 1 << 2, 0, "a byte arrived");
            assert_eq!(p.read(I2C1 + 0x24, 4), 0);
        }
        run(&mut p, 20_000);
        let status = p.read(I2C1 + 0x18, 4);
        assert_ne!(status & 1 << 5, 0, "stopped");
        assert_eq!(status & 1 << 15, 0, "free again");
        p.write(I2C1 + 0x1C, 1 << 5, 4);
        assert_eq!(p.read(I2C1 + 0x18, 4) & 1 << 5, 0);

        // With nobody there it says so, and stops by itself.
        p.write(GPIO + 0x400, 0, 4);
        p.write(I2C1 + 0x04, 0x90 | 1 << 16 | 1 << 13, 4);
        run(&mut p, 40_000);
        let status = p.read(I2C1 + 0x18, 4);
        assert_eq!(status & 0x8032, 0x30);
    }

    #[test]
    fn spi_sends_what_is_queued_and_says_when_it_is_done() {
        let mut p = Peripherals::new(false, 8e6);
        p.write(SPI1 + 0x04, 0x1700, 4);
        p.write(SPI1, 0x34C, 4);
        p.write(SPI1 + 0x0C, 0xA5, 1);
        p.write(SPI1 + 0x0C, 0x5A, 1);
        assert_ne!(p.read(SPI1 + 0x08, 4) & 1 << 7, 0, "busy");
        run(&mut p, 200);
        let status = p.read(SPI1 + 0x08, 4);
        assert_eq!(status & 0x83, 3, "idle, with two bytes received");
        // Nothing drives the input: it reads as ones.
        assert_eq!(p.read(SPI1 + 0x0C, 1), 0xFF);
        assert_eq!(p.read(SPI1 + 0x0C, 1), 0xFF);
        assert_eq!(p.read(SPI1 + 0x08, 4) & 1, 0);
    }

    #[test]
    fn a_g0_has_its_ports_and_clocks_elsewhere() {
        let mut p = Peripherals::new(true, 16e6);
        let wires = Wires {
            vdd: 3.3,
            ..Wires::default()
        };
        // PB3 as an output, switched on.
        p.write(0x5000_0400, 0xFFFF_FF7F, 4);
        p.write(0x5000_0418, 1 << 3, 4);
        assert_eq!(p.drive(1, 3, &wires).mode_tag, "OUT·H");
        assert_eq!(p.drive(1, 4, &wires).mode_tag, "AIN");
        // 16 MHz / 1 * 8 / 2 = 64 MHz, with every flag a program waits for.
        assert_ne!(p.read(RCC, 4) & 1 << 10, 0);
        p.write(RCC + 0x0C, 1 << 29 | 1 << 28 | 8 << 8 | 2, 4);
        p.write(RCC, 0x100 | 1 << 24, 4);
        assert_ne!(p.read(RCC, 4) & 1 << 25, 0);
        p.write(RCC + 0x08, 2, 4);
        assert_eq!(p.read(RCC + 0x08, 4) >> 3 & 7, 2);
        assert_eq!(p.clock_chosen(8e6), Some(64e6));
    }

    #[test]
    fn a_center_aligned_timer_has_the_period_of_the_datasheet() {
        let mut p = Peripherals::new(false, 8e6);
        let tim3 = 0x4000_0400;
        p.write(tim3 + 0x2C, 100, 4);
        p.write(tim3 + 0x34, 30, 4);
        p.write(tim3 + 0x18, 0x60, 4);
        p.write(tim3 + 0x20, 1, 4);
        p.write(tim3, 0x21, 4);
        let wires = Wires::default();
        let (mut on, mut rises, mut was) = (0, 0, true);
        for _ in 0..20_000 {
            p.tick(1, &wires);
            let now = p.timers[TIM3].output(0, false) == Some(true);
            on += u32::from(now);
            rises += u32::from(now && !was);
            was = now;
        }
        // 200 counts there and back, 59 of them below 30.
        assert_eq!((on, rises), (5900, 100));
    }
}
