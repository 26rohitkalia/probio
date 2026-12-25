//! The peripherals of an STM32F1 (the chip of a "Blue Pill") and an STM32F4. Both have the serial
//! ports, I²C, SPI and converters of the first STM32 chips, and differ in their pins, clocks and DMA.
//!
//! As on the chips, a part whose clock is off keeps nothing that is written to it, and an STM32F1
//! uses some of its pins for a debugger until the program lets go of them. Programs that forget
//! about either are told. What is missing here is named, as in `stm32`.

#![allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use crate::avr::{adc_code, McuPinDrive};
use crate::serial::{I2c, Log, Spi, Uart};
use crate::stm32::{field, Port, Wires, PORTS};
use crate::stm32_pins::{Ask, Role, F1, F1_ASKS, F4, F4_ASKS};
use crate::stm32_timer::Timer;
use crate::Crystal;

/// Where the timers are and which interrupts they have: for a period, and for the channels. A `u32`
/// of 0 for one that does not exist.
struct Place {
    base: u32,
    irq: u8,
    channel_irq: u8,
}

const fn place(base: u32, irq: u8, channel_irq: u8) -> Place {
    Place {
        base,
        irq,
        channel_irq,
    }
}

const NONE: Place = place(0, 0, 0);
const F1_TIMERS: [Place; 14] = [
    place(0x4001_2C00, 25, 27),
    place(0x4000_0000, 28, 28),
    place(0x4000_0400, 29, 29),
    place(0x4000_0800, 30, 30),
    place(0x4000_0C00, 50, 50),
    place(0x4000_1000, 54, 54),
    place(0x4000_1400, 55, 55),
    place(0x4001_3400, 44, 46),
    NONE,
    NONE,
    NONE,
    NONE,
    NONE,
    NONE,
];
const F4_TIMERS: [Place; 14] = [
    place(0x4001_0000, 25, 27),
    place(0x4000_0000, 28, 28),
    place(0x4000_0400, 29, 29),
    place(0x4000_0800, 30, 30),
    place(0x4000_0C00, 50, 50),
    place(0x4000_1000, 54, 54),
    place(0x4000_1400, 55, 55),
    place(0x4001_0400, 44, 46),
    place(0x4001_4000, 24, 24),
    place(0x4001_4400, 25, 25),
    place(0x4001_4800, 26, 26),
    place(0x4000_1800, 43, 43),
    place(0x4000_1C00, 44, 44),
    place(0x4000_2000, 45, 45),
];
/// TIM1 and TIM8 have a switch for all their outputs.
const fn is_guarded(timer: usize) -> bool {
    timer == 0 || timer == 7
}

const F1_PORTS: [u32; 6] = [
    0x4001_3800,
    0x4000_4400,
    0x4000_4800,
    0x4000_4C00,
    0x4000_5000,
    0,
];
const F4_PORTS: [u32; 6] = [
    0x4001_1000,
    0x4000_4400,
    0x4000_4800,
    0x4000_4C00,
    0x4000_5000,
    0x4001_1400,
];
const SERIAL_IRQ: [u8; 6] = [37, 38, 39, 52, 53, 71];
const SPI: [u32; 3] = [0x4001_3000, 0x4000_3800, 0x4000_3C00];
const SPI_IRQ: [u8; 3] = [35, 36, 51];
const I2C: [u32; 3] = [0x4000_5400, 0x4000_5800, 0x4000_5C00];
const I2C_IRQ: [u8; 3] = [31, 33, 72];

const F1_RCC: u32 = 0x4002_1000;
const F4_RCC: u32 = 0x4002_3800;
const AFIO: u32 = 0x4001_0000;
const APB1_END: u32 = 0x4001_0000;

#[derive(Debug, Clone, Default)]
struct Serial {
    uart: Uart,
    log: Log,
    control: [u32; 3],
    divider: u32,
    /// Sent everything.
    complete: bool,
    /// The line rested for as long as a byte takes, after some.
    idle: bool,
    idle_left: u32,
    last: u8,
    /// Clocks of the processor to one of this port.
    scale: u32,
}

impl Serial {
    const fn has(&self, bits: u32) -> bool {
        self.control[0] & bits == bits
    }

    const fn is_sending_on(&self) -> bool {
        self.has(1 << 13 | 1 << 3)
    }

    const fn is_listening(&self) -> bool {
        self.has(1 << 13 | 1 << 2)
    }

    fn bit(&self) -> u32 {
        let clocks = if self.control[0] & 1 << 15 == 0 {
            self.divider
        } else {
            // Sampled eight times a bit: the fraction has a digit less.
            ((self.divider & 0xFFF0) + ((self.divider & 7) << 1)) / 2
        };
        clocks.max(1) * self.scale
    }

    fn status(&self) -> u32 {
        u32::from(self.idle) << 4
            | u32::from(self.uart.has_received()) << 5
            | u32::from(self.complete) << 6
            | u32::from(self.uart.has_room()) << 7
    }

    fn asks(&self) -> bool {
        self.status() & self.control[0] & 0xF0 != 0
    }
}

#[derive(Debug, Clone, Default)]
struct SpiPort {
    engine: Spi,
    control: [u32; 2],
    waiting: Option<u16>,
    received: Option<u16>,
    last: u16,
    lost: bool,
    scale: u32,
}

impl SpiPort {
    const fn is_on(&self) -> bool {
        self.control[0] & 0x44 == 0x44
    }

    /// It only listens, and keeps the clock going for that.
    const fn only_listens(&self) -> bool {
        self.control[0] & 1 << 10 != 0 || self.control[0] >> 14 & 3 == 2
    }

    fn status(&self) -> u32 {
        u32::from(self.received.is_some())
            | u32::from(self.waiting.is_none()) << 1
            | u32::from(self.lost) << 6
            | u32::from(self.engine.is_busy()) << 7
    }

    fn asks(&self) -> bool {
        let now = self.status();
        now & self.control[1] >> 6 & 3 != 0 || self.lost && self.control[1] & 1 << 5 != 0
    }

    const fn wide(&self) -> bool {
        self.control[0] & 1 << 11 != 0
    }

    fn in_order(&self, word: u16) -> u16 {
        match (self.control[0] & 1 << 7 != 0, self.wide()) {
            (false, _) => word,
            (true, true) => word.reverse_bits(),
            (true, false) => u16::from((word as u8).reverse_bits()),
        }
    }

    fn go_on(&mut self) {
        if self.engine.is_busy() || !self.is_on() {
            return;
        }
        let word = if self.only_listens() {
            Some(0)
        } else {
            self.waiting.take()
        };
        if let Some(word) = word {
            let half = self.scale << (self.control[0] >> 3 & 7);
            let bits = if self.wide() { 16 } else { 8 };
            let late = self.control[0] & 1 != 0;
            self.engine.send_word(self.in_order(word), bits, half, late);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Step {
    #[default]
    Rest,
    Start,
    Address,
    /// The address was answered, and the program has not taken note.
    Answered,
    Send,
    Receive,
    Stop,
}

/// Flags of the first status register of I²C.
const STARTED: u32 = 1;
const ADDRESSED: u32 = 1 << 1;
const FINISHED: u32 = 1 << 2;
const HAS_BYTE: u32 = 1 << 6;
const WANTS_BYTE: u32 = 1 << 7;
const NO_ANSWER: u32 = 1 << 10;

/// The controlling side of the first kind of I²C, where the program does each step.
#[derive(Debug, Clone, Default)]
struct Bus {
    engine: I2c,
    step: Step,
    control: [u32; 2],
    other: [u32; 2],
    clock: u32,
    rise: u32,
    status: u32,
    /// The program looked at the status and saw that the address was answered.
    saw_address: bool,
    owns: bool,
    sends: bool,
    data: u8,
    /// A second byte: one to send next, or one that came in while the last was not read.
    second: Option<u8>,
    /// Bytes that came in since the address.
    count: u32,
    /// The last byte that came in was not answered, so nothing more comes.
    refused: bool,
    /// The next byte is the last that is transferred by itself.
    is_last: bool,
    scale: u32,
}

impl Bus {
    fn period(&self) -> u32 {
        let clocks = match self.clock >> 14 & 3 {
            2 => 3,
            3 => 25,
            _ => 2,
        } * (self.clock & 0xFFF).max(1);
        clocks * self.scale
    }

    fn on(&self) -> bool {
        self.control[0] & 1 != 0
    }

    fn answers(&self) -> bool {
        let next = self.control[0] & 1 << 11 != 0 && self.count == 0;
        (self.control[0] & 1 << 10 != 0 || next) && !self.is_last
    }

    fn status_2(&self) -> u32 {
        u32::from(self.owns) | u32::from(self.owns) << 1 | u32::from(self.owns && self.sends) << 2
    }

    fn asks(&self) -> bool {
        let steps = STARTED | ADDRESSED | FINISHED;
        let bytes = if self.control[1] & 1 << 10 == 0 {
            0
        } else {
            HAS_BYTE | WANTS_BYTE
        };
        self.control[1] & 1 << 9 != 0 && self.status & (steps | bytes) != 0
    }

    fn fails(&self) -> bool {
        self.control[1] & 1 << 8 != 0 && self.status & 0xF00 != 0
    }

    /// Whatever comes next, once the last thing is over.
    fn go_on(&mut self) {
        if !self.on() || self.engine.is_busy() {
            return;
        }
        let between = matches!(self.step, Step::Rest | Step::Send | Step::Receive);
        if self.control[0] & 1 << 9 != 0 && self.owns && self.step != Step::Start {
            if self.step == Step::Answered && self.status & ADDRESSED != 0 {
                return;
            }
            self.step = Step::Stop;
            self.engine.stop(self.period());
        } else if self.control[0] & 1 << 8 != 0 && (between || self.step == Step::Address) {
            self.step = Step::Start;
            self.status &= !(FINISHED | WANTS_BYTE);
            self.engine.start(self.period());
        } else if self.step == Step::Send {
            if let Some(byte) = self.second.take() {
                self.status = self.status & !FINISHED | WANTS_BYTE;
                self.engine.write(byte, self.period());
            }
        } else if self.step == Step::Receive && !self.refused && self.second.is_none() {
            self.engine.read(self.answers(), self.period());
        }
    }

    fn tick(&mut self, cycles: u32, wire: bool) {
        if self.step == Step::Receive {
            self.engine.answer(self.answers());
        }
        let Some(byte) = self.engine.tick(cycles, wire) else {
            return;
        };
        match self.step {
            Step::Start => {
                self.control[0] &= !(1 << 8);
                self.owns = true;
                self.status |= STARTED;
                // It waits for the address.
                self.step = Step::Address;
                return;
            }
            Step::Address => {
                if self.engine.acknowledged {
                    self.status |= ADDRESSED;
                    self.step = Step::Answered;
                } else {
                    self.status |= NO_ANSWER;
                    self.step = Step::Rest;
                }
                return;
            }
            Step::Send => {
                if !self.engine.acknowledged {
                    self.status |= NO_ANSWER;
                    self.second = None;
                } else if self.second.is_none() {
                    self.status |= FINISHED;
                }
            }
            Step::Receive => {
                self.refused = !self.answers();
                self.count += 1;
                if self.status & HAS_BYTE == 0 {
                    self.data = byte;
                    self.status |= HAS_BYTE;
                } else {
                    self.second = Some(byte);
                    self.status |= FINISHED;
                }
            }
            Step::Stop => {
                self.control[0] &= !(1 << 9);
                self.step = Step::Rest;
                self.owns = false;
                self.status &= !(FINISHED | WANTS_BYTE);
            }
            Step::Rest | Step::Answered => {}
        }
        self.go_on();
    }

    fn write_data(&mut self, val: u8) {
        if self.status & STARTED != 0 {
            self.status &= !STARTED;
            self.sends = val & 1 == 0;
            self.step = Step::Address;
            self.engine.write(val, self.period());
        } else if self.step == Step::Send {
            self.second = Some(val);
            self.status &= !(WANTS_BYTE | FINISHED);
        }
    }

    fn take_data(&mut self) -> u8 {
        let byte = self.data;
        self.status &= !(HAS_BYTE | FINISHED);
        if self.step != Step::Send && self.status & STARTED == 0 {
            if let Some(next) = self.second.take() {
                self.data = next;
                self.status |= HAS_BYTE;
            }
        }
        byte
    }

    /// The program saw that the address was answered.
    fn noted(&mut self) {
        if self.status & ADDRESSED == 0 || !self.saw_address {
            return;
        }
        self.saw_address = false;
        self.status &= !ADDRESSED;
        self.count = 0;
        self.refused = false;
        self.second = None;
        if self.sends {
            self.step = Step::Send;
            self.status |= WANTS_BYTE;
        } else {
            self.step = Step::Receive;
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Converter {
    status: u32,
    control: [u32; 2],
    sampling: [u32; 2],
    order: [u32; 3],
    data: u32,
    left: u32,
    /// Where it is in the order.
    at: u32,
    asks: bool,
}

impl Converter {
    fn channel(&self) -> u32 {
        let word = self.order[2 - (self.at / 6) as usize];
        word >> (5 * (self.at % 6)) & 0x1F
    }

    const fn last(&self) -> u32 {
        if self.control[0] & 1 << 8 == 0 {
            0
        } else {
            self.order[0] >> 20 & 0xF
        }
    }
}

/// One transfer after another, without the program.
#[derive(Debug, Clone, Copy, Default)]
struct Stream {
    control: u32,
    count: u32,
    device: u32,
    memory: [u32; 2],
    fifo: u32,
    /// As they were when it was switched on.
    whole: u32,
    done: u32,
}

/// How a stream is set, in the same way for both kinds.
struct Setting {
    from_memory: bool,
    /// Between two places in the memory, without waiting for anyone.
    copies: bool,
    ring: bool,
    device_moves: bool,
    memory_moves: bool,
    device_width: u32,
    memory_width: u32,
}

/// Reads and writes for the processor to do.
pub(crate) struct Move {
    pub from: u32,
    pub width: u32,
    pub to: u32,
    pub to_width: u32,
}

/// What pins do.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Analog,
    /// Pulled up, down or not at all.
    Input(Option<bool>),
    /// Only pulls low.
    Output(bool),
    Special(bool),
    /// It still belongs to the debugger.
    Debugger,
}

const DEBUG_PINS: [(usize, u32); 3] = [(0, 15), (1, 3), (1, 4)];

#[derive(Debug, Clone)]
pub(crate) struct Classic {
    f4: bool,
    ports: [Port; PORTS],
    inputs: [u32; PORTS],
    /// Which pins have something connected.
    known: [u32; PORTS],
    /// Pins that are analog, that are driven to a level, and that can be pulled up.
    kinds: [[u32; 3]; PORTS],
    timers: [Timer; 14],
    serial: [Serial; 6],
    spi: [SpiPort; 3],
    bus: [Bus; 3],
    converters: [Converter; 3],
    streams: [[Stream; 8]; 2],
    /// What the streams have to say, six bits each.
    told: [[u32; 8]; 2],
    /// Lines for interrupts on pins: enabled, for an event, on a rising edge, on a falling edge,
    /// happened.
    lines: [u32; 5],
    line_ports: [u32; 4],
    /// Of an STM32F1: which pins its parts use.
    remap: u32,
    rcc: [u32; 40],
    kept: BTreeMap<u32, u32>,
    checksum: u32,
    random: u32,
    pub typed: VecDeque<u8>,
    pub missing: BTreeSet<&'static str>,
    mistakes: BTreeSet<String>,
    pub adc_last: u16,
    clock_hz: f64,
}

impl Classic {
    pub fn new(f4: bool, clock_hz: f64) -> Self {
        let mut ports: [Port; PORTS] = Default::default();
        if f4 {
            ports[0].mode = 0xA800_0000;
            ports[0].pull = 0x6400_0000;
            ports[1].mode = 0x0000_0280;
            ports[1].pull = 0x0000_0100;
        } else {
            for port in &mut ports {
                port.function = [0x4444_4444; 2];
            }
        }
        let mut rcc = [0; 40];
        rcc[0] = 0x83;
        if f4 {
            rcc[1] = 0x2400_3010;
            rcc[0x30 / 4] = 0x0010_0000;
        } else {
            rcc[0x14 / 4] = 0x14;
        }
        let mut new = Self {
            f4,
            ports,
            inputs: [0; PORTS],
            known: [0; PORTS],
            kinds: [[0; 3]; PORTS],
            timers: std::array::from_fn(|n| new_timer(f4, n)),
            serial: std::array::from_fn(|_| new_serial()),
            spi: Default::default(),
            bus: Default::default(),
            converters: Default::default(),
            streams: Default::default(),
            told: Default::default(),
            lines: [0; 5],
            line_ports: [0; 4],
            remap: 0,
            rcc,
            kept: BTreeMap::new(),
            checksum: u32::MAX,
            random: 0x2F6E_2B1D,
            typed: VecDeque::new(),
            missing: BTreeSet::new(),
            mistakes: BTreeSet::new(),
            adc_last: 0,
            clock_hz,
        };
        new.divide_clocks();
        for port in 0..PORTS {
            new.sort_pins(port);
        }
        new
    }

    /// The same after a reset: what it sent and what the program lacks stay.
    pub fn restarted(&mut self, clock_hz: f64) -> Self {
        let mut new = Self::new(self.f4, clock_hz);
        for (new, old) in new.serial.iter_mut().zip(&mut self.serial) {
            new.log = std::mem::take(&mut old.log);
        }
        new.typed = std::mem::take(&mut self.typed);
        new.missing = std::mem::take(&mut self.missing);
        new.mistakes = std::mem::take(&mut self.mistakes);
        new
    }

    /// What it sent, on each of its serial ports.
    pub fn text(&self) -> String {
        let used = self
            .serial
            .iter()
            .enumerate()
            .map(|(n, s)| (n, s.log.text()));
        let used: Vec<_> = used.filter(|(_, text)| !text.is_empty()).collect();
        match &used[..] {
            [(_, text)] => text.clone(),
            all => {
                let named = all
                    .iter()
                    .map(|(n, text)| format!("USART{}: {text}", n + 1));
                named.collect::<Vec<_>>().join("\n")
            }
        }
    }

    /// What the program does that can't work on the chip either.
    pub fn mistakes(&self, crystal: Crystal) -> Vec<String> {
        let mut all: Vec<String> = self.mistakes.iter().cloned().collect();
        if crystal == Crystal::Missing && self.rcc[0] >> 16 & 1 != 0 {
            let pin = if self.f4 { "PH0" } else { "OSC_IN" };
            all.push(format!(
                "it waits for a crystal, and nothing is connected to {pin}. The real chip would \
                 stay there, or go on with its own oscillator"
            ));
        }
        for (port, bit) in DEBUG_PINS {
            let setting = self.ports[port].function[bit as usize / 8] >> (4 * (bit % 8)) & 0xF;
            if !self.f4 && setting != 4 && self.mode(port, bit) == Mode::Debugger {
                let letter = ['A', 'B'][port];
                all.push(format!(
                    "it uses P{letter}{bit}, which belongs to the debugger until JTAG is switched \
                     off (SWJ_CFG in AFIO_MAPR)"
                ));
            }
        }
        all
    }

    // ---- Pins ----

    fn mode(&self, port: usize, bit: u32) -> Mode {
        let p = &self.ports[port];
        if self.f4 {
            return match field(p.mode, bit) {
                0 => Mode::Input(match field(p.pull, bit) {
                    1 => Some(true),
                    2 => Some(false),
                    _ => None,
                }),
                1 => Mode::Output(p.open_drain >> bit & 1 != 0),
                2 => Mode::Special(p.open_drain >> bit & 1 != 0),
                _ => Mode::Analog,
            };
        }
        if self.remap >> 24 & 7 < 2 && DEBUG_PINS.contains(&(port, bit)) {
            return Mode::Debugger;
        }
        // Of four bits, two are for the speed, and 0 makes it an input.
        let setting = p.function[(bit / 8) as usize] >> (4 * (bit % 8)) & 0xF;
        match (setting >> 2, setting & 3) {
            (0, 0) => Mode::Analog,
            (2, 0) => Mode::Input(Some(p.out >> bit & 1 != 0)),
            (_, 0) => Mode::Input(None),
            (kind, _) if kind & 2 == 0 => Mode::Output(kind & 1 != 0),
            (kind, _) => Mode::Special(kind & 1 != 0),
        }
    }

    /// What a pin can do for the parts of the chip, as it is set.
    fn roles(&self, port: usize, bit: u32) -> impl Iterator<Item = Role> + '_ {
        let p = &self.ports[port];
        let function = p.function[(bit / 8) as usize] >> (4 * (bit % 8)) & 0xF;
        let is_special = self.f4 && field(p.mode, bit) == 2;
        let (f1, f4): (&[_], &[_]) = if self.f4 { (&[], F4) } else { (F1, &[]) };
        let f1 = f1.iter().filter(move |p| (p.0, p.1) == (port, bit));
        let f1 = f1.filter(|p| self.is_mapped(p.3)).map(|p| p.2);
        let f4 = f4.iter().filter(move |p| (p.0, p.1) == (port, bit));
        let f4 = f4.filter(move |p| is_special && u32::from(p.3) == function);
        f1.chain(f4.map(|p| p.2))
    }

    fn is_mapped(&self, (shift, width, values): (u8, u8, u8)) -> bool {
        let choice = self.remap >> shift & ((1 << width) - 1);
        values >> choice & 1 != 0
    }

    /// The pin a part listens to.
    fn pin_for(&self, role: Role) -> Option<(usize, u32)> {
        if self.f4 {
            let mut all = F4.iter().filter(|p| p.2 == role);
            return all
                .find(|(port, bit, _, function)| {
                    let p = &self.ports[*port];
                    field(p.mode, *bit) == 2
                        && p.function[(bit / 8) as usize] >> (4 * (bit % 8)) & 0xF
                            == u32::from(*function)
                })
                .map(|p| (p.0, p.1));
        }
        let mut all = F1.iter().filter(|p| p.2 == role);
        all.find(|p| self.is_mapped(p.3)).map(|p| (p.0, p.1))
    }

    fn level_for(&self, role: Role) -> Option<bool> {
        let (port, bit) = self.pin_for(role)?;
        Some(self.inputs[port] >> bit & 1 != 0)
    }

    /// The level of the pin a serial port listens to, if anything is connected there.
    fn wire_to(&self, serial: usize) -> Option<bool> {
        let (port, bit) = self.pin_for(Role::Rx(serial))?;
        let known = self.known[port] >> bit & 1 != 0;
        known.then(|| self.inputs[port] >> bit & 1 != 0)
    }

    /// The level a part gives a pin, how it shows, and whether it only pulls low.
    fn level_of(&self, role: Role) -> Option<(bool, [&'static str; 2], bool)> {
        let pwm = |high: bool| (high, ["PWM·L", "PWM·H"], false);
        match role {
            Role::Channel(n, channel) => self.timers[n].output(channel, is_guarded(n)).map(pwm),
            Role::Opposite(n, channel) => self.timers[n].opposite(channel).map(pwm),
            Role::Tx(n) => self.serial[n]
                .is_sending_on()
                .then(|| (self.serial[n].uart.line(), ["TX·L", "TX·H"], false)),
            Role::Clock(n) => {
                let s = &self.spi[n];
                let rests_high = s.control[0] & 2 != 0;
                s.is_on()
                    .then(|| (s.engine.clock() != rests_high, ["SCK·L", "SCK·H"], false))
            }
            Role::ToDevice(n) => {
                let s = &self.spi[n];
                (s.is_on() && s.control[0] >> 14 & 3 != 2)
                    .then(|| (s.engine.data(), ["MOSI·L", "MOSI·H"], false))
            }
            Role::Select(n) => {
                let s = &self.spi[n];
                let by_itself = s.control[1] & 4 != 0 && s.control[0] & 1 << 9 == 0;
                (by_itself && s.is_on()).then_some((false, ["NSS·L", "NSS·H"], false))
            }
            Role::Scl(n) => {
                let b = &self.bus[n];
                b.on()
                    .then_some((!b.engine.clock_low, ["SCL·L", "SCL·Z"], true))
            }
            Role::Sda(n) => {
                let b = &self.bus[n];
                b.on()
                    .then_some((!b.engine.data_low, ["SDA·L", "SDA·Z"], true))
            }
            Role::Rx(_) | Role::FromDevice(_) => None,
        }
    }

    pub fn drive(&self, port: usize, bit: u32, wires: &Wires) -> McuPinDrive {
        let pin = |high: bool, ohms: f64, mode_tag| McuPinDrive {
            voltage_v: if high { wires.vdd } else { wires.gnd },
            conductance_s: 1.0 / ohms,
            mode_tag,
        };
        let p = &self.ports[port];
        let pull = |up: Option<bool>, tags: [&'static str; 3]| match up {
            Some(true) => pin(true, 40e3, tags[0]),
            Some(false) => pin(false, 40e3, tags[1]),
            None => pin(false, 10e6, tags[2]),
        };
        // An STM32F4 can also pull a pin that it drives.
        let also = match field(p.pull, bit) {
            1 if self.f4 => Some(true),
            2 if self.f4 => Some(false),
            _ => None,
        };
        let (high, tags, only_low) = match self.mode(port, bit) {
            Mode::Analog => return pin(false, 10e6, "AIN"),
            Mode::Input(up) => return pull(up, ["IN·PU", "IN·PD", "IN·Z"]),
            Mode::Debugger => {
                let up = (bit != 3).then_some(true);
                return pull(up, ["JTAG"; 3]);
            }
            Mode::Output(only_low) => (p.out >> bit & 1 != 0, ["OUT·L", "OUT·H"], only_low),
            Mode::Special(open) => {
                let Some((high, tags, only_low)) =
                    self.roles(port, bit).find_map(|role| self.level_of(role))
                else {
                    // Given to a part of the chip that is off or that is not simulated.
                    return pull(also, ["AF·PU", "AF·PD", "AF·Z"]);
                };
                (high, tags, only_low || open)
            }
        };
        if high && only_low {
            let tag = if tags[1] == "OUT·H" {
                "OUT·Z"
            } else {
                tags[1]
            };
            return pull(also, [tag; 3]);
        }
        pin(high, 30.0, tags[usize::from(high)])
    }

    /// Sort the pins of a port by how they are set.
    fn sort_pins(&mut self, port: usize) {
        let mut kinds = [0; 3];
        for bit in 0..16 {
            let kind = match self.mode(port, bit) {
                Mode::Analog => 0,
                Mode::Output(false) => 1,
                Mode::Input(_) if !self.f4 => {
                    let setting = self.ports[port].function[(bit / 8) as usize] >> (4 * (bit % 8));
                    if setting & 0xF == 8 {
                        2
                    } else {
                        continue;
                    }
                }
                Mode::Input(Some(true)) => 2,
                _ => continue,
            };
            kinds[kind] |= 1 << bit;
        }
        self.kinds[port] = kinds;
    }

    /// Bring the levels programs read up to date, after the circuit or an output changed.
    pub fn read_pins(&mut self, wires: &Wires) {
        self.known = wires.known;
        for port in 0..PORTS {
            let [analog, driven, pulled] = self.kinds[port];
            let (out, known) = (self.ports[port].out, wires.known[port]);
            let up = if self.f4 { pulled } else { pulled & out };
            let now = wires.high[port] & known & !analog & !driven | out & driven | up & !known;
            let changed = now ^ self.inputs[port];
            if changed == 0 {
                continue;
            }
            self.inputs[port] = now;
            let edges = changed & now & self.lines[2] | changed & !now & self.lines[3];
            for bit in (0..16).filter(|bit| changed >> bit & 1 != 0) {
                let line = self.line_ports[bit as usize / 4] >> (4 * (bit % 4)) & 0xF;
                if edges >> bit & 1 != 0 && line == port as u32 {
                    self.lines[4] |= 1 << bit;
                }
                let high = now >> bit & 1 != 0;
                // At most three timers share a pin.
                let mut inputs = [None; 3];
                let roles = self.roles(port, bit).filter_map(|role| match role {
                    Role::Channel(timer, channel) => Some((timer, channel)),
                    _ => None,
                });
                for (input, role) in inputs.iter_mut().zip(roles) {
                    *input = Some(role);
                }
                for (timer, channel) in inputs.into_iter().flatten() {
                    self.timers[timer].edge(channel, high);
                }
            }
        }
    }

    // ---- Time ----

    pub fn is_fast(&self) -> bool {
        self.spi.iter().any(|s| s.engine.is_busy())
    }

    /// For so many cycles nothing happens but that time passes.
    pub fn quiet_for(&self) -> u32 {
        let mut soon = 1 << 24;
        for timer in &self.timers {
            soon = soon.min(timer.quiet_for());
        }
        for (n, s) in self.serial.iter().enumerate() {
            if s.is_listening() || s.uart.is_sending() {
                let wire = self.wire_to(n);
                soon = soon.min(s.uart.quiet_for(&self.typed, s.is_listening(), wire));
                if s.idle_left > 0 {
                    soon = soon.min(s.idle_left);
                }
            }
        }
        for b in &self.bus {
            if b.engine.is_busy() {
                soon = soon.min(b.engine.left());
            }
        }
        for c in &self.converters {
            if c.left > 0 {
                soon = soon.min(c.left);
            }
        }
        for unit in 0..2 {
            for stream in &self.streams[unit] {
                if stream.control & 1 != 0 && self.setting(stream.control).copies {
                    soon = soon.min(4);
                }
            }
        }
        soon.max(1)
    }

    pub fn tick(&mut self, cycles: u32, wires: &Wires) {
        for n in 0..self.timers.len() {
            let timer = &mut self.timers[n];
            if timer.runs() {
                timer.tick(cycles);
            }
            if timer.happened != 0 && timer.enable & 0x1F00 == 0 {
                self.tell_converters(n);
                self.timers[n].happened = 0;
            }
        }
        for n in 0..self.serial.len() {
            let listening = self.serial[n].is_listening();
            if !listening && !self.serial[n].uart.is_sending() {
                continue;
            }
            let wire = self.wire_to(n);
            let port = &mut self.serial[n];
            if port.uart.is_quiet(&self.typed, wire) {
                if port.idle_left > 0 {
                    port.idle_left = port.idle_left.saturating_sub(cycles);
                    port.idle |= port.idle_left == 0;
                }
                continue;
            }
            let sending = port.uart.is_sending();
            let bit = port.bit();
            let had = port.uart.has_received();
            port.uart
                .tick(cycles, bit, listening, &mut self.typed, wire);
            port.complete |= sending && !port.uart.is_sending();
            if port.uart.has_received() && !had {
                port.idle_left = 10 * bit;
            }
        }
        for n in 0..self.converters.len() {
            let c = &mut self.converters[n];
            if c.left > cycles {
                c.left -= cycles;
            } else if c.left > 0 {
                c.left = 0;
                self.finish_conversion(n, wires);
            }
        }
        for n in 0..self.spi.len() {
            if !self.spi[n].engine.is_busy() {
                continue;
            }
            let both_ways = self.spi[n].control[0] & 1 << 15 != 0;
            let role = if both_ways {
                Role::ToDevice(n)
            } else {
                Role::FromDevice(n)
            };
            let input = self.level_for(role).unwrap_or(true);
            let s = &mut self.spi[n];
            if let Some(word) = s.engine.tick_word(cycles, input) {
                let word = s.in_order(word);
                // Only sending on a single wire hears nothing.
                if s.control[0] >> 14 & 3 != 3 {
                    s.lost |= s.received.is_some();
                    s.received.get_or_insert(word);
                }
                s.go_on();
            }
        }
        for n in 0..self.bus.len() {
            if self.bus[n].engine.is_busy() {
                let wire = self.level_for(Role::Sda(n)).unwrap_or(true);
                if self.bus[n].control[1] & 3 << 11 == 3 << 11 {
                    self.bus[n].is_last = self.left_to_receive(n) == Some(1);
                }
                self.bus[n].tick(cycles, wire);
            }
        }
    }

    /// The interrupts that are asked for, by their number.
    pub fn interrupts(&self) -> u128 {
        let mut asked = 0_u128;
        let mut ask = |yes: bool, irq: u8| asked |= u128::from(yes) << irq;
        for (timer, place) in self.timers.iter().zip(self.timer_places()) {
            let now = timer.status & timer.enable;
            ask(now & 1 != 0, place.irq);
            ask(now & 0x1E != 0, place.channel_irq);
        }
        for (port, irq) in self.serial.iter().zip(SERIAL_IRQ) {
            ask(port.asks(), irq);
        }
        for (port, irq) in self.spi.iter().zip(SPI_IRQ) {
            ask(port.asks(), irq);
        }
        for (bus, irq) in self.bus.iter().zip(I2C_IRQ) {
            ask(bus.asks(), irq);
            ask(bus.fails(), irq + 1);
        }
        for c in &self.converters {
            ask(c.status & 2 != 0 && c.control[0] & 1 << 5 != 0, 18);
        }
        for unit in 0..2 {
            for n in 0..8 {
                let told = self.told[unit][n];
                if told == 0 {
                    continue;
                }
                let on = self.streams[unit][n].control;
                let (wants, irq) = if self.f4 {
                    let irq = [
                        [11, 12, 13, 14, 15, 16, 17, 47],
                        [56, 57, 58, 59, 60, 68, 69, 70],
                    ];
                    (on << 1 & 0x38, irq[unit][n])
                } else {
                    let irq = [
                        [11, 12, 13, 14, 15, 16, 17, 17],
                        [56, 57, 58, 59, 59, 59, 59, 59],
                    ];
                    (on & 0xE, irq[unit][n])
                };
                ask(told & wants != 0, irq);
            }
        }
        let lines = self.lines[0] & self.lines[4];
        for n in 0..5 {
            ask(lines >> n & 1 != 0, 6 + n);
        }
        ask(lines & 0x3E0 != 0, 23);
        ask(lines & 0xFC00 != 0, 40);
        asked
    }

    const fn timer_places(&self) -> &'static [Place; 14] {
        if self.f4 {
            &F4_TIMERS
        } else {
            &F1_TIMERS
        }
    }

    // ---- Converters ----

    /// Clocks of the processor to one of the bus with these parts: the slow one, or the fast one.
    fn bus_divider(&self, fast: bool) -> u32 {
        let config = self.rcc[if self.f4 { 2 } else { 1 }];
        let from = match (self.f4, fast) {
            (true, false) => 10,
            (true, true) => 13,
            (false, false) => 8,
            (false, true) => 11,
        };
        match config >> from & 7 {
            0..=3 => 1,
            code => 1 << (code - 3),
        }
    }

    fn divide_clocks(&mut self) {
        let dividers = [self.bus_divider(false), self.bus_divider(true)];
        let of = |base: u32| dividers[usize::from(base >= APB1_END)];
        let places = self.timer_places();
        for (timer, place) in self.timers.iter_mut().zip(places) {
            // Behind a slower bus they run twice as fast as it.
            timer.divider = (of(place.base) / 2).max(1);
        }
        let bases = if self.f4 { F4_PORTS } else { F1_PORTS };
        for (port, base) in self.serial.iter_mut().zip(bases) {
            port.scale = of(base);
        }
        for (port, base) in self.spi.iter_mut().zip(SPI) {
            port.scale = of(base);
        }
        for bus in &mut self.bus {
            bus.scale = dividers[0];
        }
    }

    fn conversion_cycles(&self, n: usize) -> u32 {
        let c = &self.converters[n];
        let channel = c.channel();
        let code = if channel > 9 {
            c.sampling[0] >> (3 * (channel - 10).min(9))
        } else {
            c.sampling[1] >> (3 * channel)
        } & 7;
        let (clocks, divider) = if self.f4 {
            let bits = 12 - 2 * (c.control[0] >> 24 & 3);
            let sampling = [3, 15, 28, 56, 84, 112, 144, 480][code as usize];
            let common = self.kept.get(&0x4001_2304).copied().unwrap_or(0);
            (sampling + bits, 2 * (common >> 16 & 3) + 2)
        } else {
            let sampling = [1, 7, 13, 28, 41, 55, 71, 239][code as usize];
            (sampling + 13, 2 * (self.rcc[1] >> 14 & 3) + 2)
        };
        clocks * divider * self.bus_divider(true)
    }

    fn start_conversion(&mut self, n: usize) {
        if self.converters[n].control[1] & 1 == 0 {
            return;
        }
        self.converters[n].status |= 1 << 4;
        self.converters[n].left = self.conversion_cycles(n);
    }

    fn finish_conversion(&mut self, n: usize, wires: &Wires) {
        let channel = self.converters[n].channel();
        let pin = |port: usize, bit: u32| wires.volts[port][bit as usize] - wires.gnd;
        let supply = (wires.vdd - wires.gnd).max(0.1);
        let volts = match channel {
            0..=7 => pin(0, channel),
            8 | 9 => pin(1, channel - 8),
            10..=15 => pin(2, channel - 10),
            // The temperature sensor at 25 °C, and the reference inside.
            16 | 18 if self.f4 => 0.76,
            16 => 1.43,
            17 if self.f4 => 1.21,
            17 => 1.20,
            _ => 0.0,
        };
        let reference = wires
            .reference
            .map_or(supply, |v| (v - wires.gnd).clamp(0.1, supply));
        let code = adc_code(volts / reference, 12);
        self.adc_last = code;
        let f4 = self.f4;
        let c = &mut self.converters[n];
        c.data = u32::from(code);
        if f4 {
            c.data >>= 2 * (c.control[0] >> 24 & 3);
        }
        if c.control[1] & 1 << 11 != 0 {
            c.data <<= 4;
        }
        c.asks = true;
        let is_over = c.at >= c.last();
        if is_over || f4 && c.control[1] & 1 << 10 != 0 {
            c.status |= 2;
        }
        c.at = if is_over { 0 } else { c.at + 1 };
        let in_parts = c.control[0] & 1 << 11 != 0;
        if !is_over && !in_parts || is_over && c.control[1] & 2 != 0 {
            self.converters[n].left = self.conversion_cycles(n);
        }
    }

    /// Timers can start converters.
    fn tell_converters(&mut self, timer: usize) {
        /// Timers, and their channels or 0 for what they tell all.
        const BY_F1: [[(usize, u32); 7]; 2] = [
            [(0, 1), (0, 2), (0, 3), (1, 2), (2, 0), (3, 4), (99, 0)],
            [(2, 1), (1, 3), (0, 3), (7, 1), (7, 0), (4, 1), (4, 3)],
        ];
        const BY_F4: [(usize, u32); 15] = [
            (0, 1),
            (0, 2),
            (0, 3),
            (1, 2),
            (1, 3),
            (1, 4),
            (1, 0),
            (2, 1),
            (2, 0),
            (3, 4),
            (4, 1),
            (4, 2),
            (4, 3),
            (7, 1),
            (7, 0),
        ];
        let happened = self.timers[timer].happened;
        for n in 0..self.converters.len() {
            let control = self.converters[n].control[1];
            let by = if self.f4 {
                BY_F4
                    .get((control >> 24 & 0xF) as usize)
                    .filter(|_| control >> 28 & 3 != 0)
            } else {
                BY_F1[usize::from(n == 2)]
                    .get((control >> 17 & 7) as usize)
                    .filter(|_| control & 1 << 20 != 0)
            };
            let Some((_, what)) = by.filter(|by| by.0 == timer) else {
                continue;
            };
            let now = if *what == 0 {
                self.timers[timer].trigger(happened)
            } else {
                happened >> what & 1 != 0
            };
            if now && self.converters[n].left == 0 {
                self.start_conversion(n);
            }
        }
    }

    // ---- DMA ----

    fn setting(&self, control: u32) -> Setting {
        let c = control;
        let has = |bit: u32| c >> bit & 1 != 0;
        if self.f4 {
            Setting {
                from_memory: has(6),
                copies: has(7),
                ring: has(8),
                device_moves: has(9),
                memory_moves: has(10),
                device_width: 1 << (c >> 11 & 3),
                memory_width: 1 << (c >> 13 & 3),
            }
        } else {
            Setting {
                from_memory: has(4),
                copies: has(14),
                ring: has(5),
                device_moves: has(6),
                memory_moves: has(7),
                device_width: 1 << (c >> 8 & 3),
                memory_width: 1 << (c >> 10 & 3),
            }
        }
    }

    fn is_asked(&self, ask: Ask) -> bool {
        match ask {
            Ask::Converted(n) => {
                self.converters[n].asks && self.converters[n].control[1] & 1 << 8 != 0
            }
            Ask::Send(n) => {
                let s = &self.serial[n];
                s.control[2] & 1 << 7 != 0 && s.is_sending_on() && s.uart.has_room()
            }
            Ask::Received(n) => {
                let s = &self.serial[n];
                s.control[2] & 1 << 6 != 0 && s.uart.has_received()
            }
            Ask::SpiSend(n) => {
                let s = &self.spi[n];
                s.control[1] & 2 != 0 && s.is_on() && s.waiting.is_none()
            }
            Ask::SpiReceived(n) => {
                self.spi[n].control[1] & 1 != 0 && self.spi[n].received.is_some()
            }
            Ask::I2cSend(n) => {
                let b = &self.bus[n];
                b.control[1] & 1 << 11 != 0 && b.status & WANTS_BYTE != 0
            }
            Ask::I2cReceived(n) => {
                let b = &self.bus[n];
                b.control[1] & 1 << 11 != 0 && b.status & HAS_BYTE != 0
            }
            Ask::Timer(n, what) => {
                let t = &self.timers[n];
                t.happened >> what & 1 != 0 && t.enable >> (8 + what) & 1 != 0
            }
        }
    }

    /// Everyone who may ask a stream for a transfer.
    fn asks_of(&self, unit: usize, n: usize) -> impl Iterator<Item = Ask> {
        let channel = self.streams[unit][n].control >> 25 & 7;
        let (f1, f4): (&[_], &[_]) = if self.f4 {
            (&[], F4_ASKS)
        } else {
            (F1_ASKS, &[])
        };
        let f1 = f1.iter().filter(move |a| (a.0, a.1) == (unit, n));
        let f4 = f4
            .iter()
            .filter(move |a| (a.0, a.1, a.2) == (unit, n, channel));
        f1.map(|a| a.2).chain(f4.map(|a| a.3))
    }

    /// Bytes a stream will still take from an I²C bus.
    fn left_to_receive(&self, bus: usize) -> Option<u32> {
        (0..8)
            .filter(|n| self.streams[0][*n].control & 1 != 0)
            .find(|n| self.asks_of(0, *n).any(|a| a == Ask::I2cReceived(bus)))
            .map(|n| self.streams[0][n].count)
    }

    /// A transfer that is due, already counted as done.
    pub fn next_move(&mut self) -> Option<Move> {
        let mut found = None;
        'all: for unit in 0..2 {
            for n in 0..8 {
                let stream = &self.streams[unit][n];
                if stream.control & 1 == 0 || stream.count == 0 {
                    continue;
                }
                if self.setting(stream.control).copies {
                    found = Some((unit, n));
                } else if let Some(ask) = self.asks_of(unit, n).find(|a| self.is_asked(*a)) {
                    match ask {
                        Ask::Timer(timer, what) => {
                            self.tell_converters(timer);
                            self.timers[timer].happened &= !(1 << what);
                        }
                        Ask::Converted(converter) => self.converters[converter].asks = false,
                        _ => {}
                    }
                    found = Some((unit, n));
                    break 'all;
                }
            }
        }
        let Some((unit, n)) = found else {
            // What nobody transferred is over.
            for n in 0..self.timers.len() {
                if self.timers[n].happened != 0 {
                    self.tell_converters(n);
                    self.timers[n].happened = 0;
                }
            }
            return None;
        };
        let set = self.setting(self.streams[unit][n].control);
        let f4 = self.f4;
        let stream = &mut self.streams[unit][n];
        let (done, half) = if f4 {
            (1 << 5, 1 << 4)
        } else {
            (1 << 1, 1 << 2)
        };
        let memory_width = if f4 && stream.fifo & 4 == 0 && !set.copies {
            set.device_width
        } else {
            set.memory_width
        };
        let steps = |moves: bool, width: u32| if moves { stream.done * width } else { 0 };
        let second = f4 && stream.control & 1 << 19 != 0;
        let device = stream
            .device
            .wrapping_add(steps(set.device_moves, set.device_width));
        let memory =
            stream.memory[usize::from(second)].wrapping_add(steps(set.memory_moves, memory_width));
        let next = if set.from_memory && !(f4 && set.copies) {
            Move {
                from: memory,
                width: memory_width,
                to: device,
                to_width: set.device_width,
            }
        } else {
            Move {
                from: device,
                width: set.device_width,
                to: memory,
                to_width: memory_width,
            }
        };
        stream.done += 1;
        stream.count -= 1;
        let told = &mut self.told[unit][n];
        if stream.count == stream.whole / 2 {
            *told |= half;
        }
        if stream.count == 0 {
            *told |= done;
            let two = f4 && stream.control & 1 << 18 != 0;
            if two {
                stream.control ^= 1 << 19;
            }
            if set.ring || two {
                stream.count = stream.whole;
                stream.done = 0;
            } else if f4 {
                stream.control &= !1;
            }
        }
        Some(next)
    }

    fn read_dma(&self, unit: usize, offset: u32) -> u32 {
        if self.f4 {
            if offset < 8 {
                let four = &self.told[unit][(offset / 4 * 4) as usize..][..4];
                return four[0] | four[1] << 6 | four[2] << 16 | four[3] << 22;
            }
            let Some(at) = offset.checked_sub(0x10) else {
                return 0;
            };
            let Some(s) = self.streams[unit].get((at / 0x18) as usize) else {
                return 0;
            };
            return match at % 0x18 {
                0x00 => s.control,
                0x04 => s.count,
                0x08 => s.device,
                0x0C => s.memory[0],
                0x10 => s.memory[1],
                _ => s.fifo,
            };
        }
        if offset == 0 {
            // The first bit says that one of the others is set.
            let all = self.told[unit].iter().enumerate();
            return all.fold(0, |v, (n, t)| {
                v | (t | u32::from(*t != 0)) << (4 * (n as u32 & 7))
            });
        }
        let Some(at) = offset.checked_sub(8) else {
            return 0;
        };
        let Some(s) = self.streams[unit].get((at / 20) as usize) else {
            return 0;
        };
        match at % 20 {
            0 => s.control,
            4 => s.count,
            8 => s.device,
            12 => s.memory[0],
            _ => 0,
        }
    }

    fn write_dma(&mut self, unit: usize, offset: u32, val: u32) {
        let (at, size) = if self.f4 {
            if offset < 0x10 {
                if offset >= 8 {
                    let from = (offset / 4 - 2) as usize * 4;
                    for (k, shift) in [0, 6, 16, 22].into_iter().enumerate() {
                        self.told[unit][from + k] &= !(val >> shift & 0x3F);
                    }
                }
                return;
            }
            (offset - 0x10, 0x18)
        } else {
            if offset < 8 {
                for n in (0..7).filter(|_| offset == 4) {
                    let clear = val >> (4 * n) & 0xF;
                    let clear = if clear & 1 != 0 { 0xF } else { clear };
                    self.told[unit][n] &= !clear;
                }
                return;
            }
            (offset - 8, 20)
        };
        let Some(s) = self.streams[unit].get_mut((at / size) as usize) else {
            return;
        };
        match at % size {
            0 => {
                if val & 1 != 0 && s.control & 1 == 0 {
                    s.whole = s.count;
                    s.done = 0;
                }
                s.control = val;
            }
            4 => s.count = val & 0xFFFF,
            8 => s.device = val,
            12 => s.memory[0] = val,
            16 => s.memory[1] = val,
            _ => s.fifo = val,
        }
    }

    // ---- Registers ----

    /// The switch for the clock of the part at an address: a register of the clock control and its
    /// bits. They are in the order of the addresses.
    const fn clock_switch(&self, addr: u32) -> Option<(usize, u32)> {
        let n = addr >> 10 & 0x3F;
        match (self.f4, addr >> 16) {
            // The date clock and one watchdog have their own.
            (_, 0x4000) if n == 10 || n == 12 || n > 31 => None,
            (false, 0x4000) => Some((0x1C / 4, 1 << n)),
            (true, 0x4000) => Some((0x40 / 4, 1 << n)),
            (false, 0x4001) if n != 1 && n < 22 => Some((0x18 / 4, 1 << n)),
            // Three converters are in one place.
            (true, 0x4001) if n == 8 => Some((0x44 / 4, 7 << 8)),
            (true, 0x4001) if n != 15 && n < 22 => Some((0x44 / 4, 1 << n)),
            (false, 0x4002) if n < 2 => Some((0x14 / 4, 1 << n)),
            (true, 0x4002) => match n {
                0..=8 => Some((0x30 / 4, 1 << n)),
                0x18 | 0x19 => Some((0x30 / 4, 1 << (n - 3))),
                _ => None,
            },
            _ => None,
        }
    }

    fn has_clock(&self, addr: u32) -> bool {
        self.clock_switch(addr)
            .map_or(true, |(register, bits)| self.rcc[register] & bits != 0)
    }

    fn timer_at(&self, addr: u32) -> Option<usize> {
        let page = addr & !0x3FF;
        self.timer_places().iter().position(|t| t.base == page)
    }

    fn serial_at(&self, addr: u32) -> Option<usize> {
        let bases = if self.f4 { F4_PORTS } else { F1_PORTS };
        bases.iter().position(|b| *b == addr & !0x3FF)
    }

    fn port_at(&self, addr: u32) -> Option<usize> {
        let (base, count) = if self.f4 {
            (0x4002_0000, PORTS)
        } else {
            (0x4001_0800, 7)
        };
        let n = addr.checked_sub(base)? as usize / 0x400;
        (n < count).then_some(n)
    }

    fn dma_at(&self, addr: u32) -> Option<usize> {
        let base = if self.f4 { 0x4002_6000 } else { 0x4002_0000 };
        let n = addr.checked_sub(base)? as usize / 0x400;
        (n < 2).then_some(n)
    }

    fn converter_at(&self, addr: u32) -> Option<(usize, u32)> {
        if self.f4 {
            let at = addr.checked_sub(0x4001_2000)?;
            return (at < 0x300).then_some((at as usize / 0x100, at % 0x100));
        }
        let n = [0x4001_2400, 0x4001_2800, 0x4001_3C00]
            .iter()
            .position(|b| *b == addr & !0x3FF)?;
        Some((n, addr & 0x3FF))
    }

    const fn rcc_base(&self) -> u32 {
        if self.f4 {
            F4_RCC
        } else {
            F1_RCC
        }
    }

    /// Whether a shorter write leaves the rest of this register as it was.
    pub fn is_setting(&self, addr: u32) -> bool {
        let offset = addr & 0x3FF;
        self.port_at(addr).is_some() && self.is_setting_at(offset)
    }

    const fn is_setting_at(&self, offset: u32) -> bool {
        if self.f4 {
            matches!(offset, 0x00..=0x0C | 0x14 | 0x20 | 0x24)
        } else {
            matches!(offset, 0x00 | 0x04 | 0x0C)
        }
    }

    pub fn read(&mut self, addr: u32) -> u32 {
        if !self.has_clock(addr) {
            return 0;
        }
        let offset = addr & 0x3FF;
        if let Some(n) = self.port_at(addr) {
            let p = &self.ports[n];
            return match (self.f4, offset) {
                (true, 0x00) => p.mode,
                (true, 0x04) => p.open_drain,
                (true, 0x08) => p.speed,
                (true, 0x0C) => p.pull,
                (true, 0x10) | (false, 0x08) => self.inputs[n],
                (true, 0x14) | (false, 0x0C) => p.out,
                (true, 0x20) | (false, 0x00) => p.function[0],
                (true, 0x24) | (false, 0x04) => p.function[1],
                _ => 0,
            };
        }
        if let Some(n) = self.timer_at(addr) {
            return self.timers[n].read(offset);
        }
        if let Some(n) = self.serial_at(addr) {
            let s = &mut self.serial[n];
            return match offset {
                0x00 => s.status(),
                0x04 => {
                    s.idle = false;
                    s.last = s.uart.take().unwrap_or(s.last);
                    u32::from(s.last)
                }
                0x08 => s.divider,
                0x0C..=0x14 => s.control[(offset / 4 - 3) as usize],
                _ => 0,
            };
        }
        if let Some(n) = SPI.iter().position(|b| *b == addr & !0x3FF) {
            let s = &mut self.spi[n];
            return match offset {
                0x00 | 0x04 => s.control[(offset / 4) as usize],
                0x08 => {
                    let now = s.status();
                    // Read after the data, this clears it. Few programs look at it at all.
                    s.lost &= s.received.is_some();
                    now
                }
                0x0C => {
                    s.last = s.received.take().unwrap_or(s.last);
                    u32::from(s.last)
                }
                _ => 0,
            };
        }
        if let Some(n) = self.bus_at(addr) {
            let b = &mut self.bus[n];
            return match offset {
                0x00 | 0x04 => b.control[(offset / 4) as usize],
                0x08 | 0x0C => b.other[(offset / 4 - 2) as usize],
                0x10 => {
                    let byte = b.take_data();
                    b.go_on();
                    u32::from(byte)
                }
                0x14 => {
                    b.saw_address = b.status & ADDRESSED != 0;
                    b.status
                }
                0x18 => {
                    let now = b.status_2();
                    b.noted();
                    b.go_on();
                    now
                }
                0x1C => b.clock,
                0x20 => b.rise,
                _ => 0,
            };
        }
        if let Some((n, offset)) = self.converter_at(addr) {
            let c = &mut self.converters[n];
            return match offset {
                0x00 => c.status,
                0x04 | 0x08 => c.control[(offset / 4 - 1) as usize],
                0x0C | 0x10 => c.sampling[(offset / 4 - 3) as usize],
                0x2C..=0x34 => c.order[(offset / 4 - 11) as usize],
                0x4C => {
                    c.status &= !2;
                    c.data
                }
                _ => 0,
            };
        }
        if let Some(unit) = self.dma_at(addr) {
            return self.read_dma(unit, offset);
        }
        self.read_rest(addr)
    }

    fn bus_at(&self, addr: u32) -> Option<usize> {
        let n = I2C.iter().position(|b| *b == addr & !0x3FF)?;
        // The place of the third one is the USB of an STM32F1.
        (self.f4 || n < 2).then_some(n)
    }

    fn read_rest(&mut self, addr: u32) -> u32 {
        let offset = addr & 0x3FF;
        let kept = |a: u32| self.kept.get(&a).copied().unwrap_or(0);
        let page = addr & !0x3FF;
        if page == self.rcc_base() {
            let val = self.rcc.get(offset as usize / 4).copied().unwrap_or(0);
            // Clocks are ready as soon as they are switched on, and in use when they are chosen.
            return match (self.f4, offset) {
                (_, 0x00) => val & !0x2A02_0002 | (val & 0x1501_0001) << 1,
                (false, 0x04) | (true, 0x08) => val & !0xC | (val & 3) << 2,
                (false, 0x20 | 0x24) | (true, 0x70 | 0x74) => val & !2 | (val & 1) << 1,
                _ => val,
            };
        }
        if page == self.lines_base() {
            return match offset & 0x3FF {
                0x00..=0x0C => self.lines[(offset / 4) as usize],
                0x14 => self.lines[4],
                _ => 0,
            };
        }
        if let Some(n) = self.line_port_at(addr) {
            return self.line_ports[n];
        }
        match (self.f4, addr) {
            (false, _) if addr == AFIO + 4 => self.remap & 0x00FF_FFFF,
            // Its voltage is always the one that was asked for.
            (true, 0x4000_7004) => kept(addr) | 1 << 14 | 3 << 16,
            // The flash is locked.
            (true, 0x4002_3C10) => 1 << 31,
            (false, 0x4002_2010) => 1 << 7,
            (_, 0x4002_3000) => self.checksum,
            (true, 0x5006_0804) => 1,
            (true, 0x5006_0808) => {
                for (by, left) in [(13, true), (17, false), (5, true)] {
                    let r = self.random;
                    self.random ^= if left { r << by } else { r >> by };
                }
                self.random
            }
            _ => kept(addr),
        }
    }

    const fn lines_base(&self) -> u32 {
        if self.f4 {
            0x4001_3C00
        } else {
            0x4001_0400
        }
    }

    fn line_port_at(&self, addr: u32) -> Option<usize> {
        let base = if self.f4 { 0x4001_3808 } else { AFIO + 8 };
        let n = addr.checked_sub(base)? as usize / 4;
        (n < 4).then_some(n)
    }

    pub fn write(&mut self, addr: u32, val: u32) {
        if !self.has_clock(addr) {
            if val != 0 {
                if let Some(name) = self.name_of(addr) {
                    self.mistakes.insert(format!(
                        "it sets up {name} without its clock, so nothing of that arrives: switch \
                         the clock on first (RCC)"
                    ));
                }
            }
            return;
        }
        let offset = addr & 0x3FF;
        if let Some(n) = self.port_at(addr) {
            self.write_port(n, offset, val);
            return;
        }
        if let Some(n) = self.timer_at(addr) {
            self.timers[n].write(offset, val);
            if self.timers[n].follows_another() {
                self.missing.insert("Timers that drive other timers");
            }
            if offset == 0x4C {
                self.missing.insert("DMA bursts of a timer");
            }
            return;
        }
        if let Some(n) = self.serial_at(addr) {
            self.write_serial(n, offset, val);
            return;
        }
        if let Some(n) = SPI.iter().position(|b| *b == addr & !0x3FF) {
            let s = &mut self.spi[n];
            match offset {
                0x00 | 0x04 => s.control[(offset / 4) as usize] = val,
                0x0C => s.waiting = Some(val as u16),
                0x1C if val & 1 << 11 != 0 => {
                    self.missing.insert("Sound over I2S");
                }
                _ => {}
            }
            let s = &mut self.spi[n];
            s.go_on();
            if s.control[0] & 0x44 == 0x40 {
                self.missing.insert("SPI as the side that is controlled");
            }
            return;
        }
        if let Some(n) = self.bus_at(addr) {
            self.write_bus(n, offset, val);
            return;
        }
        if let Some((n, offset)) = self.converter_at(addr) {
            self.write_converter(n, offset, val);
            return;
        }
        if let Some(unit) = self.dma_at(addr) {
            self.write_dma(unit, offset, val);
            return;
        }
        self.write_rest(addr, val);
    }

    fn write_port(&mut self, n: usize, offset: u32, val: u32) {
        let p = &mut self.ports[n];
        match (self.f4, offset) {
            (true, 0x00) => p.mode = val,
            (true, 0x04) => p.open_drain = val & 0xFFFF,
            (true, 0x08) => p.speed = val,
            (true, 0x0C) => p.pull = val,
            (true, 0x14) | (false, 0x0C) => p.out = val & 0xFFFF,
            // To set wins over to clear.
            (true, 0x18) | (false, 0x10) => p.out = p.out & !(val >> 16) | val & 0xFFFF,
            (false, 0x14) => p.out &= !(val & 0xFFFF),
            (true, 0x20 | 0x24) => p.function[(offset / 4 - 8) as usize] = val,
            (false, 0x00 | 0x04) => {
                let half = (offset / 4) as usize;
                p.function[half] = val;
            }
            _ => {}
        }
        if self.is_setting_at(offset) {
            self.sort_pins(n);
        }
    }

    fn write_serial(&mut self, n: usize, offset: u32, val: u32) {
        let s = &mut self.serial[n];
        match offset {
            0x00 => {
                s.complete &= val & 1 << 6 != 0;
                if val & 1 << 5 == 0 {
                    s.uart.take();
                }
            }
            0x04 if s.is_sending_on() => {
                let bit = s.bit();
                s.uart.send(val as u8, bit);
                s.complete = false;
                s.log.push(val as u8);
            }
            0x08 => s.divider = val & 0xFFFF,
            0x0C..=0x14 => s.control[(offset / 4 - 3) as usize] = val,
            _ => {}
        }
        if s.has(1 << 13 | 1 << 10) {
            self.missing.insert("Parity of a serial port");
        }
    }

    fn write_bus(&mut self, n: usize, offset: u32, val: u32) {
        let b = &mut self.bus[n];
        match offset {
            0x00 if val & 1 << 15 != 0 || val & 1 == 0 => {
                // Switched off or reset: the settings stay in the first case.
                let mut new = Bus {
                    scale: b.scale,
                    ..Bus::default()
                };
                if val & 1 << 15 == 0 {
                    new.control[1] = b.control[1];
                    new.other = b.other;
                    new.clock = b.clock;
                    new.rise = b.rise;
                }
                new.control[0] = val & !(3 << 8);
                *b = new;
            }
            0x00 => {
                // A start or stop that is under way can't be taken back.
                b.control[0] = val | b.control[0] & 3 << 8;
            }
            0x04 => b.control[1] = val,
            0x08 | 0x0C => {
                b.other[(offset / 4 - 2) as usize] = val;
                if offset == 0x08 && val & 0xFE != 0 && b.control[0] & 1 << 10 != 0 {
                    self.missing.insert("I2C as the side that is called");
                }
            }
            0x10 => b.write_data(val as u8),
            0x14 => b.status &= val | 0xFF,
            0x1C => b.clock = val,
            0x20 => b.rise = val,
            _ => {}
        }
        self.bus[n].go_on();
    }

    fn write_converter(&mut self, n: usize, offset: u32, val: u32) {
        let f4 = self.f4;
        let c = &mut self.converters[n];
        match offset {
            0x00 => c.status &= val,
            0x04 => {
                c.control[0] = val;
                if val & 3 << 22 != 0 {
                    self.missing.insert("Analog watchdog");
                }
            }
            0x08 => {
                let was = c.control[1];
                let start = 1 << if f4 { 30 } else { 22 };
                // Calibration takes no time, and what starts something is cleared at once.
                let once = if f4 { 0 } else { 0xC };
                c.control[1] = val & !(start | once);
                if val & 1 == 0 {
                    c.left = 0;
                    c.at = 0;
                    return;
                }
                let by_program = f4 || val >> 17 & 7 == 7 && val & 1 << 20 != 0;
                // Switching an STM32F1's on when it is on already starts it too.
                let again = !f4 && was & 1 != 0 && (was ^ c.control[1]) & !0xE == 0;
                if val & start != 0 && by_program || again && val & (start | once) == 0 {
                    c.at = 0;
                    self.start_conversion(n);
                }
                let injected = if f4 { 1 << 22 | 3 << 20 } else { 1 << 21 };
                if val & injected != 0 {
                    self.missing.insert("Injected channels of the ADC");
                }
            }
            0x0C | 0x10 => c.sampling[(offset / 4 - 3) as usize] = val,
            0x2C..=0x34 => c.order[(offset / 4 - 11) as usize] = val,
            _ => {}
        }
    }

    fn write_rest(&mut self, addr: u32, val: u32) {
        let offset = addr & 0x3FF;
        let page = addr & !0x3FF;
        if page == self.rcc_base() {
            if let Some(register) = self.rcc.get_mut(offset as usize / 4) {
                *register = val;
            }
            let resets: &[(u32, u32)] = if self.f4 {
                &[
                    (0x10, 0x4002_0000),
                    (0x20, 0x4000_0000),
                    (0x24, 0x4001_0000),
                ]
            } else {
                &[(0x0C, 0x4001_0000), (0x10, 0x4000_0000)]
            };
            if let Some((_, base)) = resets.iter().find(|r| r.0 == offset) {
                for n in (0..32).filter(|n| val >> n & 1 != 0) {
                    self.reset_part(base + n * 0x400);
                }
            }
            self.divide_clocks();
            return;
        }
        if page == self.lines_base() {
            match offset {
                0x00..=0x0C => self.lines[(offset / 4) as usize] = val,
                0x10 => self.lines[4] |= val,
                0x14 => self.lines[4] &= !val,
                _ => {}
            }
            return;
        }
        if let Some(n) = self.line_port_at(addr) {
            self.line_ports[n] = val;
            return;
        }
        if !self.f4 && addr == AFIO + 4 {
            // Some choices for the debugger leave it as it is, and ST's library writes those.
            let keep = !matches!(val >> 24 & 7, 0 | 1 | 2 | 4);
            let mask = if keep { 7 << 24 } else { 0 };
            self.remap = val & !mask | self.remap & mask;
            for port in 0..2 {
                self.sort_pins(port);
            }
            return;
        }
        match addr {
            0x4002_3000 => {
                self.checksum = (0..32).fold(self.checksum ^ val, |sum, _| {
                    sum << 1 ^ if sum >> 31 != 0 { 0x04C1_1DB7 } else { 0 }
                });
                return;
            }
            0x4002_3008 => {
                self.checksum = u32::MAX;
                return;
            }
            _ => {}
        }
        self.kept.insert(addr, val);
        if let Some(name) = self.missing_at(addr) {
            self.missing.insert(name);
        }
    }

    fn reset_part(&mut self, addr: u32) {
        let f4 = self.f4;
        if let Some(n) = self.timer_at(addr) {
            self.timers[n] = new_timer(f4, n);
        } else if let Some(n) = self.serial_at(addr) {
            let log = std::mem::take(&mut self.serial[n].log);
            self.serial[n] = Serial {
                log,
                ..new_serial()
            };
        } else if let Some(n) = SPI.iter().position(|b| *b == addr) {
            self.spi[n] = SpiPort::default();
        } else if let Some(n) = self.bus_at(addr) {
            self.bus[n] = Bus::default();
        } else if let Some((n, _)) = self.converter_at(addr) {
            self.converters[n] = Converter::default();
        }
    }

    /// What a part is called in the manual.
    fn name_of(&self, addr: u32) -> Option<String> {
        if let Some(n) = self.port_at(addr) {
            return Some(format!("GPIO{}", char::from(b'A' + n as u8)));
        }
        if let Some(n) = self.timer_at(addr) {
            return Some(format!("TIM{}", n + 1));
        }
        if let Some(n) = self.serial_at(addr) {
            let kind = if n == 3 || n == 4 { "UART" } else { "USART" };
            return Some(format!("{kind}{}", n + 1));
        }
        if let Some(n) = SPI.iter().position(|b| *b == addr & !0x3FF) {
            return Some(format!("SPI{}", n + 1));
        }
        if let Some(n) = self.bus_at(addr) {
            return Some(format!("I2C{}", n + 1));
        }
        if let Some((n, _)) = self.converter_at(addr) {
            return Some(format!("ADC{}", n + 1));
        }
        if let Some(n) = self.dma_at(addr) {
            return Some(format!("DMA{}", n + 1));
        }
        match (self.f4, addr & !0x3FF) {
            (false, AFIO) => Some("AFIO".to_string()),
            (true, 0x4001_3800) => Some("SYSCFG".to_string()),
            _ => None,
        }
    }

    /// Parts that a program may wait for or rely on. Others only keep settings.
    fn missing_at(&self, addr: u32) -> Option<&'static str> {
        Some(match (self.f4, addr & !0x3FF) {
            (_, 0x4000_2800) => "Real-time clock",
            (_, 0x4000_3000 | 0x4000_2C00) => "Watchdog",
            (false, 0x4000_5C00 | 0x4000_6000) | (true, 0x4004_0000..=0x5003_FFFF) => "USB",
            (_, 0x4000_6400 | 0x4000_6800) => "CAN",
            (_, 0x4000_7400) => "DAC",
            (false, 0x4001_8000) | (true, 0x4001_2C00) => "SD card interface",
            (false, 0x4002_2000) | (true, 0x4002_3C00) if addr & 0x3FF == 4 => {
                "Writing to its own flash"
            }
            (true, 0x4001_3400 | 0x4001_5000) => "SPI4 and SPI5",
            (true, 0x4001_6800) => "Display controller",
            (true, 0x4002_8000..=0x4002_9FFF) => "Ethernet",
            _ => return None,
        })
    }

    /// The core clock the program chose, in Hz. `crystal` is the one on the board, if the schematic
    /// tells, and otherwise the usual one.
    pub fn clock_chosen(&mut self, crystal: f64, known: Crystal) -> f64 {
        let divided = |hz: f64, code: u32| match code {
            0..=7 => hz,
            8..=11 => hz / f64::from(1_u32 << (code - 7)),
            _ => hz / f64::from(1_u32 << (code - 6)),
        };
        if self.f4 {
            let (pll, config) = (self.rcc[1], self.rcc[2]);
            let hz = match config & 3 {
                0 => 16e6,
                1 => crystal,
                _ => {
                    let by = f64::from((pll & 0x3F).max(1));
                    let from_crystal = pll & 1 << 22 != 0;
                    let mut step = if from_crystal { crystal } else { 16e6 } / by;
                    if from_crystal && !(0.9e6..=2.2e6).contains(&step) {
                        // It would not lock. The program is for a board with another crystal.
                        if known == Crystal::Drawn {
                            self.mistakes.insert(format!(
                                "its clock is set up for a crystal of {by} MHz, and this one has \
                                 {} MHz",
                                crystal / 1e6
                            ));
                        }
                        step = 1e6;
                    }
                    step * f64::from(pll >> 6 & 0x1FF) / f64::from(2 * (pll >> 16 & 3) + 2)
                }
            };
            return divided(hz, config >> 4 & 0xF);
        }
        let config = self.rcc[1];
        let hz = match config & 3 {
            0 => 8e6,
            1 => crystal,
            _ => {
                let source = match config >> 16 & 3 {
                    0 | 2 => 4e6,
                    1 => crystal,
                    _ => crystal / 2.0,
                };
                source * f64::from((config >> 18 & 0xF).min(14) + 2)
            }
        };
        divided(hz, config >> 4 & 0xF)
    }

    pub const fn is_clock_control(&self, addr: u32) -> bool {
        addr & !0x3FF == self.rcc_base()
    }

    pub fn set_clock(&mut self, clock_hz: f64) {
        self.clock_hz = clock_hz;
    }
}

fn new_timer(f4: bool, n: usize) -> Timer {
    // On an STM32F4 two of them count further than the others.
    Timer::new(if f4 && matches!(n, 1 | 4) {
        u32::MAX
    } else {
        0xFFFF
    })
}

fn new_serial() -> Serial {
    Serial {
        complete: true,
        scale: 1,
        ..Serial::default()
    }
}
