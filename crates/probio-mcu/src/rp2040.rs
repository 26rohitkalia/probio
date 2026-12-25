//! The peripherals of an RP2040, as registers that programs for it use.
//!
//! As in `stm32`, a part that is missing here keeps what is written to it and does nothing, and its
//! name is noted for the user.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::verbose_bit_mask,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use crate::avr::{adc_code, McuPinDrive};
use crate::pio::Pio;
use crate::serial::{I2c, Log, Spi, Uart};
use crate::stm32::Wires;

const PINS: u32 = 30;

const RESETS: u32 = 0x4000_C000;
const CLOCKS: u32 = 0x4000_8000;
const PSM: u32 = 0x4001_0000;
const IO_BANK: u32 = 0x4001_4000;
const PADS: u32 = 0x4001_C000;
const XOSC: u32 = 0x4002_4000;
const PLL_SYS: u32 = 0x4002_8000;
const PLL_USB: u32 = 0x4002_C000;
const UART0: u32 = 0x4003_4000;
const UART1: u32 = 0x4003_8000;
const SPI0: u32 = 0x4003_C000;
const SPI1: u32 = 0x4004_0000;
const I2C0: u32 = 0x4004_4000;
const I2C1: u32 = 0x4004_8000;
const ADC: u32 = 0x4004_C000;
const PWM: u32 = 0x4005_0000;
const TIMER: u32 = 0x4005_4000;
const WATCHDOG: u32 = 0x4005_8000;
const RTC: u32 = 0x4005_C000;
const ROSC: u32 = 0x4006_0000;
const DMA: u32 = 0x5000_0000;
const USB_MEMORY: u32 = 0x5010_0000;
const USB: u32 = 0x5011_0000;
const PIO0: u32 = 0x5020_0000;
const PIO1: u32 = 0x5030_0000;
const SIO: u32 = 0xD000_0000;
const XIP_CONTROL: u32 = 0x1400_0000;
const FLASH_BUS: u32 = 0x1800_0000;

const SPI: u32 = 1;
const UART: u32 = 2;
const I2C: u32 = 3;
const PWMS: u32 = 4;
const SOFTWARE: u32 = 5;

/// The oscillator inside, which it starts with. Each chip has another speed; this is a usual one.
pub(crate) const ROSC_HZ: f64 = 6.5e6;

#[derive(Debug, Clone, Default)]
struct Serial {
    uart: Uart,
    divider: [u32; 2],
    line: u32,
    control: u32,
    levels: u32,
    mask: u32,
    /// Interrupts for room to write and for a line that went quiet.
    room: bool,
    quiet: bool,
    quiet_for: u32,
    received: VecDeque<u8>,
    /// Cycles for a bit.
    bit: u32,
}

impl Serial {
    const fn queue(&self) -> usize {
        if self.line >> 4 & 1 != 0 {
            32
        } else {
            1
        }
    }

    const fn level(&self, shift: u32) -> usize {
        if self.queue() == 1 {
            return 1;
        }
        match self.levels >> shift & 7 {
            0 => 4,
            1 => 8,
            2 => 16,
            3 => 24,
            _ => 28,
        }
    }

    const fn sends(&self) -> bool {
        self.control & 0x101 == 0x101
    }

    const fn listens(&self) -> bool {
        self.control & 0x201 == 0x201
    }

    fn raw(&self) -> u32 {
        u32::from(self.received.len() >= self.level(3)) << 4
            | u32::from(self.room) << 5
            | u32::from(self.quiet) << 6
    }
}

#[derive(Debug, Clone, Default)]
struct Bus {
    engine: Spi,
    control: [u32; 2],
    divider: u32,
    mask: u32,
    send: VecDeque<u16>,
    received: VecDeque<u16>,
    lost: bool,
}

impl Bus {
    const fn bits(&self) -> u8 {
        (self.control[0] & 15) as u8 + 1
    }

    fn raw(&self) -> u32 {
        u32::from(self.lost)
            // What came in and is not read in time counts as soon as nothing follows.
            | u32::from(!self.received.is_empty() && !self.engine.is_busy()) << 1
            | u32::from(self.received.len() >= 4) << 2
            | u32::from(self.send.len() <= 4) << 3
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Step {
    #[default]
    Idle,
    Start,
    Address,
    Byte,
    Stop,
}

const ABORTED: u32 = 1 << 6;
const STOPPED: u32 = 1 << 9;
const STARTED: u32 = 1 << 10;
const ACTIVE: u32 = 1 << 8;

#[derive(Debug, Clone, Default)]
struct TwoWire {
    engine: I2c,
    step: Step,
    /// Between a start and a stop, and in which direction.
    taken: bool,
    reads: bool,
    now: u16,
    enabled: bool,
    kept: [u32; 32],
    send: VecDeque<u16>,
    received: VecDeque<u8>,
    raw: u32,
    reason: u32,
}

impl TwoWire {
    fn new() -> Self {
        let mut kept = [0; 32];
        for (at, val) in [
            (0, 0x65),
            (1, 0x55),
            (2, 0x55),
            (5, 0x28),
            (6, 0x2F),
            (7, 6),
            (8, 13),
            (12, 0x8FF),
            (31, 1),
        ] {
            kept[at] = val;
        }
        Self {
            kept,
            ..Self::default()
        }
    }

    fn period(&self) -> u32 {
        let at = if self.kept[0] >> 1 & 3 == 1 { 5 } else { 7 };
        (self.kept[at] + self.kept[at + 1]).max(8)
    }

    fn interrupts(&self) -> u32 {
        // While a byte is on the wires the queue doesn't count as empty, if the program wants that.
        let at_work = self.kept[0] >> 8 & 1 != 0 && !matches!(self.step, Step::Idle | Step::Stop);
        let empty = self.enabled && !at_work && self.send.len() <= self.kept[15] as usize;
        self.raw
            | u32::from(self.received.len() > self.kept[14] as usize) << 2
            | u32::from(empty) << 4
    }

    /// The next thing to do on the wires.
    fn go_on(&mut self) {
        if !self.enabled || self.raw & ABORTED != 0 {
            return;
        }
        let Some(&next) = self.send.front() else {
            return;
        };
        let reads = next >> 8 & 1 != 0;
        let period = self.period();
        self.raw |= ACTIVE;
        if !self.taken || next >> 10 & 1 != 0 || reads != self.reads {
            // The next one is not to start again.
            self.send[0] &= !(1 << 10);
            self.taken = true;
            self.reads = reads;
            self.step = Step::Start;
            self.engine.start(period);
            return;
        }
        self.send.pop_front();
        self.now = next;
        self.step = Step::Byte;
        if reads {
            let more = self.send.front().map_or(next >> 9 & 1 == 0, |n| {
                n >> 8 & 5 == 1 && next >> 9 & 1 == 0
            });
            self.engine.read(more, period);
        } else {
            self.engine.write(next as u8, period);
        }
    }

    fn tick(&mut self, cycles: u32, wire: bool) {
        if self.step == Step::Idle {
            self.go_on();
            return;
        }
        let Some(byte) = self.engine.tick(cycles, wire) else {
            return;
        };
        let period = self.period();
        match self.step {
            Step::Start => {
                self.raw |= STARTED;
                self.step = Step::Address;
                let address = (self.kept[1] as u8) << 1 | u8::from(self.reads);
                self.engine.write(address, period);
                return;
            }
            Step::Address | Step::Byte if !self.engine.acknowledged && !self.is_reading() => {
                self.reason |= if self.step == Step::Address { 1 } else { 8 };
                self.raw |= ABORTED;
                self.send.clear();
                self.step = Step::Stop;
                self.engine.stop(period);
                return;
            }
            Step::Byte => {
                if self.is_reading() {
                    self.received.push_back(byte);
                }
                if self.now >> 9 & 1 != 0 {
                    self.step = Step::Stop;
                    self.engine.stop(period);
                    return;
                }
            }
            Step::Stop => {
                self.taken = false;
                self.raw |= STOPPED;
            }
            _ => {}
        }
        self.step = Step::Idle;
        self.go_on();
    }

    fn is_reading(&self) -> bool {
        self.reads && self.step == Step::Byte
    }

    const fn is_busy(&self) -> bool {
        !matches!(self.step, Step::Idle)
    }

    fn look(&self, offset: u32) -> u32 {
        match offset {
            0x10 => self.received.front().copied().unwrap_or(0).into(),
            0x2C => self.interrupts() & self.kept[12],
            0x34 => self.interrupts(),
            0x6C | 0x9C => self.enabled.into(),
            0x70 => {
                let busy = u32::from(self.is_busy());
                busy | u32::from(self.send.len() < 16) << 1
                    | u32::from(self.send.is_empty()) << 2
                    | u32::from(!self.received.is_empty()) << 3
                    | u32::from(self.received.len() >= 16) << 4
                    | busy << 5
            }
            0x74 => self.send.len() as u32,
            0x78 => self.received.len() as u32,
            0x80 => self.reason,
            0xF4 => 0,
            0xF8 => 0x3230_312A,
            0xFC => 0x4457_0140,
            _ => self.kept.get(offset as usize / 4).copied().unwrap_or(0),
        }
    }

    fn read(&mut self, offset: u32) -> u32 {
        let val = self.look(offset);
        match offset {
            0x10 => {
                self.received.pop_front();
            }
            0x40 => {
                self.raw = 0;
                self.reason = 0;
            }
            0x54 => {
                self.raw &= !ABORTED;
                self.reason = 0;
            }
            0x5C => self.raw &= !ACTIVE,
            0x60 => self.raw &= !STOPPED,
            0x64 => self.raw &= !STARTED,
            _ => {}
        }
        val
    }

    fn write(&mut self, offset: u32, val: u32) {
        match offset {
            0x10 => {
                if self.raw & ABORTED == 0 && self.send.len() < 16 {
                    self.send.push_back(val as u16 & 0x7FF);
                }
            }
            0x6C => {
                self.enabled = val & 1 != 0;
                if !self.enabled {
                    self.send.clear();
                    self.received.clear();
                    self.raw = 0;
                }
            }
            _ => {
                if let Some(kept) = self.kept.get_mut(offset as usize / 4) {
                    *kept = val;
                }
            }
        }
    }
}

/// One of the eight counters for two PWM pins.
#[derive(Debug, Clone)]
struct Slice {
    control: u32,
    divider: u32,
    count: u32,
    compare: u32,
    top: u32,
    /// As written, for the next round.
    next: (u32, u32),
    passed: u32,
    down: bool,
    pin_b: bool,
}

impl Default for Slice {
    fn default() -> Self {
        Self {
            control: 0,
            divider: 16,
            count: 0,
            compare: 0,
            top: 0xFFFF,
            next: (0, 0xFFFF),
            passed: 0,
            down: false,
            pin_b: false,
        }
    }
}

impl Slice {
    fn round(&mut self) {
        (self.compare, self.top) = self.next;
    }

    /// Whether it wrapped.
    fn advance(&mut self, mut steps: u32) -> bool {
        let mut wrapped = false;
        while steps > 0 {
            if self.control & 2 != 0 {
                steps -= 1;
                match (self.down, self.count) {
                    (false, c) if c >= self.top => self.down = true,
                    (false, _) => self.count += 1,
                    (true, 0) => {
                        self.down = false;
                        wrapped = true;
                        self.round();
                    }
                    (true, _) => self.count -= 1,
                }
                continue;
            }
            let left = self.top.saturating_sub(self.count);
            if steps <= left {
                self.count += steps;
                break;
            }
            steps -= left + 1;
            self.count = 0;
            wrapped = true;
            self.round();
        }
        wrapped
    }

    /// Up to the next change of its outputs, or its next round.
    fn quiet_for(&self) -> u32 {
        if self.control & 1 == 0 {
            return u32::MAX;
        }
        if self.control >> 4 & 3 != 0 {
            return 4;
        }
        let ends = [self.compare & 0xFFFF, self.compare >> 16];
        let steps = if self.control & 2 != 0 && self.down {
            let to = ends.iter().filter(|e| **e <= self.count);
            to.map(|e| self.count - e + 1)
                .fold(self.count.max(1), u32::min)
        } else {
            let last = self.top.saturating_sub(self.count) + 1 - (self.control >> 1 & 1);
            let to = ends.iter().filter(|e| **e > self.count);
            to.map(|e| e - self.count).fold(last.max(1), u32::min)
        };
        let cycles = (u64::from(steps) * u64::from(self.divider.max(16)))
            .saturating_sub(self.passed.into())
            .div_ceil(16);
        (cycles as u32).max(1)
    }

    fn tick(&mut self, cycles: u32, pin_b: bool) -> bool {
        let rose = pin_b && !self.pin_b;
        let fell = !pin_b && self.pin_b;
        self.pin_b = pin_b;
        if self.control & 1 == 0 {
            return false;
        }
        self.passed += 16
            * match self.control >> 4 & 3 {
                0 => cycles,
                1 if pin_b => cycles,
                2 => u32::from(rose),
                3 => u32::from(fell),
                _ => 0,
            };
        let divider = if self.divider == 0 {
            4096
        } else {
            self.divider
        };
        let steps = self.passed / divider;
        self.passed %= divider;
        steps > 0 && self.advance(steps)
    }

    const fn output(&self, b: bool) -> bool {
        let (compare, turned) = if b {
            (self.compare >> 16, self.control >> 3 & 1 != 0)
        } else {
            (self.compare & 0xFFFF, self.control >> 2 & 1 != 0)
        };
        (self.count < compare) != turned
    }
}

#[derive(Debug, Clone, Default)]
struct Converter {
    control: u32,
    queue_control: u32,
    divider: u32,
    enable: u32,
    force: u32,
    result: u32,
    queue: VecDeque<u16>,
    /// Cycles until the conversion that runs is over, and until the next one begins.
    left: u32,
    wait: u32,
    lost: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct Channel {
    from: u32,
    to: u32,
    count: u32,
    reload: u32,
    control: u32,
    busy: bool,
}

/// One move of data by the DMA.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Move {
    pub from: u32,
    pub to: u32,
    pub bytes: u32,
    pub swap: bool,
}

/// What survives a reset by the watchdog.
#[derive(Debug, Clone, Default)]
struct Watchdog {
    control: u32,
    left: u32,
    reason: u32,
    kept: [u32; 8],
    tick: u32,
}

#[derive(Debug, Clone)]
pub(crate) struct Rp2040 {
    control: [u32; 30],
    pads: [u32; 30],
    out: u32,
    enable: u32,
    /// The levels programs read, kept up to date.
    inputs: u32,
    /// Edges that happened on the pins, and which are interrupts, four bits for each pin.
    edges: [u32; 4],
    /// For each of the processors.
    edge_enable: [[u32; 4]; 2],
    edge_force: [[u32; 4]; 2],
    serial: [Serial; 2],
    spi: [Bus; 2],
    i2c: [TwoWire; 2],
    pwm: [Slice; 8],
    /// Which wrapped, which of those are interrupts, and which the DMA has not seen.
    wraps: [u32; 4],
    converter: Converter,
    pio: [Pio; 2],
    channels: [Channel; 12],
    /// Channels that ended; enabled and forced for both lines.
    ended: u32,
    dma_enable: [u32; 2],
    dma_force: [u32; 2],
    dma_timers: [(u32, u32); 4],
    dma_turn: usize,
    micros: u64,
    /// Cycles until the next microsecond, and in each. Not a whole number at every speed.
    micro_left: f64,
    micro: f64,
    latched: u32,
    alarms: [u32; 4],
    armed: u32,
    alarm_bits: [u32; 3],
    watchdog: Watchdog,
    /// The watchdog ran out.
    pub wants_reset: bool,
    locks: u32,
    divide: [[u32; 4]; 2],
    divided: [bool; 2],
    /// The processor that reads and writes now.
    pub core: usize,
    /// What each was sent by the other, and what went wrong with that.
    mail: [VecDeque<u32>; 2],
    mail_lost: [u32; 2],
    /// How far the first is with starting the second: tables, stack and first instruction.
    asked: Vec<u32>,
    pub launch: Option<[u32; 3]>,
    pub second_runs: bool,
    resets: u32,
    /// Registers that only keep what is written to them, among them those of the clocks.
    kept: Arc<BTreeMap<u32, u32>>,
    usb_memory: Arc<Vec<u8>>,
    /// The answer of the flash to commands on its bus.
    flash_answer: VecDeque<u8>,
    flash_sent: Vec<u8>,
    random: u32,
    crystal_hz: f64,
    clock_hz: f64,
    pub log: Log,
    pub typed: VecDeque<u8>,
    pub missing: BTreeSet<&'static str>,
    pub adc_last: u16,
}

/// The register behind the addresses that set, clear or turn bits of it.
const fn plain(addr: u32) -> u32 {
    match addr >> 28 {
        4 | 5 => addr & !0x3000,
        _ => addr,
    }
}

/// Which of two equal parts a pin belongs to, and what it is there.
const fn role(function: u32, pin: u32) -> (usize, u32) {
    match function {
        SPI => ((pin / 8 % 2) as usize, pin % 4),
        UART => (((pin + 4) / 8 % 2) as usize, pin % 4),
        I2C => ((pin / 2 % 2) as usize, pin % 2),
        _ => ((pin / 2 % 8) as usize, pin % 2),
    }
}

impl Rp2040 {
    pub fn new(crystal_hz: f64) -> Self {
        let mut new = Self {
            control: [31; 30],
            pads: [0x56; 30],
            out: 0,
            enable: 0,
            inputs: 0,
            edges: [0; 4],
            edge_enable: [[0; 4]; 2],
            edge_force: [[0; 4]; 2],
            serial: Default::default(),
            spi: Default::default(),
            i2c: [TwoWire::new(), TwoWire::new()],
            pwm: Default::default(),
            wraps: [0; 4],
            converter: Converter::default(),
            pio: Default::default(),
            channels: Default::default(),
            ended: 0,
            dma_enable: [0; 2],
            dma_force: [0; 2],
            dma_timers: [(0, 0); 4],
            dma_turn: 0,
            micros: 0,
            micro_left: 1.0,
            micro: 1.0,
            latched: 0,
            alarms: [0; 4],
            armed: 0,
            alarm_bits: [0; 3],
            watchdog: Watchdog::default(),
            wants_reset: false,
            locks: 0,
            divide: [[0; 4]; 2],
            divided: [false; 2],
            core: 0,
            mail: Default::default(),
            mail_lost: [0; 2],
            asked: Vec::new(),
            launch: None,
            second_runs: false,
            resets: 0x01FF_FFFF,
            kept: Arc::new(BTreeMap::new()),
            usb_memory: Arc::new(vec![0; 4096]),
            flash_answer: VecDeque::new(),
            flash_sent: Vec::new(),
            random: 0x2545_F491,
            crystal_hz,
            clock_hz: ROSC_HZ,
            log: Log::default(),
            typed: VecDeque::new(),
            missing: BTreeSet::new(),
            adc_last: 0,
        };
        for serial in &mut new.serial {
            serial.control = 0x300;
            serial.levels = 0x12;
        }
        new.set_clock(ROSC_HZ);
        new
    }

    /// As after a reset by the watchdog or by the program, which keeps some of what was written.
    pub fn restarted(&self) -> Self {
        let mut new = Self::new(self.crystal_hz);
        new.watchdog = Watchdog {
            control: 0,
            left: 0,
            ..self.watchdog.clone()
        };
        new
    }

    // ---- Clocks ----

    fn kept_or(&self, addr: u32, usual: u32) -> u32 {
        self.kept.get(&addr).copied().unwrap_or(usual)
    }

    /// How fast a PLL is. 0 while it is switched off.
    fn pll_hz(&self, base: u32) -> f64 {
        if self.kept_or(base + 4, 0x2D) & 0x21 != 0 {
            return 0.0;
        }
        let prim = self.kept_or(base + 12, 0x77000);
        let by =
            (self.kept_or(base, 1) & 63).max(1) * (prim >> 16 & 7).max(1) * (prim >> 12 & 7).max(1);
        self.crystal_hz * f64::from(self.kept_or(base + 8, 0) & 0xFFF) / f64::from(by)
    }

    fn reference_hz(&self) -> f64 {
        let hz = match self.kept_or(CLOCKS + 0x30, 0) & 3 {
            2 => self.crystal_hz,
            1 => self.pll_hz(PLL_USB),
            _ => ROSC_HZ,
        };
        hz / f64::from((self.kept_or(CLOCKS + 0x34, 0x100) >> 8 & 3).max(1))
    }

    fn system_hz(&self) -> f64 {
        let control = self.kept_or(CLOCKS + 0x3C, 0);
        let hz = match (control & 1, control >> 5 & 7) {
            (0, _) => self.reference_hz(),
            (_, 0) => self.pll_hz(PLL_SYS),
            (_, 1) => self.pll_hz(PLL_USB),
            (_, 3) => self.crystal_hz,
            _ => ROSC_HZ,
        };
        let by = f64::from(self.kept_or(CLOCKS + 0x40, 0x100)) / 256.0;
        hz / if by < 1.0 { 65536.0 } else { by }
    }

    fn peripheral_hz(&self) -> f64 {
        match self.kept_or(CLOCKS + 0x48, 0) >> 5 & 7 {
            0 => self.system_hz(),
            1 => self.pll_hz(PLL_SYS),
            2 => self.pll_hz(PLL_USB),
            4 => self.crystal_hz,
            _ => ROSC_HZ,
        }
    }

    fn converter_hz(&self) -> f64 {
        let hz = match self.kept_or(CLOCKS + 0x60, 0) >> 5 & 7 {
            0 => self.pll_hz(PLL_USB),
            1 => self.pll_hz(PLL_SYS),
            3 => self.crystal_hz,
            _ => ROSC_HZ,
        };
        hz / f64::from((self.kept_or(CLOCKS + 0x64, 0x100) >> 8 & 3).max(1))
    }

    /// The speed the program set, if that is another one now. A clock that is off is taken for the
    /// one it starts with, or time would stand still.
    pub fn clock_chosen(&self) -> Option<f64> {
        let hz = self.system_hz();
        let hz = if hz > 0.0 { hz } else { ROSC_HZ };
        (hz.to_bits() != self.clock_hz.to_bits()).then_some(hz)
    }

    pub fn set_clock(&mut self, hz: f64) {
        self.clock_hz = hz;
        self.settle_clocks();
    }

    /// Bring what counts cycles in line with the speeds.
    fn settle_clocks(&mut self) {
        let micro = self.clock_hz * f64::from((self.watchdog.tick & 0x1FF).max(1))
            / self.reference_hz().max(1.0);
        self.micro_left = self.micro_left / self.micro * micro;
        self.micro = micro;
        let ratio = self.clock_hz / self.peripheral_hz().max(1.0);
        for s in &mut self.serial {
            let by = f64::from(s.divider[0]) + f64::from(s.divider[1]) / 64.0;
            s.bit = (16.0 * by * ratio).round().max(1.0) as u32;
        }
    }

    fn measured_khz(&self) -> u32 {
        let hz = match self.kept_or(CLOCKS + 0x94, 0) {
            1 => self.pll_hz(PLL_SYS),
            2 | 11 => self.pll_hz(PLL_USB),
            5 => self.crystal_hz,
            8 => self.reference_hz(),
            9 => self.system_hz(),
            10 => self.peripheral_hz(),
            12 => self.converter_hz(),
            13 => 46_875.0,
            _ => ROSC_HZ,
        };
        (hz / 1e3 * 32.0).round() as u32
    }

    // ---- Pins ----

    const fn function(&self, pin: u32) -> u32 {
        self.control[pin as usize] & 31
    }

    /// The level a pin is told to have, whether it is driven, and how that shows.
    fn wanted(&self, pin: u32) -> (bool, bool, [&'static str; 2]) {
        let function = self.function(pin);
        let (part, what) = role(function, pin);
        let bit = |word: u32| word >> pin & 1 != 0;
        let (level, drives, tags) = match function {
            SPI => {
                let s = &self.spi[part];
                let on = s.control[1] >> 1 & 1 != 0;
                match what {
                    1 => (!s.engine.is_busy(), on, ["CS·L", "CS·H"]),
                    2 => {
                        let rests_high = s.control[0] >> 6 & 1 != 0;
                        (s.engine.clock() != rests_high, on, ["SCK·L", "SCK·H"])
                    }
                    3 => (s.engine.data(), on, ["MOSI·L", "MOSI·H"]),
                    _ => (false, false, ["MISO", "MISO"]),
                }
            }
            UART if what == 0 => (self.serial[part].uart.line(), true, ["TX·L", "TX·H"]),
            UART if what == 3 => (false, true, ["RTS·L", "RTS·H"]),
            UART => (false, false, ["RX", "RX"]),
            I2C if what == 0 => (false, self.i2c[part].engine.data_low, ["SDA·L", "SDA·Z"]),
            I2C => (false, self.i2c[part].engine.clock_low, ["SCL·L", "SCL·Z"]),
            PWMS => {
                let slice = &self.pwm[part];
                let drives = what == 0 || slice.control >> 4 & 3 == 0;
                (slice.output(what == 1), drives, ["PWM·L", "PWM·H"])
            }
            SOFTWARE => (bit(self.out), bit(self.enable), ["OUT·L", "OUT·H"]),
            6 | 7 => {
                let pio = &self.pio[function as usize - 6];
                (bit(pio.level), bit(pio.drives), ["PIO·L", "PIO·H"])
            }
            _ => (false, false, ["AF·Z", "AF·Z"]),
        };
        let control = self.control[pin as usize];
        let level = match control >> 8 & 3 {
            0 => level,
            1 => !level,
            n => n == 3,
        };
        let drives = match control >> 12 & 3 {
            0 => drives,
            1 => !drives,
            n => n == 3,
        };
        (level, drives && self.pads[pin as usize] >> 7 & 1 == 0, tags)
    }

    pub fn drive(&self, pin: u32, wires: &Wires) -> McuPinDrive {
        let at = |high: bool, ohms: f64, mode_tag| McuPinDrive {
            voltage_v: if high { wires.vdd } else { wires.gnd },
            conductance_s: 1.0 / ohms,
            mode_tag,
        };
        if pin >= PINS {
            return at(false, 10e6, "NC");
        }
        let pad = self.pads[pin as usize];
        let (level, drives, tags) = self.wanted(pin);
        if drives {
            // What its datasheet allows it to lose at the current it is set to.
            let ohms = [100.0, 50.0, 30.0, 22.0][(pad >> 4 & 3) as usize];
            return at(level, ohms, tags[usize::from(level)]);
        }
        let input = matches!(self.function(pin), SOFTWARE | 31);
        let tag = |of_input| if input { of_input } else { tags[1] };
        match pad >> 2 & 3 {
            0 if pad >> 6 & 1 == 0 => at(false, 10e6, "AIN"),
            0 => at(false, 10e6, tag("IN·Z")),
            1 => at(false, 60e3, tag("IN·PD")),
            _ => at(true, 60e3, tag("IN·PU")),
        }
    }

    /// Bring the levels programs read up to date, after the circuit or an output changed.
    pub fn read_pins(&mut self, wires: &Wires) {
        self.read_some_pins(wires, (1 << PINS) - 1);
    }

    fn read_some_pins(&mut self, wires: &Wires, pins: u32) {
        let known = wires.known[0] | wires.known[1] << 16;
        let high = wires.high[0] | wires.high[1] << 16;
        let mut now = self.inputs & !pins;
        let mut left = pins;
        while left != 0 {
            let pin = left.trailing_zeros();
            left &= left - 1;
            let pad = self.pads[pin as usize];
            if pad >> 6 & 1 == 0 {
                continue;
            }
            let (level, drives, _) = self.wanted(pin);
            let level = if drives {
                level
            } else if known >> pin & 1 != 0 {
                high >> pin & 1 != 0
            } else {
                pad >> 3 & 1 != 0
            };
            now |= u32::from(level) << pin;
        }
        let changed = now ^ self.inputs;
        self.inputs = now;
        let mut left = changed;
        while left != 0 {
            let pin = left.trailing_zeros();
            left &= left - 1;
            let kind = if now >> pin & 1 != 0 { 8 } else { 4 };
            self.edges[pin as usize / 8] |= kind << (pin % 8 * 4);
        }
    }

    /// The level of the pin that has this to do, if there is one.
    fn heard(&self, function: u32, part: usize, what: u32) -> Option<bool> {
        (0..PINS)
            .find(|pin| self.function(*pin) == function && role(function, *pin) == (part, what))
            .map(|pin| self.inputs >> pin & 1 != 0)
    }

    fn pin_events(&self, word: usize) -> u32 {
        (0..8).fold(self.edges[word], |all, k| {
            let high = self.inputs >> (word * 8 + k) & 1;
            all | (if high != 0 { 2 } else { 1 }) << (4 * k)
        })
    }

    // ---- Time ----

    /// Something changes from one cycle to the next, so that it must not be told of several.
    pub fn is_fast(&self) -> bool {
        self.spi.iter().any(|s| s.engine.is_busy())
    }

    /// For so many cycles nothing happens here but that time passes.
    pub fn quiet_for(&self) -> u32 {
        let c = &self.converter;
        let busy = self.spi.iter().any(|s| s.engine.is_busy())
            || self.i2c.iter().any(|b| b.is_busy() || !b.send.is_empty())
            || self.spi.iter().any(|s| !s.send.is_empty())
            || self.channels.iter().any(|c| c.busy)
            || self.serial.iter().enumerate().any(|(n, s)| {
                s.uart.is_sending()
                    || s.listens() && !s.uart.is_quiet(&self.typed, self.heard(UART, n, 1))
                    || !s.received.is_empty()
            });
        if busy {
            return 4;
        }
        let far = 1 << 24;
        let mut soon = far;
        for pio in &self.pio {
            soon = soon.min(pio.idle_for(self.inputs).max(3).saturating_add(1));
        }
        for p in &self.pwm {
            soon = soon.min(p.quiet_for());
        }
        if c.left > 0 {
            soon = soon.min(c.left);
        } else if c.control >> 3 & 1 != 0 {
            soon = soon.min(c.wait.max(1));
        }
        let next = (0..4)
            .filter(|n| self.armed >> n & 1 != 0)
            .map(|n| self.alarms[n].wrapping_sub(self.micros as u32))
            .min()
            .unwrap_or(far);
        let next = if self.watchdog.control >> 30 & 1 != 0 {
            next.min(self.watchdog.left / 2)
        } else {
            next
        };
        if self.watchdog.tick >> 9 & 1 == 0 || next >= far {
            return soon;
        }
        // Up to the cycle in which the alarm goes off.
        let cycles = self.micro_left + f64::from(next.saturating_sub(1)) * self.micro;
        (cycles.ceil() as u32).clamp(1, soon)
    }

    pub fn tick(&mut self, cycles: u32, wires: &Wires) {
        if self.watchdog.tick >> 9 & 1 != 0 {
            self.micro_left -= f64::from(cycles);
            if self.micro_left <= 0.0 {
                let past = (-self.micro_left / self.micro).floor();
                self.micro_left += (past + 1.0) * self.micro;
                self.pass_micros(past as u32 + 1);
            }
        }
        let mut moved = false;
        for n in 0..8 {
            if self.pwm[n].control & 1 != 0 {
                let before = (self.pwm[n].output(false), self.pwm[n].output(true));
                let pin_b =
                    self.pwm[n].control >> 4 & 3 != 0 && self.heard(PWMS, n, 1).unwrap_or(false);
                if self.pwm[n].tick(cycles, pin_b) {
                    self.wraps[0] |= 1 << n;
                    self.wraps[3] |= 1 << n;
                }
                moved |= before != (self.pwm[n].output(false), self.pwm[n].output(true));
            }
        }
        for n in 0..2 {
            self.tick_serial(n, cycles);
            self.tick_spi(n, cycles);
            if self.i2c[n].is_busy() || !self.i2c[n].send.is_empty() {
                let wire = !self.i2c[n].engine.data_low && self.heard(I2C, n, 0).unwrap_or(true);
                self.i2c[n].tick(cycles, wire);
            }
        }
        self.tick_converter(cycles, wires);
        // What it reads on a pin of its own may be one that another part of it drives.
        if moved || self.spi.iter().any(|s| s.engine.is_busy()) {
            self.read_pins(wires);
        }
        let mut left = cycles;
        let busy = [self.pio[0].is_busy(), self.pio[1].is_busy()];
        while left > 0 && (busy[0] || busy[1]) {
            let mut idle = left;
            for (pio, _) in self.pio.iter_mut().zip(busy).filter(|p| p.1) {
                pio.notice(self.inputs);
                if idle > 0 {
                    idle = idle.min(pio.idle_for(self.inputs));
                }
            }
            left -= idle;
            let outputs = |p: &[Pio; 2]| [p[0].level, p[0].drives, p[1].level, p[1].drives];
            let before = outputs(&self.pio);
            for (pio, _) in self.pio.iter_mut().zip(busy).filter(|p| p.1) {
                if idle > 0 {
                    pio.skip(idle);
                }
                if left > 0 {
                    pio.tick(self.inputs);
                }
            }
            left = left.saturating_sub(1);
            let now = outputs(&self.pio);
            if before != now {
                let changed = (0..4).fold(0, |all, k| all | before[k] ^ now[k]);
                self.read_some_pins(wires, changed & ((1 << PINS) - 1));
            }
        }
    }

    fn pass_micros(&mut self, count: u32) {
        let before = self.micros as u32;
        self.micros += u64::from(count);
        for n in 0..4 {
            let until = self.alarms[n].wrapping_sub(before);
            if self.armed >> n & 1 != 0 && until >= 1 && until <= count {
                self.armed &= !(1 << n);
                self.alarm_bits[0] |= 1 << n;
            }
        }
        if self.watchdog.control >> 30 & 1 != 0 {
            // It counts twice each time, which is a known mistake of the chip.
            self.watchdog.left = self.watchdog.left.saturating_sub(2 * count);
            if self.watchdog.left == 0 {
                self.watchdog.reason = 1;
                self.wants_reset = true;
            }
        }
    }

    fn tick_serial(&mut self, n: usize, cycles: u32) {
        let listens = self.serial[n].listens();
        let wire = if listens {
            self.heard(UART, n, 1)
        } else {
            None
        };
        let s = &mut self.serial[n];
        if s.uart.is_quiet(&self.typed, wire) && s.received.is_empty() {
            return;
        }
        let waited = s.uart.waiting();
        s.uart.tick(cycles, s.bit, listens, &mut self.typed, wire);
        if waited != s.uart.waiting() && waited > s.level(0) && s.uart.waiting() <= s.level(0)
            || waited == 0 && !s.uart.is_sending()
        {
            s.room = true;
        }
        if let Some(byte) = s.uart.take() {
            if s.received.len() < s.queue() {
                s.received.push_back(byte);
            }
            s.quiet_for = 0;
        } else if !s.received.is_empty() {
            s.quiet_for = s.quiet_for.saturating_add(cycles);
            s.quiet |= s.quiet_for >= 32 * s.bit;
        }
    }

    fn tick_spi(&mut self, n: usize, cycles: u32) {
        if self.spi[n].control[1] >> 1 & 1 == 0 {
            return;
        }
        if self.spi[n].engine.is_busy() {
            let looped = self.spi[n].control[1] & 1 != 0;
            let input = if looped {
                self.spi[n].engine.data()
            } else {
                self.heard(SPI, n, 0).unwrap_or(false)
            };
            let s = &mut self.spi[n];
            if let Some(word) = s.engine.tick_word(cycles, input) {
                if s.received.len() < 8 {
                    s.received.push_back(word);
                } else {
                    s.lost = true;
                }
            }
        }
        self.next_on_spi(n);
    }

    fn next_on_spi(&mut self, n: usize) {
        let ratio = self.clock_hz / self.peripheral_hz().max(1.0);
        let s = &mut self.spi[n];
        if s.engine.is_busy() || s.control[1] >> 1 & 1 == 0 {
            return;
        }
        if let Some(word) = s.send.pop_front() {
            let by = s.divider.max(2) * ((s.control[0] >> 8 & 0xFF) + 1);
            let half = (f64::from(by) / 2.0 * ratio).round().max(1.0) as u32;
            let late = s.control[0] >> 7 & 1 != 0;
            s.engine.send_word(word, s.bits(), half, late);
        }
    }

    fn tick_converter(&mut self, cycles: u32, wires: &Wires) {
        let c = &self.converter;
        let many = c.control >> 3 & 1 != 0;
        if c.control & 1 == 0 || c.left == 0 && !many {
            return;
        }
        let ratio = self.clock_hz / self.converter_hz().max(1.0);
        let one = (96.0 * ratio).round().max(1.0) as u32;
        // The divider holds back the next conversion, not this one.
        let pause = (f64::from(self.converter.divider) / 256.0 + 1.0) * ratio;
        let c = &mut self.converter;
        c.wait = c.wait.saturating_sub(cycles);
        if c.left > cycles {
            c.left -= cycles;
            return;
        }
        let ended = c.left > 0;
        let over = cycles - c.left;
        c.left = 0;
        if ended {
            self.finish_conversion(wires);
        }
        let c = &mut self.converter;
        if many && c.wait == 0 {
            c.left = one.saturating_sub(over).max(1);
            c.wait = (pause as u32).saturating_sub(over);
        }
    }

    fn finish_conversion(&mut self, wires: &Wires) {
        let channel = self.converter.control >> 12 & 7;
        let rail = wires.vdd - wires.gnd;
        let reference = wires.reference.map_or(rail, |v| v - wires.gnd).max(0.1);
        let volts = match channel {
            // The sensor inside, at 27 °C.
            4 if self.converter.control & 2 != 0 => 0.706,
            4.. => 0.0,
            n => wires.volts[1][10 + n as usize] - wires.gnd,
        };
        let code = adc_code(volts / reference, 12);
        self.adc_last = code;
        let c = &mut self.converter;
        c.result = code.into();
        if c.queue_control & 1 != 0 {
            if c.queue.len() < 4 {
                let short = c.queue_control >> 1 & 1 != 0;
                c.queue.push_back(if short { code >> 4 } else { code });
            } else {
                c.lost |= 1 << 11;
            }
        }
        let round = c.control >> 16 & 31;
        if round != 0 {
            let next = (1..=5)
                .map(|k| (channel + k) % 5)
                .find(|n| round >> n & 1 != 0);
            c.control = c.control & !(7 << 12) | next.unwrap_or(channel) << 12;
        }
    }

    pub fn interrupts(&self) -> u32 {
        let mut all = (self.alarm_bits[0] & self.alarm_bits[1] | self.alarm_bits[2]) & 15;
        all |= u32::from(self.wraps[0] & self.wraps[1] | self.wraps[2] != 0) << 4;
        for (n, pio) in self.pio.iter().enumerate() {
            let [a, b] = pio.interrupts();
            all |= u32::from(a) << (7 + 2 * n) | u32::from(b) << (8 + 2 * n);
        }
        for n in 0..2 {
            all |= u32::from(self.ended & self.dma_enable[n] | self.dma_force[n] != 0) << (11 + n);
            let s = &self.spi[n];
            all |= u32::from(s.mask != 0 && s.raw() & s.mask != 0) << (18 + n);
            let s = &self.serial[n];
            all |= u32::from(s.mask != 0 && s.raw() & s.mask != 0) << (20 + n);
            let b = &self.i2c[n];
            all |= u32::from(b.enabled && b.interrupts() & b.kept[12] != 0) << (23 + n);
        }
        let (enable, force) = (&self.edge_enable[self.core], &self.edge_force[self.core]);
        let pins =
            (0..4).any(|k| force[k] != 0 || enable[k] != 0 && self.pin_events(k) & enable[k] != 0);
        let mail = !self.mail[self.core].is_empty() || self.mail_lost[self.core] != 0;
        all |= u32::from(mail) << (15 + self.core);
        all | u32::from(pins) << 13 | u32::from(self.converter_asks()) << 22
    }

    fn converter_asks(&self) -> bool {
        let c = &self.converter;
        let full = c.queue.len() as u32 >= (c.queue_control >> 24 & 15).max(1);
        full && c.enable & 1 != 0 && c.queue_control & 1 != 0 || c.force & 1 != 0
    }

    // ---- DMA ----

    fn dma_may(&self, request: u32) -> bool {
        match request {
            0..=15 => {
                let (pio, k) = (&self.pio[request as usize / 8], request as usize % 8);
                pio.wants(k % 4, k >= 4)
            }
            16..=19 => {
                let s = &self.spi[(request as usize - 16) / 2];
                if request % 2 == 0 {
                    s.send.len() < 8
                } else {
                    !s.received.is_empty()
                }
            }
            20..=23 => {
                let s = &self.serial[(request as usize - 20) / 2];
                if request % 2 == 0 {
                    s.uart.waiting() < s.queue()
                } else {
                    !s.received.is_empty()
                }
            }
            24..=31 => self.wraps[3] >> (request - 24) & 1 != 0,
            32..=35 => {
                let b = &self.i2c[(request as usize - 32) / 2];
                if request % 2 == 0 {
                    b.send.len() < 16
                } else {
                    !b.received.is_empty()
                }
            }
            36 => !self.converter.queue.is_empty(),
            59..=62 => {
                let (setting, passed) = self.dma_timers[request as usize - 59];
                passed >= (setting & 0xFFFF).max(1)
            }
            _ => true,
        }
    }

    /// A move that is due in this cycle, already counted as done.
    pub fn next_move(&mut self) -> Option<Move> {
        if self.channels.iter().all(|c| !c.busy) {
            return None;
        }
        for (setting, passed) in &mut self.dma_timers {
            if *setting >> 16 != 0 {
                *passed = (*passed + (*setting >> 16)).min(2 * (*setting & 0xFFFF).max(1));
            }
        }
        let n = (0..24)
            .map(|k| (self.dma_turn + k) % 12)
            .enumerate()
            .find(|(k, n)| {
                let c = &self.channels[*n];
                let first = *k >= 12 || c.control >> 1 & 1 != 0;
                c.busy && c.control & 1 != 0 && first && self.dma_may(c.control >> 15 & 63)
            })?
            .1;
        self.dma_turn = (n + 1) % 12;
        let c = &mut self.channels[n];
        let request = c.control >> 15 & 63;
        let bytes = 1 << (c.control >> 2 & 3).min(2);
        let next = Move {
            from: c.from,
            to: c.to,
            bytes,
            swap: c.control >> 22 & 1 != 0,
        };
        let ring = c.control >> 6 & 15;
        let of_write = c.control >> 10 & 1 != 0;
        let step = |at: u32, wraps: bool| {
            let on = at.wrapping_add(bytes);
            if wraps && ring != 0 {
                let within = (1 << ring) - 1;
                at & !within | on & within
            } else {
                on
            }
        };
        if c.control >> 4 & 1 != 0 {
            c.from = step(c.from, !of_write);
        }
        if c.control >> 5 & 1 != 0 {
            c.to = step(c.to, of_write);
        }
        c.count -= 1;
        let (ended, chain, silent) = (
            c.count == 0,
            (c.control >> 11 & 15) as usize,
            c.control >> 21 & 1 != 0,
        );
        if c.control >> 23 & 1 != 0 {
            self.missing.insert("Checksums by the DMA");
        }
        match request {
            24..=31 => self.wraps[3] &= !(1 << (request - 24)),
            59..=62 => {
                let (setting, passed) = &mut self.dma_timers[request as usize - 59];
                *passed -= (*setting & 0xFFFF).max(1);
            }
            _ => {}
        }
        if ended {
            self.channels[n].busy = false;
            if !silent {
                self.ended |= 1 << n;
            }
            if chain != n && chain < 12 {
                self.trigger(chain);
            }
        }
        Some(next)
    }

    fn trigger(&mut self, n: usize) {
        let c = &mut self.channels[n];
        if c.control & 1 != 0 && !c.busy {
            c.count = c.reload;
            c.busy = c.count > 0;
            if !c.busy {
                self.ended |= 1 << n;
            }
        }
    }

    fn look_dma(&self, offset: u32) -> u32 {
        if offset < 0x300 {
            let c = &self.channels[offset as usize / 0x40];
            // The same four registers in four orders, so that the last one can be any of them.
            return match [0, 1, 2, 3, 3, 0, 1, 2, 3, 2, 0, 1, 3, 1, 2, 0][offset as usize / 4 % 16]
            {
                0 => c.from,
                1 => c.to,
                2 => c.count,
                _ => c.control | u32::from(c.busy) << 24,
            };
        }
        match offset {
            0x400 => self.ended,
            0x404 | 0x414 => self.dma_enable[usize::from(offset == 0x414)],
            0x408 | 0x418 => self.dma_force[usize::from(offset == 0x418)],
            0x40C | 0x41C => {
                let n = usize::from(offset == 0x41C);
                self.ended & self.dma_enable[n] | self.dma_force[n]
            }
            0x420..=0x42C => self.dma_timers[(offset as usize - 0x420) / 4].0,
            0x448 => 12,
            _ => 0,
        }
    }

    fn write_dma(&mut self, offset: u32, val: u32) {
        if offset < 0x300 {
            let n = offset as usize / 0x40;
            let at = offset as usize / 4 % 16;
            let c = &mut self.channels[n];
            match [0, 1, 2, 3, 3, 0, 1, 2, 3, 2, 0, 1, 3, 1, 2, 0][at] {
                0 => c.from = val,
                1 => c.to = val,
                2 => {
                    c.reload = val;
                    if !c.busy {
                        c.count = val;
                    }
                }
                _ => c.control = val & 0x00FF_FFFF,
            }
            if at % 4 == 3 {
                if val == 0 {
                    // The end of a list of things to do.
                    if self.channels[n].control >> 21 & 1 != 0 {
                        self.ended |= 1 << n;
                    }
                } else {
                    self.trigger(n);
                }
            }
            return;
        }
        match offset {
            0x400 | 0x40C | 0x41C => self.ended &= !val,
            0x404 | 0x414 => self.dma_enable[usize::from(offset == 0x414)] = val & 0xFFF,
            0x408 | 0x418 => self.dma_force[usize::from(offset == 0x418)] = val & 0xFFF,
            0x420..=0x42C => self.dma_timers[(offset as usize - 0x420) / 4] = (val, 0),
            0x430 => (0..12)
                .filter(|n| val >> n & 1 != 0)
                .for_each(|n| self.trigger(n)),
            0x444 => {
                for (n, c) in self.channels.iter_mut().enumerate() {
                    c.busy &= val >> n & 1 == 0;
                }
            }
            _ => {}
        }
    }

    // ---- Registers ----

    /// What a register holds, without what reading it does.
    #[allow(clippy::too_many_lines)]
    fn look(&self, addr: u32) -> u32 {
        let offset = addr & 0xFFF;
        match addr & !0x3FFF {
            RESETS => match offset {
                0 => self.resets,
                8 => !self.resets & 0x01FF_FFFF,
                _ => self.kept_or(addr, 0),
            },
            CLOCKS => match offset {
                0x38 => 1 << (self.kept_or(CLOCKS + 0x30, 0) & 3),
                0x44 => 1 << (self.kept_or(CLOCKS + 0x3C, 0) & 1),
                0x08 | 0x14 | 0x20 | 0x2C | 0x50 | 0x5C | 0x68 | 0x74 => 1,
                0x04 | 0x10 | 0x1C | 0x28 | 0x34 | 0x40 | 0x58 | 0x64 | 0x70 => {
                    self.kept_or(addr, 0x100)
                }
                0x98 => 1 << 4,
                0x9C => self.measured_khz(),
                _ => self.kept_or(addr, 0),
            },
            PSM if offset == 0xC => 0x1_FFFF,
            IO_BANK => match offset {
                0x00..=0xEC => {
                    let pin = offset / 8;
                    if offset & 4 != 0 {
                        return self.control[pin as usize];
                    }
                    let (level, drives, _) = self.wanted(pin);
                    let high = self.inputs >> pin & 1;
                    u32::from(level) << 9 | u32::from(drives) << 13 | high << 17 | high << 19
                }
                0xF0..=0xFC => self.pin_events((offset as usize - 0xF0) / 4),
                0x100..=0x15C => {
                    let at = (offset as usize - 0x100) / 4;
                    let (core, k) = (at / 12, at % 4);
                    let (enable, force) = (self.edge_enable[core][k], self.edge_force[core][k]);
                    match at / 4 % 3 {
                        0 => enable,
                        1 => force,
                        _ => self.pin_events(k) & enable | force,
                    }
                }
                _ => self.kept_or(addr, 0),
            },
            PADS => match offset / 4 {
                n @ 1..=30 => self.pads[n as usize - 1],
                _ => self.kept_or(addr, 0),
            },
            XOSC if offset == 4 => {
                // Ready at once; a real crystal takes a millisecond to begin.
                if self.kept_or(XOSC, 0) >> 12 & 0xFFF == 0xFAB {
                    0x8000_1000
                } else {
                    0
                }
            }
            PLL_SYS | PLL_USB => match offset {
                0 => {
                    let runs = self.pll_hz(addr & !0x3FFF) > 0.0;
                    self.kept_or(addr, 1) & 0x7FFF_FFFF | u32::from(runs) << 31
                }
                4 => self.kept_or(addr, 0x2D),
                12 => self.kept_or(addr, 0x77000),
                _ => self.kept_or(addr, 0),
            },
            UART0 | UART1 => {
                let s = &self.serial[usize::from(addr & !0x3FFF == UART1)];
                match offset {
                    0x00 => s.received.front().copied().unwrap_or(0).into(),
                    0x18 => {
                        u32::from(s.uart.waiting() == 0) << 7
                            | u32::from(s.received.len() >= s.queue()) << 6
                            | u32::from(s.uart.waiting() >= s.queue()) << 5
                            | u32::from(s.received.is_empty()) << 4
                            | u32::from(s.uart.is_sending()) << 3
                    }
                    0x24 | 0x28 => s.divider[usize::from(offset == 0x28)],
                    0x2C => s.line,
                    0x30 => s.control,
                    0x34 => s.levels,
                    0x38 => s.mask,
                    0x3C => s.raw(),
                    0x40 => s.raw() & s.mask,
                    0xFE0 => 0x11,
                    0xFE4 => 0x10,
                    0xFE8 => 0x34,
                    _ => self.kept_or(addr, 0),
                }
            }
            SPI0 | SPI1 => {
                let s = &self.spi[usize::from(addr & !0x3FFF == SPI1)];
                match offset {
                    0x00 | 0x04 => s.control[usize::from(offset == 4)],
                    0x08 => s.received.front().copied().unwrap_or(0).into(),
                    0x0C => {
                        u32::from(s.send.is_empty())
                            | u32::from(s.send.len() < 8) << 1
                            | u32::from(!s.received.is_empty()) << 2
                            | u32::from(s.received.len() >= 8) << 3
                            | u32::from(s.engine.is_busy() || !s.send.is_empty()) << 4
                    }
                    0x10 => s.divider,
                    0x14 => s.mask,
                    0x18 => s.raw(),
                    0x1C => s.raw() & s.mask,
                    _ => self.kept_or(addr, 0),
                }
            }
            I2C0 | I2C1 => self.i2c[usize::from(addr & !0x3FFF == I2C1)].look(offset & 0xFC),
            ADC => {
                let c = &self.converter;
                match offset {
                    0x00 => c.control | u32::from(c.control & 1 != 0 && c.left == 0) << 8,
                    0x04 => c.result,
                    0x08 => {
                        c.queue_control
                            | c.lost
                            | u32::from(c.queue.is_empty()) << 8
                            | u32::from(c.queue.len() >= 4) << 9
                            | (c.queue.len() as u32) << 16
                    }
                    0x0C => c.queue.front().copied().unwrap_or(0).into(),
                    0x10 => c.divider,
                    0x14 => (c.queue.len() as u32 >= (c.queue_control >> 24 & 15).max(1)).into(),
                    0x18 => c.enable,
                    0x1C => c.force,
                    0x20 => self.converter_asks().into(),
                    _ => 0,
                }
            }
            PWM => match offset {
                0x00..=0x9C => {
                    let p = &self.pwm[offset as usize / 0x14];
                    match offset % 0x14 {
                        0x00 => p.control,
                        0x04 => p.divider,
                        0x08 => p.count,
                        0x0C => p.next.0,
                        _ => p.next.1,
                    }
                }
                0xA0 => (0..8).fold(0, |all, n| all | (self.pwm[n].control & 1) << n),
                0xA4..=0xAC => self.wraps[(offset as usize - 0xA4) / 4],
                0xB0 => self.wraps[0] & self.wraps[1] | self.wraps[2],
                _ => 0,
            },
            TIMER => match offset {
                0x08 => self.latched,
                0x24 => (self.micros >> 32) as u32,
                0x0C | 0x28 => self.micros as u32,
                0x10..=0x1C => self.alarms[(offset as usize - 0x10) / 4],
                0x20 => self.armed,
                0x34..=0x3C => self.alarm_bits[(offset as usize - 0x34) / 4],
                0x40 => self.alarm_bits[0] & self.alarm_bits[1] | self.alarm_bits[2],
                _ => self.kept_or(addr, 0),
            },
            WATCHDOG => match offset {
                0x00 => self.watchdog.control | self.watchdog.left & 0xFF_FFFF,
                0x08 => self.watchdog.reason,
                0x0C..=0x28 => self.watchdog.kept[(offset as usize - 0xC) / 4],
                0x2C => self.watchdog.tick & 0x3FF | (self.watchdog.tick >> 9 & 1) << 10,
                _ => 0,
            },
            RTC if offset == 0xC => {
                let val = self.kept_or(addr, 0);
                val & !2 | (val & 1) << 1
            }
            ROSC => match offset {
                0x18 => 0x8000_1000,
                0x1C => self.random & 1,
                _ => self.kept_or(addr, 0),
            },
            0x4000_0000 => match offset {
                0 => 0x2000_2927,
                4 => 2,
                _ => 0,
            },
            // The counters of the bus count nothing until they are told what.
            0x4003_0000 if matches!(offset, 0x0C | 0x14 | 0x1C | 0x24) => self.kept_or(addr, 0x1F),
            0x4006_4000 if offset == 0 => self.kept_or(addr, 0xB1) | 1 << 12,
            _ => self.look_wide(addr),
        }
    }

    /// The parts with more registers than those before.
    fn look_wide(&self, addr: u32) -> u32 {
        match addr {
            0x5000_0000..=0x5000_0FFF => self.look_dma(addr & 0xFFF),
            0x5010_0000..=0x5010_0FFF => {
                let at = (addr & 0xFFC) as usize;
                let b = &self.usb_memory[at..at + 4];
                u32::from_le_bytes([b[0], b[1], b[2], b[3]])
            }
            0x5020_0000..=0x5020_0FFF => self.pio[0].look(addr & 0xFFF),
            0x5030_0000..=0x5030_0FFF => self.pio[1].look(addr & 0xFFF),
            0x1400_0008 => 3,
            0x1800_0028 => 6 | u32::from(!self.flash_answer.is_empty()) << 3,
            0x1800_0060..=0x1800_00EC => self.flash_answer.front().copied().unwrap_or(0).into(),
            _ => self.kept_or(addr, 0),
        }
    }

    pub fn read(&mut self, addr: u32) -> u32 {
        if addr >= SIO {
            return self.read_sio(addr & 0x1FF);
        }
        let addr = plain(addr);
        let (part, offset) = (addr & !0x3FFF, addr & 0xFFF);
        match part {
            I2C0 | I2C1 => {
                return self.i2c[usize::from(part == I2C1)].read(offset & 0xFC);
            }
            PIO0 | PIO1 => return self.pio[usize::from(part == PIO1)].read(offset),
            _ => {}
        }
        let val = self.look(addr);
        match (part, offset) {
            (UART0 | UART1, 0) => {
                let s = &mut self.serial[usize::from(part == UART1)];
                s.received.pop_front();
                s.quiet = false;
                s.quiet_for = 0;
            }
            (SPI0 | SPI1, 8) => {
                self.spi[usize::from(part == SPI1)].received.pop_front();
            }
            (ADC, 0xC) if self.converter.queue.pop_front().is_none() => {
                self.converter.lost |= 1 << 10;
            }
            (TIMER, 0xC) => self.latched = (self.micros >> 32) as u32,
            (ROSC, 0x1C) => {
                let r = &mut self.random;
                *r ^= *r << 13;
                *r ^= *r >> 17;
                *r ^= *r << 5;
            }
            (FLASH_BUS, 0x60..=0xEC) => {
                self.flash_answer.pop_front();
            }
            (RTC, 0x18 | 0x1C) => {
                self.missing.insert("The clock for date and time");
            }
            _ => {}
        }
        val
    }

    /// `val` as the whole word, which is how the chip sees parts of one too.
    pub fn write(&mut self, addr: u32, val: u32, wires: &Wires) {
        if addr >= SIO {
            self.write_sio(addr & 0x1FF, val);
            return;
        }
        let at = plain(addr);
        let val = if matches!(addr >> 28, 4 | 5) {
            match addr >> 12 & 3 {
                0 => val,
                1 => self.look(at) ^ val,
                2 => self.look(at) | val,
                _ => self.look(at) & !val,
            }
        } else {
            val
        };
        self.write_register(at, val);
        // Its pins may be others now.
        self.read_pins(wires);
    }

    fn keep(&mut self, addr: u32, val: u32) {
        Arc::make_mut(&mut self.kept).insert(addr, val);
    }

    #[allow(clippy::too_many_lines)]
    fn write_register(&mut self, addr: u32, val: u32) {
        let (part, offset) = (addr & !0x3FFF, addr & 0xFFF);
        match part {
            XIP_CONTROL if matches!(offset, 0x14 | 0x18) && val != 0 => {
                self.missing.insert("Reading the flash in the background");
            }
            FLASH_BUS if offset == 0x4C && val != 0 => {
                self.missing.insert("Reading the flash in the background");
            }
            RESETS if offset == 0 => {
                let begun = val & !self.resets;
                self.resets = val & 0x01FF_FFFF;
                self.reset_parts(begun);
            }
            IO_BANK => match offset {
                0x00..=0xEC if offset & 4 != 0 => {
                    self.control[offset as usize / 8] = val;
                    if val & 31 == 8 && offset / 8 > 20 {
                        self.missing.insert("Clocks on pins");
                    }
                }
                0xF0..=0xFC => self.edges[(offset as usize - 0xF0) / 4] &= !val,
                0x100..=0x15C => {
                    let at = (offset as usize - 0x100) / 4;
                    match at / 4 % 3 {
                        0 => self.edge_enable[at / 12][at % 4] = val,
                        1 => self.edge_force[at / 12][at % 4] = val,
                        _ => {}
                    }
                }
                _ => self.keep(addr, val),
            },
            PSM if offset == 4 => {
                let off = val >> 16 & 1 != 0;
                if off {
                    self.park_second();
                } else if self.kept_or(addr, 0) >> 16 & 1 != 0 {
                    // It begins by saying so.
                    self.mail[0].push_back(0);
                }
                self.keep(addr, val);
            }
            PADS if (4..=0x78).contains(&offset) => self.pads[offset as usize / 4 - 1] = val & 0xFF,
            UART0 | UART1 => {
                let s = &mut self.serial[usize::from(part == UART1)];
                match offset {
                    0x00 => {
                        if s.sends() {
                            if s.line >> 5 & 3 != 3 || s.line & 0xA != 0 {
                                self.missing.insert("UART frames other than 8N1");
                            }
                            s.uart.send(val as u8, s.bit);
                            self.log.push(val as u8);
                        }
                        if s.uart.waiting() > s.level(0) {
                            s.room = false;
                        }
                    }
                    0x24 | 0x28 => {
                        s.divider[usize::from(offset == 0x28)] = val & 0xFFFF;
                        self.settle_clocks();
                    }
                    0x2C => {
                        s.line = val;
                    }
                    0x30 => s.control = val,
                    0x34 => s.levels = val,
                    0x38 => {
                        s.mask = val;
                        // With nothing to send there is room from the start.
                        s.room |= s.uart.waiting() <= s.level(0) && val >> 5 & 1 != 0;
                    }
                    0x44 => {
                        s.room &= val >> 5 & 1 == 0;
                        s.quiet &= val >> 6 & 1 == 0;
                    }
                    _ => self.keep(addr, val),
                }
            }
            SPI0 | SPI1 => {
                let n = usize::from(part == SPI1);
                let s = &mut self.spi[n];
                match offset {
                    0x00 => s.control[0] = val,
                    0x04 => {
                        s.control[1] = val;
                        if val >> 2 & 1 != 0 {
                            self.missing.insert("SPI controlled by another chip");
                        }
                    }
                    0x08 if s.send.len() < 8 => s.send.push_back(val as u16),
                    0x10 => s.divider = val & 0xFE,
                    0x14 => s.mask = val,
                    0x20 => s.lost &= val & 1 == 0,
                    _ => {}
                }
                self.next_on_spi(n);
            }
            I2C0 | I2C1 => {
                if offset == 0 && val >> 6 & 1 == 0 {
                    self.missing.insert("I²C controlled by another chip");
                }
                self.i2c[usize::from(part == I2C1)].write(offset & 0xFC, val);
            }
            ADC => self.write_converter(offset, val),
            PWM => self.write_pwm(offset, val),
            TIMER => match offset {
                0x00 => self.micros = self.micros & 0xFFFF_FFFF | u64::from(val) << 32,
                0x04 => self.micros = self.micros & !0xFFFF_FFFF | u64::from(val),
                0x10..=0x1C => {
                    let n = (offset as usize - 0x10) / 4;
                    self.alarms[n] = val;
                    self.armed |= 1 << n;
                }
                0x20 => self.armed &= !val,
                0x34 => self.alarm_bits[0] &= !val,
                0x38 | 0x3C => self.alarm_bits[(offset as usize - 0x34) / 4] = val & 15,
                _ => self.keep(addr, val),
            },
            WATCHDOG => match offset {
                0x00 => {
                    self.watchdog.control = val & 0x4700_0000;
                    if val >> 31 != 0 {
                        self.watchdog.reason = 2;
                        self.wants_reset = true;
                    }
                }
                0x04 => self.watchdog.left = val & 0xFF_FFFF,
                0x0C..=0x28 => self.watchdog.kept[(offset as usize - 0xC) / 4] = val,
                0x2C => {
                    self.watchdog.tick = val;
                    self.settle_clocks();
                }
                _ => {}
            },
            CLOCKS | XOSC | PLL_SYS | PLL_USB => {
                self.keep(addr, val);
                self.settle_clocks();
            }
            RTC => {
                self.missing.insert("The clock for date and time");
                self.keep(addr, val);
            }
            DMA => self.write_dma(offset, val),
            USB_MEMORY => self.write_usb_memory(addr & 0xFFF, val, 4),
            USB => {
                // It pulls the wire up to be found. Before that a program only switches it off.
                if offset == 0x4C && val >> 16 & 1 != 0 {
                    self.missing.insert("USB");
                }
                self.keep(addr, val);
            }
            PIO0 | PIO1 => {
                let pads = self.inputs;
                self.pio[usize::from(part == PIO1)].write(offset, val, pads);
            }
            FLASH_BUS if (0x60..=0xEC).contains(&offset) => self.ask_flash(val as u8),
            0x4001_8000 => {
                // Its select pin goes up and down here, which begins a new command.
                self.flash_sent.clear();
                self.keep(addr, val);
            }
            _ => self.keep(addr, val),
        }
    }

    pub fn write_usb_memory(&mut self, at: u32, val: u32, width: u32) {
        let (at, width) = (at as usize & 0xFFF, width as usize);
        let bytes = val.to_le_bytes();
        if at + width <= 4096 {
            Arc::make_mut(&mut self.usb_memory)[at..at + width].copy_from_slice(&bytes[..width]);
        }
    }

    /// The flash says which kind it is and its own number. It has nothing else to say.
    fn ask_flash(&mut self, byte: u8) {
        const KIND: [u8; 3] = [0xEF, 0x40, 0x15];
        let at = self.flash_sent.len();
        self.flash_sent.push(byte);
        let answer = match self.flash_sent[0] {
            0x9F if (1..4).contains(&at) => KIND[at - 1],
            0x4B if (5..13).contains(&at) => 0x50 + (at - 5) as u8,
            _ => 0,
        };
        self.flash_answer.push_back(answer);
    }

    fn reset_parts(&mut self, bits: u32) {
        let new = || Self::new(12e6);
        if bits == 0 {
            return;
        }
        let fresh = new();
        let has = |bit: u32| bits >> bit & 1 != 0;
        if has(0) {
            self.converter = fresh.converter;
        }
        if has(2) {
            self.channels = fresh.channels;
            self.ended = 0;
            self.dma_enable = [0; 2];
            self.dma_force = [0; 2];
        }
        for (n, part) in fresh.i2c.into_iter().enumerate() {
            if has(3 + n as u32) {
                self.i2c[n] = part;
            }
        }
        if has(5) {
            self.control = fresh.control;
            self.edges = [0; 4];
            self.edge_enable = [[0; 4]; 2];
            self.edge_force = [[0; 4]; 2];
        }
        if has(8) {
            self.pads = fresh.pads;
        }
        for (n, part) in fresh.pio.into_iter().enumerate() {
            if has(10 + n as u32) {
                self.pio[n] = part;
            }
        }
        if has(14) {
            self.pwm = fresh.pwm;
            self.wraps = [0; 4];
        }
        for (n, part) in fresh.spi.into_iter().enumerate() {
            if has(16 + n as u32) {
                self.spi[n] = part;
            }
        }
        if has(21) {
            self.micros = 0;
            self.armed = 0;
            self.alarm_bits = [0; 3];
        }
        for (n, part) in fresh.serial.into_iter().enumerate() {
            if has(22 + n as u32) {
                self.serial[n] = part;
            }
        }
    }

    fn write_converter(&mut self, offset: u32, val: u32) {
        let one = (96.0 * self.clock_hz / self.converter_hz().max(1.0)).round();
        let c = &mut self.converter;
        match offset {
            0x00 => {
                c.control = val & 0x001F_700B;
                if val & 5 == 5 && c.left == 0 {
                    c.left = one.max(1.0) as u32;
                }
            }
            0x08 => {
                c.queue_control = val & 0x0F00_000F;
                c.lost &= !val;
            }
            0x10 => c.divider = val,
            0x18 => c.enable = val,
            0x1C => c.force = val,
            _ => {}
        }
    }

    fn write_pwm(&mut self, offset: u32, val: u32) {
        match offset {
            0x00..=0x9C => {
                let p = &mut self.pwm[offset as usize / 0x14];
                match offset % 0x14 {
                    0x00 => {
                        p.control = val & 0x3F;
                        if val >> 7 & 1 != 0 {
                            p.advance(1);
                        }
                    }
                    0x04 => p.divider = val & 0xFFF,
                    0x08 => p.count = val & 0xFFFF,
                    0x0C => p.next.0 = val,
                    _ => p.next.1 = val & 0xFFFF,
                }
                // While it stands still there is no next round to wait for.
                if p.control & 1 == 0 {
                    p.round();
                }
            }
            0xA0 => {
                for (n, p) in self.pwm.iter_mut().enumerate() {
                    p.control = p.control & !1 | val >> n & 1;
                }
            }
            0xA4 => self.wraps[0] &= !val,
            0xA8 | 0xAC => self.wraps[(offset as usize - 0xA4) / 4] = val & 0xFF,
            _ => {}
        }
    }

    /// The second processor goes back to waiting in the ROM.
    pub fn park_second(&mut self) {
        self.second_runs = false;
        self.asked.clear();
        self.mail[1].clear();
    }

    /// A word for the other processor. The second one, while it waits in the ROM, repeats what it
    /// is told, and starts after 0, 0, 1 and three words that say how.
    fn send_mail(&mut self, word: u32) {
        let to = 1 - self.core;
        if to == 1 && !self.second_runs {
            self.mail[0].push_back(word);
            let at = self.asked.len();
            if at < 3 && word != [0, 0, 1][at] {
                self.asked.clear();
                return;
            }
            self.asked.push(word);
            if let [_, _, _, vectors, stack, start] = self.asked[..] {
                self.launch = Some([vectors, stack, start]);
                self.second_runs = true;
                self.asked.clear();
            }
        } else if self.mail[to].len() < 8 {
            self.mail[to].push_back(word);
        } else {
            self.mail_lost[self.core] |= 4;
        }
    }

    /// The registers next to the processor.
    fn read_sio(&mut self, offset: u32) -> u32 {
        match offset {
            0x004 => self.inputs,
            // The pins of the flash, all high: nobody holds the BOOTSEL button.
            0x008 => 0x3F,
            0x010 | 0x014 | 0x018 | 0x01C => self.out,
            0x020 | 0x024 | 0x028 | 0x02C => self.enable,
            0x000 => self.core as u32,
            0x050 => {
                let (mine, theirs) = (&self.mail[self.core], &self.mail[1 - self.core]);
                u32::from(!mine.is_empty())
                    | u32::from(theirs.len() < 8) << 1
                    | self.mail_lost[self.core]
            }
            0x058 => {
                let word = self.mail[self.core].pop_front();
                if word.is_none() {
                    self.mail_lost[self.core] |= 8;
                }
                word.unwrap_or(0)
            }
            0x05C => self.locks,
            0x060 | 0x068 => self.divide[self.core][0],
            0x064 | 0x06C => self.divide[self.core][1],
            0x070 => {
                self.divided[self.core] = false;
                self.divide[self.core][2]
            }
            0x074 => self.divide[self.core][3],
            0x078 => 1 | u32::from(self.divided[self.core]) << 1,
            0x080..=0x0FF => {
                self.missing.insert("Interpolators");
                self.kept_or(SIO + offset, 0)
            }
            0x100..=0x17F => {
                let lock = 1 << ((offset - 0x100) / 4);
                let free = self.locks & lock == 0;
                self.locks |= lock;
                if free {
                    lock
                } else {
                    0
                }
            }
            _ => 0,
        }
    }

    fn write_sio(&mut self, offset: u32, val: u32) {
        match offset {
            0x010 => self.out = val,
            0x014 => self.out |= val,
            0x018 => self.out &= !val,
            0x01C => self.out ^= val,
            0x020 => self.enable = val,
            0x024 => self.enable |= val,
            0x028 => self.enable &= !val,
            0x02C => self.enable ^= val,
            0x050 => self.mail_lost[self.core] = 0,
            0x054 => self.send_mail(val),
            0x060..=0x06C => {
                self.divided[self.core] = true;
                let divide = &mut self.divide[self.core];
                divide[usize::from(offset & 4 != 0)] = val;
                let (a, b) = (divide[0], divide[1]);
                let signed = offset & 8 != 0;
                (divide[2], divide[3]) = match (signed, b) {
                    (false, 0) => (u32::MAX, a),
                    (true, 0) => (if a >> 31 != 0 { 1 } else { u32::MAX }, a),
                    (false, _) => (a / b, a % b),
                    (true, _) => {
                        let (a, b) = (a as i32, b as i32);
                        (a.wrapping_div(b) as u32, a.wrapping_rem(b) as u32)
                    }
                };
            }
            0x070 | 0x074 => {
                self.divide[self.core][2 + usize::from(offset == 0x074)] = val;
                self.divided[self.core] = true;
            }
            0x080..=0x0FF => {
                self.missing.insert("Interpolators");
                self.keep(SIO + offset, val);
            }
            0x100..=0x17F => self.locks &= !(1 << ((offset - 0x100) / 4)),
            _ => {}
        }
    }
}
