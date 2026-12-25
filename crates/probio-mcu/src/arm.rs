//! A Cortex-M0, M0+, M3 or M4 that runs in step with the circuit, with the peripherals of an STM32F0
//! or STM32G0 (see `stm32`), of an STM32F1 or STM32F4 (see `stm32_classic`) or of an RP2040 (see
//! `rp2040`) around it.
//!
//! Simulated: every instruction of ARMv6-M, and in `thumb2` those of ARMv7-M with signal processing
//! and floating point, interrupts with their priorities, SysTick, the cycle counter, both stacks,
//! sleep, the reset pin and brown-out. What stops a real chip stops this one: an unknown
//! instruction, a jump into nowhere, or on a Cortex-M0 a word read from an odd address.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::too_many_lines
)]

mod thumb2;

use std::collections::HashMap;
use std::sync::Arc;

use crate::avr::{canonical_mcu_pin, McuPinDrive, McuTelemetry, McuVariant};
use crate::ihex::{encode_bytes_to_ihex, parse_ihex_to_bytes, IHexError};
use crate::rp2040::{self, Rp2040};
use crate::rp2040_rom::{self as rom, RomCall};
use crate::stm32::{Peripherals, Wires, PORTS};
use crate::stm32_classic::Classic;
use crate::Crystal;

const SRAM_BASE: u32 = 0x2000_0000;
const SRAM_SIZE: usize = 16 * 1024;
/// The most memory of any chip this stands for.
const MOST_SRAM: usize = 264 * 1024;

const GPIOA_BASE: u32 = 0x4800_0000;
const TIM3_BASE: u32 = 0x4000_0400;
const ADC1_BASE: u32 = 0x4001_2400;
const USART1_BASE: u32 = 0x4001_3800;

/// The flash of an RP2040, and its registers.
const XIP_BASE: u32 = 0x1000_0000;
const XIP_CONTROL: u32 = 0x1400_0000;

/// The memory of an STM32F4 next to its processor.
const NEAR_SRAM: u32 = 0x1000_0000;

const HARD_FAULT: u8 = 3;
const SV_CALL: u8 = 11;
const PEND_SV: u8 = 14;
const SYS_TICK: u8 = 15;

/// The ones of the processor, and up to 96 interrupts.
const EXCEPTIONS: usize = 112;

const PAGE: usize = 1024;

/// The memory, in pages that copies of a chip share until one of them writes to it.
#[derive(Debug, Clone)]
struct Memory(Arc<Vec<Arc<[u8; PAGE]>>>);

impl Memory {
    fn new(size: usize) -> Self {
        let page = Arc::new([0; PAGE]);
        Self(Arc::new(vec![page; size.div_ceil(PAGE)]))
    }

    fn len(&self) -> usize {
        self.0.len() * PAGE
    }

    /// `width` bytes, which never lie in two pages.
    fn read(&self, at: usize, width: usize) -> u32 {
        let from = at % PAGE;
        let bytes = &self.0[at / PAGE][from..from + width];
        bytes.iter().rev().fold(0, |v, b| v << 8 | u32::from(*b))
    }

    fn write(&mut self, at: usize, width: usize, val: u32) {
        let page = Arc::make_mut(&mut Arc::make_mut(&mut self.0)[at / PAGE]);
        let from = at % PAGE;
        page[from..from + width].copy_from_slice(&val.to_le_bytes()[..width]);
    }
}

/// The part of the chip around the processor.
// There are a few of them at most, and copying one is done at every step.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
enum Around {
    Stm32(Peripherals),
    Classic(Box<Classic>),
    Rp2040(Box<Rp2040>),
}

/// The same for either.
macro_rules! either {
    ($of:expr, $p:ident => $do:expr) => {
        match $of {
            Around::Stm32($p) => $do,
            Around::Classic($p) => $do,
            Around::Rp2040($p) => $do,
        }
    };
}

impl Around {
    fn new(variant: McuVariant, clock_hz: f64) -> Self {
        if variant == McuVariant::Rp2040 {
            return Self::Rp2040(Box::new(Rp2040::new(clock_hz)));
        }
        if matches!(variant, McuVariant::Stm32F1 | McuVariant::Stm32F4) {
            let f4 = variant == McuVariant::Stm32F4;
            return Self::Classic(Box::new(Classic::new(f4, clock_hz)));
        }
        let g0 = variant == McuVariant::Stm32G0;
        Self::Stm32(Peripherals::new(g0, clock_hz))
    }

    /// The same after a reset. What it sent and what the program lacks stay.
    fn restarted(&mut self, variant: McuVariant, clock_hz: f64) -> Self {
        match self {
            Self::Stm32(old) => {
                let mut new = Peripherals::new(variant == McuVariant::Stm32G0, clock_hz);
                std::mem::swap(&mut new.log, &mut old.log);
                std::mem::swap(&mut new.typed, &mut old.typed);
                std::mem::swap(&mut new.missing, &mut old.missing);
                Self::Stm32(new)
            }
            Self::Classic(old) => Self::Classic(Box::new(old.restarted(clock_hz))),
            Self::Rp2040(old) => {
                let mut new = old.restarted();
                std::mem::swap(&mut new.log, &mut old.log);
                std::mem::swap(&mut new.typed, &mut old.typed);
                std::mem::swap(&mut new.missing, &mut old.missing);
                Self::Rp2040(Box::new(new))
            }
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Stm32(p) => p.log.text(),
            Self::Classic(p) => p.text(),
            Self::Rp2040(p) => p.log.text(),
        }
    }

    /// Something runs and needs its ticks.
    fn is_busy(&self) -> bool {
        match self {
            Self::Stm32(p) => p.busy,
            Self::Classic(_) | Self::Rp2040(_) => true,
        }
    }

    /// For so many cycles nothing happens but that time passes.
    fn quiet_for(&self) -> u32 {
        match self {
            Self::Stm32(p) if p.busy => 4,
            Self::Stm32(_) => 1 << 24,
            Self::Classic(p) => p.quiet_for(),
            Self::Rp2040(p) => p.quiet_for(),
        }
    }

    /// Pins may change from one cycle to the next.
    fn is_fast(&self) -> bool {
        match self {
            Self::Stm32(p) => p.spi_is_busy(),
            Self::Classic(p) => p.is_fast(),
            Self::Rp2040(p) => p.is_fast(),
        }
    }

    fn drive(&self, port: usize, bit: u32, wires: &Wires) -> McuPinDrive {
        match self {
            Self::Stm32(p) => p.drive(port, bit, wires),
            Self::Classic(p) => p.drive(port, bit, wires),
            Self::Rp2040(p) => p.drive(port as u32 * 16 + bit, wires),
        }
    }
}

/// What a processor has of its own. An RP2040 has two of them.
#[derive(Debug, Clone)]
struct Cpu {
    regs: [u32; 16],
    flag_n: bool,
    flag_z: bool,
    flag_c: bool,
    flag_v: bool,
    primask: bool,
    /// `CONTROL`: bit 1 is set while the process stack is in use.
    control: u32,
    /// The stack pointer that is not in use.
    other_sp: u32,
    /// Exceptions that run, the innermost last.
    active: Vec<u8>,
    /// Exceptions that wait to run, by their number.
    pending: u128,
    /// The interrupts that are switched on, by their number.
    enabled: u128,
    /// Interrupts as the peripherals ask for them, to see what is new.
    asked: u128,
    priorities: [u8; EXCEPTIONS],
    /// Which bits of a priority only choose among those that wait.
    grouping: u32,
    /// Interrupts with this priority or a lower one are held back, if it is not 0.
    base_priority: u8,
    vectors: u32,
    /// Control, reload value and count of `SysTick`.
    systick: [u32; 3],
    sleeping: bool,
    /// It sleeps until an event, not only until an interrupt.
    for_event: bool,
    /// `SEV`, or an interrupt, happened since the last `WFE`.
    event: bool,
    /// Its program came to an end.
    ended: bool,
    /// The conditions for the next instructions.
    it: u8,
    /// What signal instructions leave behind.
    greater: u32,
    saturated: bool,
    /// It read something to change it, and nothing came between.
    exclusive: bool,
    float: [u32; 32],
    fpscr: u32,
    coprocessors: u32,
}

impl Default for Cpu {
    fn default() -> Self {
        Self {
            regs: [0; 16],
            flag_n: false,
            flag_z: false,
            flag_c: false,
            flag_v: false,
            primask: false,
            control: 0,
            other_sp: 0,
            active: Vec::new(),
            pending: 0,
            enabled: 0,
            asked: 0,
            priorities: [0; EXCEPTIONS],
            grouping: 0,
            base_priority: 0,
            vectors: 0,
            systick: [0; 3],
            sleeping: false,
            for_event: false,
            event: false,
            ended: false,
            it: 0,
            greater: 0,
            saturated: false,
            exclusive: false,
            float: [0; 32],
            fpscr: 0,
            coprocessors: 0,
        }
    }
}

impl Cpu {
    /// It has something to do, or soon will.
    const fn is_awake(&self) -> bool {
        let waits = self.sleeping && !(self.for_event && self.event) && self.pending == 0;
        !waits && !self.ended
    }
}

/// A Cortex-M0 or M0+.
#[derive(Debug, Clone)]
pub struct ArmM0Mcu {
    pub variant: McuVariant,
    pub f_cpu_hz: f64,
    flash_base: u32,
    flash: Arc<[u8]>,
    sram: Memory,
    /// Memory of an STM32F4 that only its processor reaches.
    near: Memory,
    /// It understands ARMv7-M. A Cortex-M4 also calculates with floating point.
    is_m3: bool,
    /// What the BOOT0 pin of an STM32 gets, which it looks at once after a reset.
    boot0: f64,
    starting: bool,
    pub(crate) crystal: Crystal,
    /// The cycle in which the cycle counter was at 0.
    counted_from: u64,
    cpu: Cpu,
    /// The second processor of an RP2040 while it runs, and what is left of its last instruction.
    second: Option<(Box<Cpu>, u32)>,
    /// The second processor woke the first.
    signalled: bool,
    fault: Option<String>,
    cycles: u64,
    /// How fast it runs now, and the time and cycle since which it does.
    clock_hz: f64,
    clock_since: (f64, u64),
    held_cycles: u64,
    /// Cycles of the last instruction that have not passed yet.
    owed: u32,
    /// Cycles that have passed but not for the parts around the processor, and how many may.
    behind: u32,
    calm: u32,
    sim_time_s: f64,
    io: Around,
    wires: Wires,
    in_brownout_reset: bool,
    in_pin_reset: bool,
}

impl ArmM0Mcu {
    /// Construct a new ARM Cortex-M0/M0+ core from an Intel HEX image.
    pub fn from_ihex(
        variant: McuVariant,
        f_cpu_hz: f64,
        hex_text: &str,
    ) -> Result<Self, IHexError> {
        let (base, bytes) = parse_ihex_to_bytes(hex_text, variant.max_flash_bytes())?;
        Ok(Self::from_flash_bytes(variant, f_cpu_hz, base, bytes))
    }

    /// Construct a new ARM Cortex-M0/M0+ core directly from raw Flash bytes and load base address.
    #[must_use]
    pub fn from_flash_bytes(
        variant: McuVariant,
        f_cpu_hz: f64,
        flash_base: u32,
        flash_bytes: Vec<u8>,
    ) -> Self {
        let f_cpu_hz = f_cpu_hz.clamp(1e3, 64e6);
        let mut mcu = Self {
            variant,
            f_cpu_hz,
            flash_base,
            flash: Arc::from(flash_bytes.into_boxed_slice()),
            sram: Memory::new(0),
            near: Memory::new(0),
            is_m3: matches!(variant, McuVariant::Stm32F1 | McuVariant::Stm32F4),
            counted_from: 0,
            cpu: Cpu::default(),
            second: None,
            signalled: false,
            fault: None,
            cycles: 0,
            clock_hz: f_cpu_hz,
            clock_since: (0.0, 0),
            held_cycles: 0,
            owed: 0,
            behind: 0,
            calm: 0,
            sim_time_s: 0.0,
            io: Around::new(variant, f_cpu_hz),
            wires: Wires {
                vdd: variant.nominal_vdd_v(),
                ..Wires::default()
            },
            in_brownout_reset: false,
            in_pin_reset: false,
            boot0: 0.0,
            starting: true,
            crystal: Crystal::Unknown,
        };
        mcu.reset();
        mcu
    }

    pub fn reset(&mut self) {
        self.io = self.io.restarted(self.variant, self.f_cpu_hz);
        self.cpu = Cpu::default();
        self.second = None;
        self.fault = None;
        self.starting = true;

        self.cpu.vectors = self.find_vectors();
        let stack = self.read_flash_u32(self.cpu.vectors);
        let start = self.read_flash_u32(self.cpu.vectors.wrapping_add(4));
        // A program puts its stack at the end of the memory, which tells how much there is.
        let size = stack.wrapping_sub(SRAM_BASE) as usize;
        let least = match self.variant {
            McuVariant::Rp2040 => MOST_SRAM,
            McuVariant::Stm32F1 => 20 * 1024,
            McuVariant::Stm32F4 => 64 * 1024,
            _ => SRAM_SIZE,
        };
        let near = stack >> 16 == NEAR_SRAM >> 16;
        let size = if near { 128 * 1024 } else { size };
        let size = if size <= MOST_SRAM { size } else { 0 }.max(least);
        if self.variant == McuVariant::Stm32F4 {
            self.near = Memory::new(64 * 1024);
        }
        self.sram = Memory::new(size);
        self.cpu.regs[13] = if stack == 0 || stack == u32::MAX {
            SRAM_BASE + SRAM_SIZE as u32
        } else {
            stack & !3
        };
        self.cpu.regs[14] = u32::MAX;
        self.cpu.regs[15] = if start == 0 || start == u32::MAX {
            self.flash_base
        } else {
            start & !1
        };
        either!(&mut self.io, p => p.read_pins(&self.wires));
        self.set_clock(match self.variant {
            McuVariant::Rp2040 => rp2040::ROSC_HZ,
            // The clock inside, until the program chooses another.
            McuVariant::Stm32F1 => 8e6,
            McuVariant::Stm32F4 => 16e6,
            _ => self.f_cpu_hz,
        });
    }

    const fn has_float(&self) -> bool {
        matches!(self.variant, McuVariant::Stm32F4)
    }

    const fn is_rp2040(&self) -> bool {
        matches!(self.variant, McuVariant::Rp2040)
    }

    /// Go on at another speed, from this cycle on.
    fn set_clock(&mut self, hz: f64) {
        let most = match self.variant {
            McuVariant::Rp2040 => 420e6,
            McuVariant::Stm32F1 | McuVariant::Stm32F4 => 250e6,
            _ => 64e6,
        };
        let hz = hz.clamp(1e3, most);
        let (time, cycle) = self.clock_since;
        let now = time + (self.cycles - cycle) as f64 / self.clock_hz;
        self.clock_since = (now, self.cycles);
        self.clock_hz = hz;
        either!(&mut self.io, p => p.set_clock(hz));
    }

    fn cycle_at(&self, time_s: f64) -> u64 {
        let (time, cycle) = self.clock_since;
        cycle + ((time_s - time) * self.clock_hz + 1e-6).floor().max(0.0) as u64
    }

    /// Where the program starts: at the beginning of its flash, or after a boot loader that is not
    /// part of the file.
    fn find_vectors(&self) -> u32 {
        (0..self.flash.len() as u32)
            .step_by(256)
            .map(|at| self.flash_base.wrapping_add(at))
            .find(|&at| {
                let stack = self.read_flash_u32(at);
                let start = self.read_flash_u32(at.wrapping_add(4));
                let near = self.has_float() && stack.wrapping_sub(NEAR_SRAM) <= 1 << 16;
                (near || (SRAM_BASE..=SRAM_BASE + MOST_SRAM as u32).contains(&stack))
                    && start & 1 == 1
                    && (start.wrapping_sub(self.flash_base) as usize) < self.flash.len()
            })
            .unwrap_or(self.flash_base)
    }

    pub fn reset_epoch(&mut self) {
        self.wires = Wires {
            vdd: self.variant.nominal_vdd_v(),
            ..Wires::default()
        };
        self.io = Around::new(self.variant, self.f_cpu_hz);
        self.cycles = 0;
        self.clock_since = (0.0, 0);
        self.reset();
        self.held_cycles = 0;
        self.owed = 0;
        self.behind = 0;
        self.calm = 0;
        self.sim_time_s = 0.0;
        self.in_brownout_reset = false;
        self.in_pin_reset = false;
    }

    pub fn queue_uart_rx(&mut self, bytes: &[u8]) {
        let typed = either!(&mut self.io, p => &mut p.typed);
        typed.extend(bytes);
        typed.truncate(1024);
        if let Around::Stm32(p) = &mut self.io {
            p.busy = true;
        }
    }

    #[must_use]
    pub const fn in_reset(&self) -> bool {
        self.in_brownout_reset || self.in_pin_reset
    }

    #[must_use]
    pub const fn cycles(&self) -> u64 {
        self.cycles
    }

    #[must_use]
    pub fn uart_tx(&self) -> String {
        self.io.text()
    }

    #[must_use]
    pub const fn sim_time_s(&self) -> f64 {
        self.sim_time_s
    }

    /// The port and bit of a pin. An RP2040 has its pins on the first two ports.
    pub(crate) fn port_pin(pin: &str) -> Option<(usize, usize)> {
        if let Some(n) = pin.strip_prefix("GPIO").or_else(|| pin.strip_prefix("GP")) {
            let n: usize = n.parse().ok().filter(|n| *n < 32)?;
            return Some((n / 16, n % 16));
        }
        let rest = pin.strip_prefix('P')?;
        let port = usize::from(rest.bytes().next()?.checked_sub(b'A')?);
        let bit = rest.get(1..)?.parse().ok().filter(|b| *b < 16)?;
        (port < PORTS).then_some((port, bit))
    }

    pub fn set_analog_pin_voltage(&mut self, pin_name: &str, volts: f64) {
        if !volts.is_finite() {
            return;
        }
        let pin = canonical_mcu_pin(pin_name);
        let rail = (self.wires.vdd - self.wires.gnd).max(0.5);
        let level = (volts - self.wires.gnd) / rail;
        match pin.as_str() {
            "VCC" => self.wires.vdd = volts,
            "GND" => self.wires.gnd = volts,
            "AREF" => self.wires.reference = Some(volts),
            "BOOT0" => self.boot0 = volts,
            "NRST" | "RESET" => {
                if level < 0.25 && !self.in_pin_reset {
                    self.in_pin_reset = true;
                    self.reset();
                } else if level > 0.6 {
                    self.in_pin_reset = false;
                }
            }
            _ => {
                let Some((port, bit)) = Self::port_pin(&pin) else {
                    return;
                };
                let mask = 1 << bit;
                self.wires.volts[port][bit] = volts;
                self.wires.known[port] |= mask;
                if level > 0.6 {
                    self.wires.high[port] |= mask;
                } else if level < 0.3 {
                    self.wires.high[port] &= !mask;
                }
            }
        }
        let low = self.wires.vdd - self.wires.gnd < self.variant.bor_threshold_v();
        if low && !self.in_brownout_reset {
            self.reset();
        }
        self.in_brownout_reset = low;
        either!(&mut self.io, p => p.read_pins(&self.wires));
    }

    pub fn advance_to_time(&mut self, target_time_s: f64) {
        if target_time_s <= self.sim_time_s || !target_time_s.is_finite() {
            return;
        }
        self.sim_time_s = target_time_s;
        // The pins may be others than before.
        self.calm = 0;
        let mut target = self.cycle_at(target_time_s);
        let mut clock = self.clock_hz;
        if self.in_reset() {
            // The clock goes on without it. It must not make up for the time once it is let go.
            self.held_cycles += target.saturating_sub(self.cycles);
            self.cycles = self.cycles.max(target);
            return;
        }
        if std::mem::take(&mut self.starting)
            && self.boot0 > self.wires.gnd + 0.5 * (self.wires.vdd - self.wires.gnd)
        {
            self.fault = Some("it runs the loader of its maker, because BOOT0 is high".to_string());
        }
        while self.cycles < target {
            if self.owed == 0 {
                let over = self.fault.is_some() || self.cpu.ended;
                if over || self.cpu.sleeping {
                    self.catch_up();
                }
                self.owed = if over {
                    // The program is over, but a timer still drives its pin.
                    self.calm_for()
                } else {
                    self.step()
                };
                if over || self.cpu.sleeping {
                    // A pin may wake it, and that is only known up to here.
                    self.owed = self.owed.min((target - self.cycles) as u32).max(1);
                }
            }
            // The clock of a fast SPI bus switches more than once in an instruction.
            let cycles = if self.io.is_fast() {
                1
            } else {
                self.owed.min((target - self.cycles) as u32)
            };
            self.owed -= cycles;
            self.cycles += u64::from(cycles);
            self.behind += cycles;
            if self.behind >= self.calm {
                let cycles = self.behind;
                self.catch_up();
                if matches!(self.io, Around::Rp2040(_)) {
                    self.run_second(cycles);
                }
            }
            if self.clock_hz.to_bits() != clock.to_bits() {
                clock = self.clock_hz;
                target = self.cycle_at(target_time_s);
            }
        }
        self.catch_up();
    }

    /// Let the time that has passed pass for the parts around the processor too. That waits until
    /// one of them has something to do, or the program looks at them.
    fn catch_up(&mut self) {
        if self.behind == 0 {
            return;
        }
        let cycles = std::mem::take(&mut self.behind);
        self.tick(cycles);
        self.calm = self.calm_for();
    }

    /// For so many cycles nothing happens around the processor but that time passes.
    fn calm_for(&self) -> u32 {
        let mut quiet = if self.io.is_fast() {
            1
        } else {
            self.io.quiet_for()
        };
        let second = self.second.as_ref().map(|(cpu, _)| &**cpu);
        if second.is_some_and(Cpu::is_awake) {
            // The two see what the other does this late at most, a tenth of a microsecond.
            quiet = quiet.min(16);
        }
        for cpu in std::iter::once(&self.cpu).chain(second) {
            if cpu.systick[0] & 1 != 0 {
                quiet = quiet.min(cpu.systick[2].max(1));
            }
        }
        quiet
    }

    /// Let the second processor of an RP2040 catch up with the first, and start or stop it.
    fn run_second(&mut self, cycles: u32) {
        let Around::Rp2040(p) = &mut self.io else {
            return;
        };
        if p.wants_reset {
            self.reset();
            return;
        }
        if let Some([vectors, stack, start]) = p.launch.take() {
            let mut cpu = Cpu {
                vectors,
                ..Cpu::default()
            };
            cpu.regs[13] = stack & !3;
            cpu.regs[14] = rom::PARKED | 1;
            cpu.regs[15] = start & !1;
            self.second = Some((Box::new(cpu), 0));
        }
        if !p.second_runs {
            self.second = None;
        }
        let Some((mut cpu, mut owed)) = self.second.take() else {
            return;
        };
        p.core = 1;
        std::mem::swap(&mut self.cpu, &mut cpu);
        self.pass_systick(cycles);
        self.look_at_interrupts();
        let mut left = cycles;
        while left > 0 && self.fault.is_none() && !self.cpu.ended {
            if owed == 0 {
                owed = self.step();
                if self.cpu.sleeping {
                    owed = owed.min(left);
                }
            }
            let past = owed.min(left);
            owed -= past;
            left -= past;
        }
        std::mem::swap(&mut self.cpu, &mut cpu);
        self.cpu.event |= std::mem::take(&mut self.signalled);
        self.second = Some((cpu, owed));
        if let Around::Rp2040(p) = &mut self.io {
            p.core = 0;
        }
        self.look_at_interrupts();
    }

    /// Wake whoever waits for an event.
    fn signal(&mut self) {
        self.catch_up();
        self.calm = 0;
        self.cpu.event = true;
        if let Some((other, _)) = &mut self.second {
            other.event = true;
        } else {
            self.signalled = true;
        }
    }

    /// An instruction, or the way into an interrupt.
    fn step(&mut self) -> u32 {
        if self.cpu.pending != 0 {
            if let Some(next) = self.next_exception() {
                self.cpu.sleeping = false;
                self.enter(next);
                return 16;
            }
            // Interrupts that are held back still end a sleep.
            if self.cpu.pending & self.ready_mask() != 0 {
                self.cpu.sleeping = false;
            }
        }
        if self.cpu.sleeping && self.cpu.for_event && self.cpu.event {
            self.cpu.sleeping = false;
            self.cpu.event = false;
        }
        if self.cpu.sleeping {
            return self.calm_for();
        }
        self.step_instruction()
    }

    fn pass_systick(&mut self, cycles: u32) {
        if self.cpu.systick[0] & 1 != 0 {
            let reload = u64::from(self.cpu.systick[1]) + 1;
            let left = u64::from(self.cpu.systick[2]);
            let past = u64::from(cycles);
            if left >= past {
                self.cpu.systick[2] = (left - past) as u32;
                if self.cpu.systick[2] == 0 {
                    self.systick_ended();
                }
            } else {
                // From 0 it starts again, one cycle later.
                if left > 0 {
                    self.systick_ended();
                }
                self.cpu.systick[2] = ((reload - (past - left) % reload) % reload) as u32;
            }
        }
    }

    fn tick(&mut self, cycles: u32) {
        self.pass_systick(cycles);
        if self.io.is_busy() {
            either!(&mut self.io, p => p.tick(cycles, &self.wires));
            for _ in 0..cycles.min(16) {
                let Around::Rp2040(p) = &mut self.io else {
                    break;
                };
                let Some(due) = p.next_move() else {
                    break;
                };
                let val = self.read(due.from, due.bytes);
                let val = match (due.swap, due.bytes) {
                    (true, 2) => u32::from((val as u16).swap_bytes()),
                    (true, 4) => val.swap_bytes(),
                    _ => val,
                };
                self.write(due.to, val, due.bytes);
            }
            // Copying takes some cycles for each piece.
            for _ in 0..(cycles / 4).clamp(1, 16) {
                let Around::Classic(p) = &mut self.io else {
                    break;
                };
                let Some(due) = p.next_move() else {
                    break;
                };
                let val = self.read(due.from, due.width);
                self.write(due.to, val, due.to_width);
            }
            self.look_at_interrupts();
        }
    }

    fn systick_ended(&mut self) {
        self.cpu.systick[0] |= 1 << 16;
        if self.cpu.systick[0] & 2 != 0 {
            self.cpu.pending |= 1 << SYS_TICK;
        }
    }

    fn look_at_interrupts(&mut self) {
        let asked = match &self.io {
            Around::Stm32(p) => p.interrupts().into(),
            Around::Classic(p) => p.interrupts(),
            Around::Rp2040(p) => p.interrupts().into(),
        };
        let running = self
            .cpu
            .active
            .iter()
            .filter(|e| **e >= 16)
            .fold(0_u128, |all, e| all | 1 << (e - 16));
        // One that is still asked for when its handler ends runs again.
        self.cpu.pending |= (asked & (!self.cpu.asked | !running)) << 16;
        self.cpu.asked = asked;
    }

    const fn ready_mask(&self) -> u128 {
        self.cpu.enabled << 16 | 0xFFFF
    }

    fn priority(&self, exception: u8) -> i16 {
        match exception {
            HARD_FAULT => -1,
            _ => i16::from(self.cpu.priorities[usize::from(exception)]),
        }
    }

    /// The part of a priority that decides whether one interrupts another.
    fn rank(&self, priority: i16) -> i16 {
        if priority < 0 {
            return priority;
        }
        priority >> (self.cpu.grouping + 1) << (self.cpu.grouping + 1)
    }

    fn next_exception(&self) -> Option<u8> {
        let mut ready = self.cpu.pending & self.ready_mask();
        if ready == 0 {
            return None;
        }
        let base = self.cpu.base_priority;
        let now = self
            .cpu
            .active
            .iter()
            .map(|e| self.rank(self.priority(*e)))
            .chain(self.cpu.primask.then_some(0))
            .chain((base != 0).then(|| self.rank(base.into())))
            .min()
            .unwrap_or(256);
        let mut first: Option<(i16, u8)> = None;
        while ready != 0 {
            let exception = ready.trailing_zeros() as u8;
            ready &= ready - 1;
            let priority = self.priority(exception);
            if first.map_or(true, |f| priority < f.0) {
                first = Some((priority, exception));
            }
        }
        first
            .filter(|(priority, _)| self.rank(*priority) < now)
            .map(|f| f.1)
    }

    /// The program status: flags, the running exception.
    fn status(&self) -> u32 {
        u32::from(self.cpu.flag_n) << 31
            | u32::from(self.cpu.flag_z) << 30
            | u32::from(self.cpu.flag_c) << 29
            | u32::from(self.cpu.flag_v) << 28
            | u32::from(self.cpu.saturated) << 27
            | self.cpu.greater << 16
            | u32::from(self.cpu.active.last().copied().unwrap_or(0))
    }

    fn set_flags(&mut self, status: u32) {
        self.cpu.flag_n = status >> 31 & 1 != 0;
        self.cpu.flag_z = status >> 30 & 1 != 0;
        self.cpu.flag_c = status >> 29 & 1 != 0;
        self.cpu.flag_v = status >> 28 & 1 != 0;
    }

    fn use_stack(&mut self, process: bool) {
        if (self.cpu.control & 2 != 0) != process {
            self.cpu.control ^= 2;
            std::mem::swap(&mut self.cpu.regs[13], &mut self.cpu.other_sp);
        }
    }

    fn enter(&mut self, exception: u8) {
        self.cpu.pending &= !(1_u128 << exception);
        self.cpu.event = true;
        self.cpu.exclusive = false;
        // With floating point in use, half of its registers are saved too.
        let with_float = self.cpu.control & 4 != 0;
        let size = if with_float { 104 } else { 32 };
        let frame = self.cpu.regs[13].wrapping_sub(size) & !7;
        let padded = self.cpu.regs[13] & 4 != 0;
        let it = u32::from(self.cpu.it);
        let saved = [
            self.cpu.regs[0],
            self.cpu.regs[1],
            self.cpu.regs[2],
            self.cpu.regs[3],
            self.cpu.regs[12],
            self.cpu.regs[14],
            self.cpu.regs[15],
            self.status() | 1 << 24 | u32::from(padded) << 9 | (it & 3) << 25 | (it >> 2) << 10,
        ];
        self.cpu.it = 0;
        for (n, word) in saved.into_iter().enumerate() {
            self.write_u32(frame.wrapping_add(4 * n as u32), word);
        }
        if with_float {
            for n in 0..16 {
                self.write_u32(frame.wrapping_add(32 + 4 * n), self.cpu.float[n as usize]);
            }
            self.write_u32(frame.wrapping_add(96), self.cpu.fpscr);
            self.cpu.control &= !4;
        }
        self.cpu.regs[13] = frame;
        self.cpu.regs[14] = match (self.cpu.active.is_empty(), self.cpu.control & 2 != 0) {
            (false, _) => 0xFFFF_FFF1,
            (true, false) => 0xFFFF_FFF9,
            (true, true) => 0xFFFF_FFFD,
        } & !(u32::from(with_float) << 4);
        self.use_stack(false);
        self.cpu.active.push(exception);
        let handler = self.read_u32(self.cpu.vectors.wrapping_add(4 * u32::from(exception)));
        self.cpu.regs[15] = handler & !1;
        if handler & 1 == 0 || handler == u32::MAX {
            self.stop(&format!("it has no handler for exception {exception}"));
        }
    }

    /// Jump, or return from an interrupt, which is a jump to an address that stands for that.
    fn jump(&mut self, target: u32) {
        if target < 0xFFFF_FFE0 || self.cpu.active.is_empty() {
            self.cpu.regs[15] = target & !1;
            return;
        }
        self.cpu.active.pop();
        self.cpu.event = true;
        self.cpu.exclusive = false;
        self.use_stack(target & 0xF == 0xD);
        let frame = self.cpu.regs[13];
        let mut word = [0; 8];
        for (n, word) in word.iter_mut().enumerate() {
            *word = self.read_u32(frame.wrapping_add(4 * n as u32));
        }
        self.cpu.regs[..4].copy_from_slice(&word[..4]);
        self.cpu.regs[12] = word[4];
        self.cpu.regs[14] = word[5];
        self.cpu.regs[15] = word[6] & !1;
        self.set_flags(word[7]);
        let mut size = 32;
        if self.is_m3 {
            self.cpu.saturated = word[7] >> 27 & 1 != 0;
            self.cpu.greater = word[7] >> 16 & 0xF;
            self.cpu.it = (word[7] >> 25 & 3 | (word[7] >> 10 & 0x3F) << 2) as u8;
            self.cpu.control &= !4;
            if target & 0x10 == 0 {
                for n in 0..16 {
                    self.cpu.float[n as usize] = self.read_u32(frame.wrapping_add(32 + 4 * n));
                }
                self.cpu.fpscr = self.read_u32(frame.wrapping_add(96));
                self.cpu.control |= 4;
                size = 104;
            }
        }
        self.cpu.regs[13] = frame.wrapping_add(size) | (word[7] >> 9 & 1) << 2;
        self.look_at_interrupts();
    }

    /// Something a real chip can't do either. Its handler runs, and in most programs that waits
    /// forever, so the reason is kept.
    fn stop(&mut self, why: &str) {
        if self.fault.is_none() {
            self.fault = Some(format!("{why}, at 0x{:X}", self.cpu.regs[15]));
        }
    }

    #[must_use]
    pub fn pin_drive(&self, pin_name: &str) -> McuPinDrive {
        self.drive_at(Self::port_pin(&canonical_mcu_pin(pin_name)))
    }

    pub(crate) fn drive_at(&self, pin: Option<(usize, usize)>) -> McuPinDrive {
        let nothing = |mode_tag| McuPinDrive {
            voltage_v: self.wires.gnd,
            conductance_s: 1e-7,
            mode_tag,
        };
        if self.in_reset() {
            return nothing("RST");
        }
        pin.map_or_else(
            || nothing("NC"),
            |(port, bit)| self.io.drive(port, bit as u32, &self.wires),
        )
    }

    fn not_simulated(&self) -> Vec<String> {
        either!(&self.io, p => p.missing.iter().map(ToString::to_string).collect())
    }

    #[must_use]
    pub fn telemetry(&self, reference: &str, watched_pins: &[String]) -> McuTelemetry {
        let mut pin_states = HashMap::new();
        for p in watched_pins {
            let up = canonical_mcu_pin(p);
            if matches!(up.as_str(), "VCC" | "GND" | "AREF") {
                continue;
            }
            let d = self.pin_drive(&up);
            pin_states.insert(up, d.mode_tag.to_string());
        }
        let mut registers = HashMap::new();
        registers.insert("PC".to_string(), self.cpu.regs[15]);
        registers.insert("SP".to_string(), self.cpu.regs[13]);
        registers.insert("LR".to_string(), self.cpu.regs[14]);
        for (i, &val) in self.cpu.regs.iter().enumerate().take(8) {
            registers.insert(format!("R{i}"), val);
        }
        McuTelemetry {
            reference: reference.to_string(),
            variant: self.variant.label().to_string(),
            arch: self.variant.arch().label().to_string(),
            f_cpu_hz: self.clock_hz,
            cycles_executed: self.cycles - self.held_cycles,
            pc_word: (self.cpu.regs[15] & !1) / 2,
            vcc_v: self.wires.vdd - self.wires.gnd,
            in_reset: self.in_reset(),
            adc_last: either!(&self.io, p => p.adc_last),
            adc_bits: self.variant.adc_bits(),
            uart_tx: self.io.text(),
            pc_symbol: None,
            pin_states,
            registers,
            moments: Vec::new(),
            moment_count: 0,
            not_simulated: self.not_simulated(),
            mistakes: match &self.io {
                Around::Classic(p) => p.mistakes(self.crystal),
                _ => Vec::new(),
            },
            fault: self.fault.clone(),
        }
    }

    // ---- Memory ----

    fn read_flash_u8(&self, addr: u32) -> u8 {
        let at = |off: u32| self.flash.get(off as usize).copied();
        if self.is_rp2040() {
            return match addr {
                ..rom::SIZE => rom::bytes()[addr as usize],
                // The same flash four times, with and without the cache.
                XIP_BASE..=0x13FF_FFFF => at(addr & 0xFF_FFFF).unwrap_or(0xFF),
                _ => 0,
            };
        }
        if self.is_m3 {
            if let Some(val) = self.engraved(addr & !3) {
                return val.to_le_bytes()[(addr & 3) as usize];
            }
        }
        // The flash is also at 0.
        self.flash_at(addr, 1).map_or(0xFF, |b| b[0])
    }

    /// So many bytes of the flash of an STM32, which is also at 0.
    fn flash_at(&self, addr: u32, count: usize) -> Option<&[u8]> {
        let at = |off: u32| self.flash.get(off as usize..off as usize + count);
        addr.checked_sub(self.flash_base)
            .and_then(at)
            .or_else(|| at(addr))
    }

    /// What the maker wrote into each chip: how much flash it has, its number, how it was measured.
    fn engraved(&self, addr: u32) -> Option<u32> {
        let (number, size) = if self.has_float() {
            (0x1FFF_7A10, 0x1FFF_7A20)
        } else {
            (0x1FFF_F7E8, 0x1FFF_F7E0)
        };
        Some(match addr {
            _ if addr == size => (self.variant.max_flash_bytes() / 1024) as u32 * 0x1_0001,
            _ if (number..number + 12).contains(&addr) => 0x5072_6F62 ^ (addr - number),
            // At 3.3 V: the reference, and the temperature sensor at 30 and 110 °C.
            0x1FFF_7A28 if self.has_float() => 1502 << 16,
            0x1FFF_7A2C if self.has_float() => 0x04AB_03BF,
            _ => return None,
        })
    }

    fn read_flash_u32(&self, addr: u32) -> u32 {
        u32::from_le_bytes([0, 1, 2, 3].map(|n| self.read_flash_u8(addr.wrapping_add(n))))
    }

    fn sram_at(&self, addr: u32, width: u32) -> Option<usize> {
        let off = addr.checked_sub(SRAM_BASE)? as usize;
        (off + width as usize <= self.sram.len()).then_some(off)
    }

    /// An instruction, or None where there is no program.
    fn fetch(&self, addr: u32) -> Option<u16> {
        if let Some(off) = self.sram_at(addr, 2) {
            return Some(self.sram.read(off, 2) as u16);
        }
        if self.is_rp2040() {
            let at = (addr.wrapping_sub(XIP_BASE) & 0xFCFF_FFFF) as usize;
            let bytes = self.flash.get(at..at + 2)?;
            return Some(u16::from_le_bytes([bytes[0], bytes[1]]));
        }
        let bytes = self.flash_at(addr, 2)?;
        Some(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    /// A bit of the memory or of a register that has an address of its own: the word it is in, and
    /// which one it is.
    const fn single_bit(&self, addr: u32) -> Option<(u32, u32)> {
        if !self.is_m3 || !matches!(addr >> 24, 0x22 | 0x23 | 0x42 | 0x43) {
            return None;
        }
        let bit = addr >> 2 & 0x7F_FFFF;
        Some((addr & 0xF000_0000 | bit >> 5 << 2, bit & 31))
    }

    fn near_at(&self, addr: u32, width: u32) -> Option<usize> {
        let off = addr.wrapping_sub(NEAR_SRAM) as usize;
        (self.has_float() && off + width as usize <= self.near.len()).then_some(off)
    }

    fn read(&mut self, addr: u32, width: u32) -> u32 {
        if addr % width != 0 && self.is_m3 && addr < 0x4000_0000 {
            // Several reads for the processor, and not for the program.
            return (0..width)
                .rev()
                .fold(0, |v, n| v << 8 | self.read(addr.wrapping_add(n), 1));
        }
        if addr % width != 0 {
            self.stop(&format!(
                "it read {width} bytes from the odd address 0x{addr:X}"
            ));
            return 0;
        }
        if let Some(off) = self.sram_at(addr, width) {
            return self.sram.read(off, width as usize);
        }
        if self.is_m3 && addr < 0x4000_0000 {
            if let Some(bytes) = self.flash_at(addr, width as usize) {
                return bytes.iter().rev().fold(0, |v, b| v << 8 | u32::from(*b));
            }
            if let Some(off) = self.near_at(addr, width) {
                return self.near.read(off, width as usize);
            }
        }
        if let Some((word, bit)) = self.single_bit(addr) {
            return self.read(word, 4) >> bit & 1;
        }
        if addr >= 0xE000_0000 {
            self.catch_up();
            return self.read_system(addr & !3) >> (8 * (addr & 3));
        }
        if self.is_register(addr) {
            self.catch_up();
            let val = match &mut self.io {
                Around::Stm32(p) => p.read(addr & !3, width),
                Around::Classic(p) => p.read(addr & !3),
                Around::Rp2040(p) => p.read(addr & !3),
            };
            // To read the pins or the time changes nothing.
            let is_look = self.is_rp2040()
                && (addr >> 28 == 0xD && addr & 0x1FF < 0x50 || addr >> 14 == 0x4005_4000 >> 14);
            if !is_look {
                self.calm = 0;
                self.look_at_interrupts();
            }
            return val >> (8 * (addr & 3)) & u32::MAX >> (32 - 8 * width);
        }
        if self.is_rp2040() && (XIP_BASE..XIP_CONTROL).contains(&addr) {
            let at = (addr & 0xFF_FFFF) as usize;
            let bytes = self.flash.get(at..at + width as usize);
            return bytes.map_or(u32::MAX >> (32 - 8 * width), |b| {
                b.iter().rev().fold(0, |v, b| v << 8 | u32::from(*b))
            });
        }
        (0..width).rev().fold(0, |v, n| {
            v << 8 | u32::from(self.read_flash_u8(addr.wrapping_add(n)))
        })
    }

    fn write(&mut self, addr: u32, val: u32, width: u32) {
        if addr % width != 0 && self.is_m3 && addr < 0x4000_0000 {
            for n in 0..width {
                self.write(addr.wrapping_add(n), val >> (8 * n) & 0xFF, 1);
            }
            return;
        }
        if addr % width != 0 {
            self.stop(&format!(
                "it wrote {width} bytes to the odd address 0x{addr:X}"
            ));
            return;
        }
        if let Some(off) = self.sram_at(addr, width) {
            self.sram.write(off, width as usize, val);
        } else if let Some(off) = self.near_at(addr, width) {
            self.near.write(off, width as usize, val);
        } else if let Some((word, bit)) = self.single_bit(addr) {
            let was = self.read(word, 4);
            self.write(word, was & !(1 << bit) | (val & 1) << bit, 4);
        } else if addr >= 0xE000_0000 {
            self.catch_up();
            self.calm = 0;
            let (word, shift) = (addr & !3, 8 * (addr & 3));
            // Priorities can be written one by one.
            let by_byte = matches!(word, 0xE000_E400..=0xE000_E4EF | 0xE000_ED18..=0xE000_ED20);
            let val = if width < 4 && self.is_m3 && by_byte {
                let part = (u32::MAX >> (32 - 8 * width)) << shift;
                self.read_system(word) & !part | val << shift & part
            } else {
                val << shift
            };
            self.write_system(word, val);
        } else if self.is_register(addr) {
            self.catch_up();
            self.calm = 0;
            self.write_register(addr, val, width);
        }
    }

    const fn is_register(&self, addr: u32) -> bool {
        addr >= 0x4000_0000 || self.is_rp2040() && addr >= XIP_CONTROL && addr < SRAM_BASE
    }

    /// A register of a peripheral. Part of one can be written if it is one of a port; others take
    /// what is there.
    fn write_register(&mut self, addr: u32, val: u32, width: u32) {
        let io = match &mut self.io {
            Around::Stm32(io) => io,
            Around::Classic(io) => {
                let (word, shift) = (addr & !3, 8 * (addr & 3));
                let mask = u32::MAX >> (32 - 8 * width);
                let val = (val & mask) << shift;
                let val = if width < 4 && io.is_setting(word) {
                    io.read(word) & !(mask << shift) | val
                } else {
                    val
                };
                io.write(word, val);
                io.read_pins(&self.wires);
                if io.is_clock_control(word) {
                    let hz = io.clock_chosen(self.f_cpu_hz, self.crystal);
                    self.set_clock(hz);
                }
                self.look_at_interrupts();
                return;
            }
            Around::Rp2040(io) => {
                if addr >> 12 == 0x5_0100 {
                    // This is memory, and takes parts of a word.
                    io.write_usb_memory(addr & 0xFFF, val, width);
                    return;
                }
                // A register takes a word, in which a shorter write is repeated.
                let val = match width {
                    1 => (val & 0xFF) * 0x0101_0101,
                    2 => (val & 0xFFFF) * 0x0001_0001,
                    _ => val,
                };
                io.write(addr & !3, val, &self.wires);
                if let Some(hz) = io.clock_chosen() {
                    self.set_clock(hz);
                }
                self.look_at_interrupts();
                return;
            }
        };
        let (word, shift) = (addr & !3, 8 * (addr & 3));
        let is_setting = matches!(word & 0x3FF, 0x00..=0x0C | 0x14 | 0x20 | 0x24)
            && matches!(word >> 24, 0x48 | 0x50);
        let val = if width < 4 && is_setting {
            let part = (u32::MAX >> (32 - 8 * width)) << shift;
            io.read(word, 4) & !part | val << shift & part
        } else {
            val << shift
        };
        io.write(word, val, width);
        io.read_pins(&self.wires);
        if word & !0x3FF == 0x4002_1000 {
            if let Some(hz) = io.clock_chosen(self.f_cpu_hz) {
                self.set_clock(hz);
            }
        }
        self.look_at_interrupts();
    }

    fn read_u8(&mut self, addr: u32) -> u8 {
        self.read(addr, 1) as u8
    }

    fn read_u16(&mut self, addr: u32) -> u16 {
        self.read(addr, 2) as u16
    }

    fn read_u32(&mut self, addr: u32) -> u32 {
        self.read(addr, 4)
    }

    fn write_u8(&mut self, addr: u32, val: u8) {
        self.write(addr, u32::from(val), 1);
    }

    fn write_u16(&mut self, addr: u32, val: u16) {
        self.write(addr, u32::from(val), 2);
    }

    fn write_u32(&mut self, addr: u32, val: u32) {
        self.write(addr, val, 4);
    }

    /// SysTick, the interrupt controller and the system control block.
    fn read_system(&mut self, addr: u32) -> u32 {
        match addr {
            0xE000_E010 => {
                let val = self.cpu.systick[0];
                self.cpu.systick[0] &= !(1 << 16);
                val
            }
            0xE000_E014 => self.cpu.systick[1],
            0xE000_E018 => self.cpu.systick[2],
            0xE000_E100..=0xE000_E108 | 0xE000_E180..=0xE000_E188 => {
                (self.cpu.enabled >> (8 * (addr & 0xF))) as u32
            }
            0xE000_E200..=0xE000_E208 | 0xE000_E280..=0xE000_E288 => {
                (self.cpu.pending >> (16 + 8 * (addr & 0xF))) as u32
            }
            0xE000_E400..=0xE000_E45C => self.read_priorities(16 + addr - 0xE000_E400),
            0xE000_1000 if self.is_m3 => 0x4000_0001,
            0xE000_1004 if self.is_m3 => (self.cycles - self.counted_from) as u32,
            0xE000_ED00 => match self.variant {
                McuVariant::Stm32F1 => 0x411F_C231,
                McuVariant::Stm32F4 => 0x410F_C241,
                _ => 0x410C_C200,
            },
            0xE000_ED88 => self.cpu.coprocessors,
            0xE000_EDFC if self.is_m3 => 1 << 24,
            0xE004_2000 if self.has_float() => 0x1007_6413,
            0xE004_2000 if self.is_m3 => 0x2003_6410,
            0xE000_ED04 => {
                u32::from(self.cpu.active.last().copied().unwrap_or(0))
                    | u32::from(self.cpu.pending >> SYS_TICK & 1 != 0) << 26
                    | u32::from(self.cpu.pending >> PEND_SV & 1 != 0) << 28
            }
            0xE000_ED08 => self.cpu.vectors,
            0xE000_ED0C => 0xFA05_0000 | self.cpu.grouping << 8,
            0xE000_ED18..=0xE000_ED20 => self.read_priorities(addr - 0xE000_ED14),
            _ => 0,
        }
    }

    fn read_priorities(&self, from: u32) -> u32 {
        let from = from as usize;
        u32::from_le_bytes([0, 1, 2, 3].map(|n| self.cpu.priorities[from + n]))
    }

    fn write_system(&mut self, addr: u32, val: u32) {
        match addr {
            0xE000_E010 => self.cpu.systick[0] = self.cpu.systick[0] & 1 << 16 | val & 7,
            0xE000_E014 => self.cpu.systick[1] = val & 0xFF_FFFF,
            0xE000_E018 => {
                self.cpu.systick[2] = 0;
                self.cpu.systick[0] &= !(1 << 16);
            }
            0xE000_E100..=0xE000_E108 => {
                self.cpu.enabled |= u128::from(val) << (8 * (addr & 0xF));
            }
            0xE000_E180..=0xE000_E188 => {
                self.cpu.enabled &= !(u128::from(val) << (8 * (addr & 0xF)));
            }
            0xE000_E200..=0xE000_E208 => {
                self.cpu.pending |= u128::from(val) << (16 + 8 * (addr & 0xF));
            }
            0xE000_E280..=0xE000_E288 => {
                self.cpu.pending &= !(u128::from(val) << (16 + 8 * (addr & 0xF)));
            }
            0xE000_EF00 if self.is_m3 => self.cpu.pending |= 1 << (16 + val.min(95)),
            0xE000_1004 if self.is_m3 => {
                self.counted_from = self.cycles.wrapping_sub(u64::from(val));
            }
            0xE000_ED88 if self.has_float() => self.cpu.coprocessors = val,
            0xE000_E400..=0xE000_E45C => self.write_priorities(16 + addr - 0xE000_E400, val),
            0xE000_ED04 => {
                self.cpu.pending |= u128::from(val >> 28 & 1) << PEND_SV;
                self.cpu.pending |= u128::from(val >> 26 & 1) << SYS_TICK;
                self.cpu.pending &= !(u128::from(val >> 27 & 1) << PEND_SV);
                self.cpu.pending &= !(u128::from(val >> 25 & 1) << SYS_TICK);
            }
            0xE000_ED08 if self.variant != McuVariant::Stm32F0 => self.cpu.vectors = val & !0xFF,
            0xE000_ED0C if val >> 16 == 0x05FA && val & 4 != 0 => self.reset(),
            0xE000_ED0C if val >> 16 == 0x05FA && self.is_m3 => self.cpu.grouping = val >> 8 & 7,
            0xE000_ED18..=0xE000_ED20 => self.write_priorities(addr - 0xE000_ED14, val),
            _ => {}
        }
    }

    fn write_priorities(&mut self, from: u32, val: u32) {
        let from = from as usize;
        // Only the highest bits exist.
        let bits = if self.is_m3 { 0xF0F0_F0F0 } else { 0xC0C0_C0C0 };
        self.cpu.priorities[from..from + 4].copy_from_slice(&(val & bits).to_le_bytes());
    }

    /// `MRS`, `MSR` and the barriers.
    fn system_instruction(&mut self, first: u16, second: u16) -> bool {
        let special = second & 0xFF;
        if first & 0xFFE0 == 0xF3E0 && second & 0xF000 == 0x8000 {
            let process = self.cpu.control & 2 != 0;
            let val = match special {
                0..=3 => self.status() & 0xF80F_0000,
                5 => u32::from(self.cpu.active.last().copied().unwrap_or(0)),
                8 if process => self.cpu.other_sp,
                9 if !process => self.cpu.other_sp,
                8 | 9 => self.cpu.regs[13],
                16 => u32::from(self.cpu.primask),
                17 | 18 => u32::from(self.cpu.base_priority),
                20 => self.cpu.control,
                _ => 0,
            };
            self.cpu.regs[usize::from(second >> 8 & 0xF)] = val;
            return true;
        }
        if first & 0xFFF0 == 0xF380 && second & 0xF300 == 0x8000 {
            let val = self.cpu.regs[usize::from(first & 0xF)];
            let process = self.cpu.control & 2 != 0;
            match special {
                0..=3 => {
                    if second & 0x800 != 0 {
                        self.set_flags(val);
                        self.cpu.saturated = self.is_m3 && val >> 27 & 1 != 0;
                    }
                    if second & 0x400 != 0 {
                        self.cpu.greater = val >> 16 & 0xF;
                    }
                }
                8 if process => self.cpu.other_sp = val & !3,
                9 if !process => self.cpu.other_sp = val & !3,
                8 | 9 => self.cpu.regs[13] = val & !3,
                16 => self.cpu.primask = val & 1 != 0,
                17 if self.is_m3 => self.cpu.base_priority = val as u8 & 0xF0,
                18 if self.is_m3 => {
                    // This only holds back more than before.
                    let (new, old) = (val as u8 & 0xF0, self.cpu.base_priority);
                    if new != 0 && (old == 0 || new < old) {
                        self.cpu.base_priority = new;
                    }
                }
                20 if self.cpu.active.is_empty() => {
                    self.use_stack(val & 2 != 0);
                    self.cpu.control = self.cpu.control & 6 | val & 1;
                }
                _ => {}
            }
            return true;
        }
        if self.is_m3 && first == 0xF3BF && second == 0x8F2F {
            self.cpu.exclusive = false;
            return true;
        }
        if self.is_m3 && first == 0xF3AF && second & 0xFF00 == 0x8000 {
            self.cpu.sleeping |= second == 0x8003;
            self.cpu.for_event = false;
            return true;
        }
        // DSB, DMB and ISB have nothing to wait for.
        first == 0xF3BF && second & 0xFFC0 == 0x8F40
    }

    // ---- ARMv6-M Flag Helpers & Instruction Execution ----

    fn set_nz(&mut self, val: u32) {
        self.cpu.flag_n = (val & 0x8000_0000) != 0;
        self.cpu.flag_z = val == 0;
    }

    fn add_with_carry(&mut self, a: u32, b: u32, carry_in: bool) -> u32 {
        let u_sum = u64::from(a) + u64::from(b) + u64::from(carry_in);
        let res = u_sum as u32;
        let s_sum = i64::from(a as i32) + i64::from(b as i32) + i64::from(carry_in);
        self.cpu.flag_c = u_sum > u64::from(u32::MAX);
        self.cpu.flag_v = s_sum != i64::from(res as i32);
        self.set_nz(res);
        res
    }

    fn cond_passed(&self, cond: u16) -> bool {
        match cond & 0xF {
            0x0 => self.cpu.flag_z,                                          // EQ
            0x1 => !self.cpu.flag_z,                                         // NE
            0x2 => self.cpu.flag_c,                                          // CS/HS
            0x3 => !self.cpu.flag_c,                                         // CC/LO
            0x4 => self.cpu.flag_n,                                          // MI
            0x5 => !self.cpu.flag_n,                                         // PL
            0x6 => self.cpu.flag_v,                                          // VS
            0x7 => !self.cpu.flag_v,                                         // VC
            0x8 => self.cpu.flag_c && !self.cpu.flag_z,                      // HI
            0x9 => !self.cpu.flag_c || self.cpu.flag_z,                      // LS
            0xA => self.cpu.flag_n == self.cpu.flag_v,                       // GE
            0xB => self.cpu.flag_n != self.cpu.flag_v,                       // LT
            0xC => !self.cpu.flag_z && (self.cpu.flag_n == self.cpu.flag_v), // GT
            0xD => self.cpu.flag_z || (self.cpu.flag_n != self.cpu.flag_v),  // LE
            _ => true,
        }
    }

    /// A function in the ROM of an RP2040, all at once, and the way back.
    fn call_rom(&mut self, pc: u32) -> u32 {
        let Some(call) = rom::call_at(pc) else {
            self.stop("it jumped to where there is no program");
            return 1;
        };
        let [a, b, c, d] = [
            self.cpu.regs[0],
            self.cpu.regs[1],
            self.cpu.regs[2],
            self.cpu.regs[3],
        ];
        let mut cycles = 20;
        let set = |regs: &mut [u32; 16], vals: &[u32]| regs[..vals.len()].copy_from_slice(vals);
        match call {
            RomCall::Lookup => {
                let mut at = a;
                self.cpu.regs[0] = loop {
                    let name = self.read(at, 2);
                    if name == 0 || at >= rom::SIZE {
                        break 0;
                    }
                    if name == b & 0xFFFF {
                        break self.read(at + 2, 2);
                    }
                    at += 4;
                    cycles += 8;
                };
            }
            RomCall::CountOnes => self.cpu.regs[0] = a.count_ones(),
            RomCall::Reverse => self.cpu.regs[0] = a.reverse_bits(),
            RomCall::LeadingZeros => self.cpu.regs[0] = a.leading_zeros(),
            RomCall::TrailingZeros => self.cpu.regs[0] = a.trailing_zeros(),
            RomCall::Fill | RomCall::Copy => {
                // By words where both ends allow it.
                let by_words = (a | if call == RomCall::Copy { b } else { 0 }) % 4 == 0;
                let mut done = 0;
                while done < c && self.fault.is_none() {
                    let width = if by_words && c - done >= 4 { 4 } else { 1 };
                    let val = if call == RomCall::Copy {
                        self.read(b.wrapping_add(done), width)
                    } else {
                        (b & 0xFF) * 0x0101_0101
                    };
                    self.write(a.wrapping_add(done), val, width);
                    done += width;
                    cycles += 2;
                }
            }
            RomCall::Erase | RomCall::Program => {
                let (at, count) = (a as usize, if call == RomCall::Erase { b } else { c });
                let most = self.variant.max_flash_bytes();
                let end = (at + count as usize).min(most);
                let mut flash = self.flash.to_vec();
                flash.resize(flash.len().max(end), 0xFF);
                for (n, byte) in flash.iter_mut().enumerate().take(end).skip(at) {
                    // Writing only makes zeros of ones.
                    *byte = if call == RomCall::Erase {
                        0xFF
                    } else {
                        *byte & self.read(b.wrapping_add((n - at) as u32), 1) as u8
                    };
                }
                self.flash = Arc::from(flash);
                // 45 ms for a sector and 0.4 ms for a page, as the usual flash takes.
                let seconds = f64::from(count)
                    * if call == RomCall::Erase {
                        11e-6
                    } else {
                        1.6e-6
                    };
                cycles = (seconds * self.clock_hz) as u32;
            }
            RomCall::Nothing => {}
            RomCall::Park => {
                if let Around::Rp2040(p) = &mut self.io {
                    if p.core == 1 {
                        p.park_second();
                    }
                }
                self.cpu.sleeping = true;
                self.cpu.for_event = false;
                self.cpu.regs[14] = pc | 1;
            }
            RomCall::IntoLoader => self.stop("it went into the USB loader, to be given a program"),
            RomCall::Single(offset) | RomCall::Double(offset) => {
                cycles = rom::cost(offset);
                let result = if matches!(call, RomCall::Single(_)) {
                    rom::single_call(offset, [a, b, c, d])
                } else {
                    cycles += cycles / 2;
                    rom::double_call(offset, [a, b, c, d])
                };
                match result {
                    rom::Result::Word(v) => self.cpu.regs[0] = v,
                    rom::Result::Two(v) => set(&mut self.cpu.regs, &v),
                    rom::Result::Four(v) => set(&mut self.cpu.regs, &v),
                    rom::Result::Order(order) => {
                        self.cpu.flag_z = order.is_eq();
                        self.cpu.flag_c = order.is_ge();
                        self.cpu.flag_n = order.is_lt();
                    }
                }
            }
        }
        self.jump(self.cpu.regs[14]);
        cycles
    }

    fn step_instruction(&mut self) -> u32 {
        if !self.is_m3 {
            return self.step_basic();
        }
        let pc = self.cpu.regs[15];
        let Some(insn) = self.fetch(pc) else {
            self.stop("it jumped to where there is no program");
            return 1;
        };
        let is_long = insn >= 0xE800;
        let depends = self.cpu.it & 0xF != 0;
        if !self.condition_holds() {
            self.cpu.regs[15] = pc.wrapping_add(if is_long { 4 } else { 2 });
            return 1;
        }
        if is_long {
            let second = self.fetch(pc.wrapping_add(2)).unwrap_or(0xFFFF);
            self.cpu.regs[15] = pc.wrapping_add(4);
            return self.step_long(pc, insn, second);
        }
        if insn >> 12 == 0xB {
            self.cpu.regs[15] = pc.wrapping_add(2);
            if let Some(cycles) = self.step_short(pc, insn) {
                return cycles;
            }
            self.cpu.regs[15] = pc;
        }
        // Where a condition decides, only comparisons change the flags.
        let compares = insn >> 11 == 5 || matches!(insn >> 6, 0x108 | 0x10A | 0x10B);
        if depends && insn < 0x4400 && !compares {
            let flags = self.status();
            let cycles = self.step_basic();
            self.set_flags(flags);
            return cycles;
        }
        self.step_basic()
    }

    /// An instruction that every Cortex-M has.
    fn step_basic(&mut self) -> u32 {
        let pc = self.cpu.regs[15];
        if pc < rom::SIZE && self.is_rp2040() {
            return self.call_rom(pc);
        }
        let Some(insn) = self.fetch(pc) else {
            self.stop("it jumped to where there is no program");
            return 1;
        };
        let next_pc = pc.wrapping_add(2);
        self.cpu.regs[15] = next_pc;

        // 32-bit Thumb-2 BL (11110 S imm10 / 11 J1 1 J2 imm11)
        if (insn & 0xF800) == 0xF000 {
            let insn2 = self.fetch(next_pc).unwrap_or(0xFFFF);
            self.cpu.regs[15] = next_pc.wrapping_add(2);
            if (insn2 & 0xD000) == 0xD000 {
                let s = u32::from((insn >> 10) & 1);
                let imm10 = u32::from(insn & 0x03FF);
                let j1 = u32::from((insn2 >> 13) & 1);
                let j2 = u32::from((insn2 >> 11) & 1);
                let imm11 = u32::from(insn2 & 0x07FF);
                let i1 = !(j1 ^ s) & 1;
                let i2 = !(j2 ^ s) & 1;
                let mut imm = (s << 24) | (i1 << 23) | (i2 << 22) | (imm10 << 12) | (imm11 << 1);
                if s != 0 {
                    imm |= 0xFE00_0000;
                }
                self.cpu.regs[14] = self.cpu.regs[15] | 1;
                self.cpu.regs[15] = pc.wrapping_add(4).wrapping_add(imm) & !1;
                return 4;
            }
            if !self.system_instruction(insn, insn2) {
                self.cpu.regs[15] = pc;
                self.stop(&format!(
                    "it does not know the instruction 0x{insn:04X}{insn2:04X}"
                ));
            }
            return 4;
        }

        let top3 = insn >> 13;
        match top3 {
            // Shift (imm), Add/Sub (reg/imm3)
            0b000 => {
                let op = (insn >> 11) & 0x3;
                let rd = usize::from(insn & 0x7);
                let rm = usize::from((insn >> 3) & 0x7);
                let imm5 = (insn >> 6) & 0x1F;
                match op {
                    0 => {
                        let v = self.cpu.regs[rm];
                        let res = if imm5 == 0 {
                            v
                        } else {
                            self.cpu.flag_c = ((v >> (32 - imm5)) & 1) != 0;
                            v << imm5
                        };
                        self.cpu.regs[rd] = res;
                        self.set_nz(res);
                    }
                    1 => {
                        let v = self.cpu.regs[rm];
                        let sh = if imm5 == 0 { 32 } else { imm5 };
                        self.cpu.flag_c = ((v >> (sh - 1)) & 1) != 0;
                        let res = if sh == 32 { 0 } else { v >> sh };
                        self.cpu.regs[rd] = res;
                        self.set_nz(res);
                    }
                    2 => {
                        let v = self.cpu.regs[rm] as i32;
                        let sh = if imm5 == 0 { 32 } else { imm5 };
                        self.cpu.flag_c = (((v as u32) >> (sh - 1)) & 1) != 0;
                        let res = if sh == 32 {
                            if v < 0 {
                                !0_u32
                            } else {
                                0
                            }
                        } else {
                            (v >> sh) as u32
                        };
                        self.cpu.regs[rd] = res;
                        self.set_nz(res);
                    }
                    _ => {
                        let sub_op = (insn >> 9) & 0x3;
                        let rn_val = self.cpu.regs[rm];
                        let op2_idx = usize::from((insn >> 6) & 0x7);
                        let res = match sub_op {
                            0 => self.add_with_carry(rn_val, self.cpu.regs[op2_idx], false),
                            1 => self.add_with_carry(rn_val, !self.cpu.regs[op2_idx], true),
                            2 => self.add_with_carry(rn_val, op2_idx as u32, false),
                            _ => self.add_with_carry(rn_val, !(op2_idx as u32), true),
                        };
                        self.cpu.regs[rd] = res;
                    }
                }
                1
            }
            // MOVS / CMP / ADDS / SUBS (imm8)
            0b001 => {
                let op = (insn >> 11) & 0x3;
                let rdn = usize::from((insn >> 8) & 0x7);
                let imm8 = u32::from(insn & 0xFF);
                match op {
                    0 => {
                        self.cpu.regs[rdn] = imm8;
                        self.set_nz(imm8);
                    }
                    1 => {
                        let _ = self.add_with_carry(self.cpu.regs[rdn], !imm8, true);
                    }
                    2 => {
                        let res = self.add_with_carry(self.cpu.regs[rdn], imm8, false);
                        self.cpu.regs[rdn] = res;
                    }
                    _ => {
                        let res = self.add_with_carry(self.cpu.regs[rdn], !imm8, true);
                        self.cpu.regs[rdn] = res;
                    }
                }
                1
            }
            // ALU, High-reg, PC-rel LDR, Reg-offset Load/Store
            0b010 => {
                if (insn & 0xFC00) == 0x4000 {
                    // Data-processing ALU (16 ops)
                    let op = (insn >> 6) & 0xF;
                    let rm = usize::from((insn >> 3) & 0x7);
                    let rdn = usize::from(insn & 0x7);
                    let a = self.cpu.regs[rdn];
                    let b = self.cpu.regs[rm];
                    match op {
                        0x0 => {
                            let r = a & b;
                            self.cpu.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x1 => {
                            let r = a ^ b;
                            self.cpu.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x2 => {
                            let sh = b & 0xFF;
                            let r = if sh == 0 {
                                a
                            } else if sh < 32 {
                                self.cpu.flag_c = ((a >> (32 - sh)) & 1) != 0;
                                a << sh
                            } else if sh == 32 {
                                self.cpu.flag_c = (a & 1) != 0;
                                0
                            } else {
                                self.cpu.flag_c = false;
                                0
                            };
                            self.cpu.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x3 => {
                            let sh = b & 0xFF;
                            let r = if sh == 0 {
                                a
                            } else if sh < 32 {
                                self.cpu.flag_c = ((a >> (sh - 1)) & 1) != 0;
                                a >> sh
                            } else if sh == 32 {
                                self.cpu.flag_c = (a >> 31) != 0;
                                0
                            } else {
                                self.cpu.flag_c = false;
                                0
                            };
                            self.cpu.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x4 => {
                            let sh = b & 0xFF;
                            let sa = a as i32;
                            let r = if sh == 0 {
                                a
                            } else if sh < 32 {
                                self.cpu.flag_c = ((a >> (sh - 1)) & 1) != 0;
                                (sa >> sh) as u32
                            } else {
                                self.cpu.flag_c = sa < 0;
                                if sa < 0 {
                                    !0_u32
                                } else {
                                    0
                                }
                            };
                            self.cpu.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x5 => {
                            let r = self.add_with_carry(a, b, self.cpu.flag_c);
                            self.cpu.regs[rdn] = r;
                        }
                        0x6 => {
                            let r = self.add_with_carry(a, !b, self.cpu.flag_c);
                            self.cpu.regs[rdn] = r;
                        }
                        0x7 => {
                            let sh = b & 0xFF;
                            let r = if sh == 0 {
                                a
                            } else {
                                let rot = sh & 31;
                                let v = a.rotate_right(rot);
                                self.cpu.flag_c = (v >> 31) != 0;
                                v
                            };
                            self.cpu.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x8 => self.set_nz(a & b), // TST
                        0x9 => {
                            let r = self.add_with_carry(!b, 0, true); // RSBS #0
                            self.cpu.regs[rdn] = r;
                        }
                        0xA => {
                            let _ = self.add_with_carry(a, !b, true); // CMP
                        }
                        0xB => {
                            let _ = self.add_with_carry(a, b, false); // CMN
                        }
                        0xC => {
                            let r = a | b;
                            self.cpu.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0xD => {
                            let r = a.wrapping_mul(b);
                            self.cpu.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0xE => {
                            let r = a & !b;
                            self.cpu.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        _ => {
                            let r = !b;
                            self.cpu.regs[rdn] = r;
                            self.set_nz(r);
                        }
                    }
                    1
                } else if (insn & 0xFC00) == 0x4400 {
                    // Special data & BX/BLX
                    let op = (insn >> 8) & 0x3;
                    let rm = usize::from((insn >> 3) & 0xF);
                    let rdn = usize::from(((insn >> 4) & 0x8) | (insn & 0x7));
                    let rm_val = if rm == 15 {
                        pc.wrapping_add(4)
                    } else {
                        self.cpu.regs[rm]
                    };
                    match op {
                        0 => {
                            let base = if rdn == 15 {
                                pc.wrapping_add(4)
                            } else {
                                self.cpu.regs[rdn]
                            };
                            let sum = base.wrapping_add(rm_val);
                            self.cpu.regs[rdn] = if rdn == 15 { sum & !1 } else { sum };
                            if rdn == 15 {
                                3
                            } else {
                                1
                            }
                        }
                        1 => {
                            let _ = self.add_with_carry(self.cpu.regs[rdn], !rm_val, true);
                            1
                        }
                        2 => {
                            self.cpu.regs[rdn] = if rdn == 15 { rm_val & !1 } else { rm_val };
                            if rdn == 15 {
                                3
                            } else {
                                1
                            }
                        }
                        _ => {
                            if (insn & 0x80) != 0 {
                                self.cpu.regs[14] = next_pc | 1; // BLX
                            }
                            self.jump(rm_val);
                            3
                        }
                    }
                } else if (insn & 0xF800) == 0x4800 {
                    // LDR Rt, [PC, #imm8*4]
                    let rt = usize::from((insn >> 8) & 0x7);
                    let imm = u32::from(insn & 0xFF) << 2;
                    let base = pc.wrapping_add(4) & !3;
                    self.cpu.regs[rt] = self.read_u32(base.wrapping_add(imm));
                    2
                } else {
                    // Load/Store register offset (0101)
                    let op = (insn >> 9) & 0x7;
                    let rm = usize::from((insn >> 6) & 0x7);
                    let rn = usize::from((insn >> 3) & 0x7);
                    let rt = usize::from(insn & 0x7);
                    let addr = self.cpu.regs[rn].wrapping_add(self.cpu.regs[rm]);
                    match op {
                        0 => self.write_u32(addr, self.cpu.regs[rt]),
                        1 => self.write_u16(addr, self.cpu.regs[rt] as u16),
                        2 => self.write_u8(addr, self.cpu.regs[rt] as u8),
                        3 => self.cpu.regs[rt] = i32::from(self.read_u8(addr) as i8) as u32,
                        4 => self.cpu.regs[rt] = self.read_u32(addr),
                        5 => self.cpu.regs[rt] = u32::from(self.read_u16(addr)),
                        6 => self.cpu.regs[rt] = u32::from(self.read_u8(addr)),
                        _ => self.cpu.regs[rt] = i32::from(self.read_u16(addr) as i16) as u32,
                    }
                    2
                }
            }
            // Load/Store Word/Byte immediate offset
            0b011 => {
                let is_byte = (insn & 0x1000) != 0;
                let is_load = (insn & 0x0800) != 0;
                let imm5 = u32::from((insn >> 6) & 0x1F);
                let rn = usize::from((insn >> 3) & 0x7);
                let rt = usize::from(insn & 0x7);
                let addr = self.cpu.regs[rn].wrapping_add(if is_byte { imm5 } else { imm5 << 2 });
                match (is_byte, is_load) {
                    (false, false) => self.write_u32(addr, self.cpu.regs[rt]),
                    (false, true) => self.cpu.regs[rt] = self.read_u32(addr),
                    (true, false) => self.write_u8(addr, self.cpu.regs[rt] as u8),
                    (true, true) => self.cpu.regs[rt] = u32::from(self.read_u8(addr)),
                }
                2
            }
            // Halfword Load/Store & SP-relative Load/Store
            0b100 => {
                if (insn & 0x1000) == 0 {
                    let is_load = (insn & 0x0800) != 0;
                    let imm5 = u32::from((insn >> 6) & 0x1F) << 1;
                    let rn = usize::from((insn >> 3) & 0x7);
                    let rt = usize::from(insn & 0x7);
                    let addr = self.cpu.regs[rn].wrapping_add(imm5);
                    if is_load {
                        self.cpu.regs[rt] = u32::from(self.read_u16(addr));
                    } else {
                        self.write_u16(addr, self.cpu.regs[rt] as u16);
                    }
                } else {
                    let is_load = (insn & 0x0800) != 0;
                    let rt = usize::from((insn >> 8) & 0x7);
                    let imm = u32::from(insn & 0xFF) << 2;
                    let addr = self.cpu.regs[13].wrapping_add(imm);
                    if is_load {
                        self.cpu.regs[rt] = self.read_u32(addr);
                    } else {
                        self.write_u32(addr, self.cpu.regs[rt]);
                    }
                }
                2
            }
            // ADR / ADD SP / Misc (PUSH/POP/EXT/REV/CPS)
            0b101 => {
                if (insn & 0x1000) == 0 {
                    let rd = usize::from((insn >> 8) & 0x7);
                    let imm = u32::from(insn & 0xFF) << 2;
                    let base = if (insn & 0x0800) == 0 {
                        pc.wrapping_add(4) & !3
                    } else {
                        self.cpu.regs[13]
                    };
                    self.cpu.regs[rd] = base.wrapping_add(imm);
                    1
                } else {
                    match (insn >> 8) & 0xF {
                        0x0 => {
                            // ADD/SUB SP, #imm7*4
                            let imm = u32::from(insn & 0x7F) << 2;
                            if (insn & 0x80) == 0 {
                                self.cpu.regs[13] = self.cpu.regs[13].wrapping_add(imm);
                            } else {
                                self.cpu.regs[13] = self.cpu.regs[13].wrapping_sub(imm);
                            }
                            1
                        }
                        0x2 => {
                            // SXTH / SXTB / UXTH / UXTB
                            let op = (insn >> 6) & 0x3;
                            let rm = usize::from((insn >> 3) & 0x7);
                            let rd = usize::from(insn & 0x7);
                            let v = self.cpu.regs[rm];
                            self.cpu.regs[rd] = match op {
                                0 => i32::from(v as i16) as u32,
                                1 => i32::from(v as i8) as u32,
                                2 => v & 0xFFFF,
                                _ => v & 0xFF,
                            };
                            1
                        }
                        0x4 | 0x5 => {
                            // PUSH {reglist, LR?}
                            let mut sp = self.cpu.regs[13];
                            let mut count = 0_u32;
                            if (insn & 0x0100) != 0 {
                                sp = sp.wrapping_sub(4);
                                self.write_u32(sp, self.cpu.regs[14]);
                                count += 1;
                            }
                            for r in (0..8).rev() {
                                if (insn & (1 << r)) != 0 {
                                    sp = sp.wrapping_sub(4);
                                    self.write_u32(sp, self.cpu.regs[r]);
                                    count += 1;
                                }
                            }
                            self.cpu.regs[13] = sp;
                            1 + count
                        }
                        0x6 if (insn & 0x00E0) == 0x0060 => {
                            // CPSIE / CPSID
                            self.cpu.primask = (insn & 0x10) != 0;
                            1
                        }
                        0xA => {
                            // REV / REV16 / REVSH
                            let op = (insn >> 6) & 0x3;
                            let rm = usize::from((insn >> 3) & 0x7);
                            let rd = usize::from(insn & 0x7);
                            let v = self.cpu.regs[rm];
                            self.cpu.regs[rd] = match op {
                                0 => v.swap_bytes(),
                                1 => {
                                    let lo = ((v & 0xFFFF) as u16).swap_bytes();
                                    let hi = (((v >> 16) & 0xFFFF) as u16).swap_bytes();
                                    u32::from(lo) | (u32::from(hi) << 16)
                                }
                                _ => i32::from(((v & 0xFFFF) as u16).swap_bytes() as i16) as u32,
                            };
                            1
                        }
                        0xC | 0xD => {
                            // POP {reglist, PC?}
                            let mut sp = self.cpu.regs[13];
                            let mut count = 0_u32;
                            for r in 0..8 {
                                if (insn & (1 << r)) != 0 {
                                    self.cpu.regs[r] = self.read_u32(sp);
                                    sp = sp.wrapping_add(4);
                                    count += 1;
                                }
                            }
                            if (insn & 0x0100) != 0 {
                                let target = self.read_u32(sp);
                                self.cpu.regs[13] = sp.wrapping_add(4);
                                self.jump(target);
                                return 4 + count;
                            }
                            self.cpu.regs[13] = sp;
                            1 + count
                        }
                        0xF if insn == 0xBF30 => {
                            self.cpu.sleeping = true;
                            self.cpu.for_event = false;
                            2
                        }
                        0xF if self.is_rp2040() && matches!(insn, 0xBF20 | 0xBF40) => {
                            if insn == 0xBF40 {
                                self.signal();
                            } else if self.cpu.event {
                                self.cpu.event = false;
                            } else {
                                self.cpu.sleeping = true;
                                self.cpu.for_event = true;
                            }
                            2
                        }
                        // NOP and YIELD, and here also WFE and SEV: a line that only wakes a chip
                        // is not simulated, so a program must not wait for it asleep.
                        0xF if insn.trailing_zeros() >= 4 => 1,
                        // This, over and over, is how a program ends when `main` returns.
                        0xE if self.fetch(next_pc) == Some(0xE7FD) => {
                            self.cpu.regs[15] = pc;
                            self.cpu.ended = true;
                            1
                        }
                        0xE => {
                            self.cpu.regs[15] = pc;
                            self.stop("it stopped at a breakpoint of its own");
                            1
                        }
                        _ => {
                            self.cpu.regs[15] = pc;
                            self.stop(&format!("it does not know the instruction 0x{insn:04X}"));
                            1
                        }
                    }
                }
            }
            // STMIA / LDMIA + Conditional Branch B<cc>
            0b110 => {
                if (insn & 0x1000) == 0 {
                    let is_load = (insn & 0x0800) != 0;
                    let rn = usize::from((insn >> 8) & 0x7);
                    let mut addr = self.cpu.regs[rn];
                    let mut count = 0_u32;
                    for r in 0..8 {
                        if (insn & (1 << r)) != 0 {
                            if is_load {
                                self.cpu.regs[r] = self.read_u32(addr);
                            } else {
                                self.write_u32(addr, self.cpu.regs[r]);
                            }
                            addr = addr.wrapping_add(4);
                            count += 1;
                        }
                    }
                    if !(is_load && (insn & (1 << rn)) != 0) {
                        self.cpu.regs[rn] = addr;
                    }
                    1 + count
                } else {
                    let cond = (insn >> 8) & 0xF;
                    if cond == 0xF {
                        self.cpu.pending |= 1 << SV_CALL;
                        return 1;
                    }
                    if cond == 0xE {
                        self.cpu.regs[15] = pc;
                        self.stop("it gave up: a panic or failed check");
                        return 1;
                    }
                    if cond < 0xE && self.cond_passed(cond) {
                        let imm = i32::from((insn & 0xFF) as i8) << 1;
                        self.cpu.regs[15] = pc.wrapping_add(4).wrapping_add(imm as u32) & !1;
                        3
                    } else {
                        1
                    }
                }
            }
            // Unconditional Branch B (11100)
            _ => {
                if (insn & 0xF800) == 0xE000 {
                    let raw = insn & 0x07FF;
                    let signed = if (raw & 0x0400) != 0 {
                        i32::from(raw) | !0x7FF
                    } else {
                        i32::from(raw)
                    };
                    self.cpu.regs[15] = pc.wrapping_add(4).wrapping_add((signed << 1) as u32) & !1;
                    3
                } else {
                    self.cpu.regs[15] = pc;
                    self.stop(&format!("it does not know the instruction 0x{insn:04X}"));
                    1
                }
            }
        }
    }
}

/// Tiny Thumb-16 assembler helper used to emit 100% genuine ARMv6-M machine code
/// for Probio's built-in STM32F0 / Cortex-M0 closed-loop ADC→PWM + UART + LED firmware.
struct ThumbAsm {
    base: u32,
    bytes: Vec<u8>,
    labels: HashMap<&'static str, u32>,
    branch_fixups: Vec<(usize, &'static str, u16)>,
    lit_fixups: Vec<(usize, u16, u32)>,
}

impl ThumbAsm {
    fn new(base: u32) -> Self {
        Self {
            base,
            bytes: Vec::new(),
            labels: HashMap::new(),
            branch_fixups: Vec::new(),
            lit_fixups: Vec::new(),
        }
    }

    fn pc(&self) -> u32 {
        self.base + self.bytes.len() as u32
    }

    fn emit16(&mut self, w: u16) {
        self.bytes.extend_from_slice(&w.to_le_bytes());
    }

    fn emit32(&mut self, w: u32) {
        self.bytes.extend_from_slice(&w.to_le_bytes());
    }

    fn label(&mut self, name: &'static str) {
        self.labels.insert(name, self.pc());
    }

    fn movs(&mut self, rd: u16, imm8: u8) {
        self.emit16(0x2000 | ((rd & 7) << 8) | u16::from(imm8));
    }

    fn lsrs(&mut self, rd: u16, rm: u16, imm5: u16) {
        self.emit16(0x0800 | ((imm5 & 0x1F) << 6) | ((rm & 7) << 3) | (rd & 7));
    }

    fn str_imm(&mut self, rt: u16, rn: u16, byte_off: u16) {
        self.emit16(0x6000 | (((byte_off >> 2) & 0x1F) << 6) | ((rn & 7) << 3) | (rt & 7));
    }

    fn ldr_imm(&mut self, rt: u16, rn: u16, byte_off: u16) {
        self.emit16(0x6800 | (((byte_off >> 2) & 0x1F) << 6) | ((rn & 7) << 3) | (rt & 7));
    }

    fn tst(&mut self, rn: u16, rm: u16) {
        self.emit16(0x4200 | ((rm & 7) << 3) | (rn & 7));
    }

    fn cmp_reg(&mut self, rn: u16, rm: u16) {
        self.emit16(0x4280 | ((rm & 7) << 3) | (rn & 7));
    }

    fn ldr_lit(&mut self, rt: u16, val: u32) {
        let pos = self.bytes.len();
        self.lit_fixups.push((pos, rt & 7, val));
        self.emit16(0x4800 | ((rt & 7) << 8));
    }

    fn b_cond(&mut self, cond: u16, target: &'static str) {
        let pos = self.bytes.len();
        self.branch_fixups
            .push((pos, target, 0xD000 | ((cond & 0xF) << 8)));
        self.emit16(0xD000);
    }

    fn b(&mut self, target: &'static str) {
        let pos = self.bytes.len();
        self.branch_fixups.push((pos, target, 0xE000));
        self.emit16(0xE000);
    }

    fn finish(mut self) -> Vec<u8> {
        // Align to 4-byte boundary for literal pool
        if self.bytes.len() % 4 != 0 {
            self.emit16(0xBF00); // NOP
        }
        let mut pool_map: HashMap<u32, u32> = HashMap::new();
        for (pos, rt, val) in self.lit_fixups {
            let lit_addr = *pool_map.entry(val).or_insert_with(|| {
                let a = self.base + self.bytes.len() as u32;
                self.bytes.extend_from_slice(&val.to_le_bytes());
                a
            });
            let insn_pc = self.base + pos as u32;
            let aligned_pc = (insn_pc + 4) & !3;
            let imm8 = ((lit_addr - aligned_pc) >> 2) as u16;
            let w = 0x4800 | (rt << 8) | (imm8 & 0xFF);
            self.bytes[pos..pos + 2].copy_from_slice(&w.to_le_bytes());
        }
        for (pos, name, opcode) in self.branch_fixups {
            let target = self.labels[name];
            let insn_pc = self.base + pos as u32;
            let delta_halfwords = (i64::from(target) - i64::from(insn_pc + 4)) / 2;
            let w = if opcode == 0xE000 {
                0xE000 | ((delta_halfwords as u16) & 0x07FF)
            } else {
                opcode | u16::from((delta_halfwords as i8) as u8)
            };
            self.bytes[pos..pos + 2].copy_from_slice(&w.to_le_bytes());
        }
        self.bytes
    }
}

/// The same for an RP2040: GP26 sets the duty of GP16, GP25 (the LED of a Pico) is on while it is
/// over half of the supply, and GP0 says "PICO" and repeats what comes in on GP1.
#[must_use]
pub(crate) fn builtin_rp2040_hex() -> String {
    const CLOCKS: u32 = 0x4000_8000;
    const PIN_FUNCTIONS: u32 = 0x4001_4000;
    const PADS: u32 = 0x4001_C000;
    const CRYSTAL: u32 = 0x4002_4000;
    const UART: u32 = 0x4003_4000;
    const ADC: u32 = 0x4004_C000;
    const PWM: u32 = 0x4005_0000;
    const SIO: u32 = 0xD000_0000;

    let mut a = ThumbAsm::new(XIP_BASE);
    a.emit32(SRAM_BASE + MOST_SRAM as u32);
    for _ in 0..3 {
        a.emit32((XIP_BASE + 0x10) | 1);
    }
    // Everything out of reset.
    a.ldr_lit(0, 0x4000_C000);
    a.movs(1, 0);
    a.str_imm(1, 0, 0);
    // Start the crystal, and run from it: 12 MHz for the core, the UART and the converter.
    a.ldr_lit(0, CRYSTAL);
    a.ldr_lit(1, 0x00FA_BAA0);
    a.str_imm(1, 0, 0);
    a.label("crystal");
    a.ldr_imm(1, 0, 0x04);
    a.lsrs(1, 1, 31);
    a.b_cond(0x0, "crystal");
    a.ldr_lit(0, CLOCKS);
    a.movs(1, 2);
    a.str_imm(1, 0, 0x30);
    a.ldr_lit(1, 1 << 11);
    a.str_imm(1, 0, 0x48);
    a.ldr_lit(1, 1 << 11 | 3 << 5);
    a.str_imm(1, 0, 0x60);
    // GP0 and GP1 to the UART, GP16 to the PWM, GP25 to the program.
    a.ldr_lit(0, PIN_FUNCTIONS);
    a.movs(1, 2);
    a.str_imm(1, 0, 0x04);
    a.str_imm(1, 0, 0x0C);
    a.ldr_lit(0, PIN_FUNCTIONS + 16 * 8);
    a.movs(1, 4);
    a.str_imm(1, 0, 0x04);
    a.movs(1, 5);
    a.str_imm(1, 0, 0x4C);
    // GP26 only for the converter.
    a.ldr_lit(0, PADS);
    a.movs(1, 0x80);
    a.str_imm(1, 0, 0x6C);
    a.ldr_lit(7, SIO);
    a.ldr_lit(1, 1 << 25);
    a.str_imm(1, 7, 0x24);

    a.ldr_lit(2, PWM);
    a.movs(1, 255);
    a.str_imm(1, 2, 0x10);
    a.movs(1, 1);
    a.str_imm(1, 2, 0x00);

    a.ldr_lit(3, UART);
    a.movs(1, 6);
    a.str_imm(1, 3, 0x24);
    a.movs(1, 33);
    a.str_imm(1, 3, 0x28);
    a.movs(1, 0x70);
    a.str_imm(1, 3, 0x2C);
    a.ldr_lit(1, 0x301);
    a.str_imm(1, 3, 0x30);
    for &ch in b"PICO\n" {
        a.movs(1, ch);
        a.str_imm(1, 3, 0x00);
    }

    a.ldr_lit(4, ADC);
    a.movs(1, 1);
    a.str_imm(1, 4, 0x00);

    a.label("loop");
    a.ldr_imm(5, 3, 0x18);
    a.movs(6, 0x10); // nothing came in
    a.tst(5, 6);
    a.b_cond(0x1, "skip_rx");
    a.ldr_imm(5, 3, 0x00);
    a.str_imm(5, 3, 0x00);
    a.label("skip_rx");

    a.movs(1, 0x05);
    a.str_imm(1, 4, 0x00);
    a.label("wait_adc");
    a.ldr_imm(5, 4, 0x00);
    a.lsrs(5, 5, 9); // ready, into the carry
    a.b_cond(0x3, "wait_adc");
    a.ldr_imm(5, 4, 0x04);
    a.lsrs(6, 5, 4);
    a.str_imm(6, 2, 0x0C);

    a.ldr_lit(1, 1 << 25);
    a.ldr_lit(6, 2048);
    a.cmp_reg(5, 6);
    a.b_cond(0x3, "led_off");
    a.str_imm(1, 7, 0x14);
    a.b("loop");
    a.label("led_off");
    a.str_imm(1, 7, 0x18);
    a.b("loop");
    encode_bytes_to_ihex(XIP_BASE, &a.finish())
}

/// The same for an STM32F1 or an STM32F4: PA1 sets the duty of PA6, PA5 is on while it is over half
/// of the supply and so is the LED of a Blue Pill or a Black Pill, from PC13 to the supply, and PA9
/// says "ARM" and repeats what comes in on PA10.
#[must_use]
pub(crate) fn builtin_classic_hex(f4: bool) -> String {
    const TIM3: u32 = 0x4000_0400;
    let one = |f1: u32, of_f4: u32| if f4 { of_f4 } else { f1 };
    let base = 0x0800_0000_u32;
    let mut a = ThumbAsm::new(base);
    a.emit32(SRAM_BASE + 0x2000);
    for _ in 0..3 {
        a.emit32((base + 0x10) | 1);
    }
    let store = |a: &mut ThumbAsm, at: u32, words: &[(u32, u16)]| {
        a.ldr_lit(0, at);
        for &(value, offset) in words {
            a.ldr_lit(1, value);
            a.str_imm(1, 0, offset);
        }
    };
    // The clocks of the parts first, then what the pins do.
    if f4 {
        store(
            &mut a,
            0x4002_3800,
            &[(0b101, 0x30), (1 << 1, 0x40), (1 << 4 | 1 << 8, 0x44)],
        );
        store(&mut a, 0x4002_0800, &[(1 << 26, 0x00)]);
        let functions = [(2 << 24, 0x20), (0x770, 0x24), (0xA828_240C, 0x00)];
        store(&mut a, 0x4002_0000, &functions);
    } else {
        let clocks = 1 << 14 | 1 << 9 | 1 << 4 | 1 << 2;
        store(&mut a, 0x4002_1000, &[(clocks, 0x18), (1 << 1, 0x1C)]);
        store(&mut a, 0x4001_1000, &[(0x4424_4444, 0x04)]);
        store(
            &mut a,
            0x4001_0800,
            &[(0x4B24_4404, 0x00), (0x4444_44B4, 0x04)],
        );
    }
    let pwm = [(0x60, 0x18), (255, 0x2C), (1, 0x20), (1, 0x00)];
    store(&mut a, TIM3, &pwm);
    let usart = one(0x4001_3800, 0x4001_1000);
    store(&mut a, usart, &[(one(69, 139), 0x08), (0x200C, 0x0C)]);
    let adc = one(0x4001_2400, 0x4001_2000);
    store(&mut a, adc, &[(1, 0x34), (1, 0x08)]);

    a.ldr_lit(0, one(0x4001_0800, 0x4002_0000));
    a.ldr_lit(2, TIM3);
    a.ldr_lit(3, usart);
    a.ldr_lit(4, adc);
    a.ldr_lit(7, one(0x4001_1000, 0x4002_0800));
    for (ch, room) in b"ARM\n".iter().zip(["a", "r", "m", "end"]) {
        a.label(room);
        a.ldr_imm(5, 3, 0x00);
        a.movs(6, 0x80);
        a.tst(5, 6);
        a.b_cond(0x0, room);
        a.movs(1, *ch);
        a.str_imm(1, 3, 0x04);
    }

    a.label("loop");
    a.ldr_imm(5, 3, 0x00);
    a.movs(6, 0x20); // something came in
    a.tst(5, 6);
    a.b_cond(0x0, "skip_rx");
    a.ldr_imm(5, 3, 0x04);
    a.str_imm(5, 3, 0x04);
    a.label("skip_rx");

    a.ldr_lit(1, one(1 | 7 << 17 | 1 << 20 | 1 << 22, 1 | 1 << 30));
    a.str_imm(1, 4, 0x08);
    a.label("wait_adc");
    a.ldr_imm(5, 4, 0x00);
    a.movs(6, 0x02); // converted
    a.tst(5, 6);
    a.b_cond(0x0, "wait_adc");
    a.ldr_imm(5, 4, 0x4C);
    a.lsrs(6, 5, 4);
    a.str_imm(6, 2, 0x34);

    let set = if f4 { 0x18 } else { 0x10 };
    a.ldr_lit(6, 2048);
    a.cmp_reg(5, 6);
    a.b_cond(0x3, "led_off");
    a.ldr_lit(1, 1 << 5);
    a.str_imm(1, 0, set);
    a.ldr_lit(1, 1 << 29);
    a.str_imm(1, 7, set);
    a.b("loop");
    a.label("led_off");
    a.ldr_lit(1, 1 << 21);
    a.str_imm(1, 0, set);
    a.ldr_lit(1, 1 << 13);
    a.str_imm(1, 7, set);
    a.b("loop");
    encode_bytes_to_ihex(base, &a.finish())
}

/// Built-in genuine ARMv6-M (Cortex-M0 / STM32F0) machine-code firmware (Intel HEX at `0x0800_0000`):
/// - Configures `GPIOA`: `PA1` analog (`ADC1_IN1`), `PA5` push-pull output (LED),
///   `PA6` alternate-function (`TIM2_CH1` PWM), `PA9` alternate-function (`USART1_TX`).
/// - Configures `TIM2`: `PSC = 0`, `ARR = 255`, `CCR1 = 128`, `CCER = 1`, `CR1 = 1` (62.5 kHz @ 16 MHz).
/// - Configures `USART1`: `BRR = 139` (115200 baud @ 16 MHz), `CR1 = 0x0D` (`UE|RE|TE`),
///   physically transmits `"ARM\n"` over 8N1 `PA9` and echoes interactive RX bytes.
/// - Continuously samples 12-bit `ADC1` on `PA1`, writes `DR >> 4` into `TIM2.CCR1` (closed-loop
///   analog-to-PWM duty control), and drives `PA5` LED HIGH when `V(PA1) >= VDD/2` else LOW.
#[must_use]
pub fn builtin_arm_m0_adc_pwm_hex() -> String {
    let base = 0x0800_0000_u32;
    let mut a = ThumbAsm::new(base);
    // Vector table (16 bytes): [0]=MSP, [1]=Reset_Handler (0x0800_0011), [2]=NMI, [3]=HardFault
    a.emit32(SRAM_BASE + SRAM_SIZE as u32);
    a.emit32((base + 0x10) | 1);
    a.emit32((base + 0x10) | 1);
    a.emit32((base + 0x10) | 1);

    // Reset_Handler @ 0x0800_0010:
    // r0 = GPIOA_BASE, set MODER: PA1=3 (analog), PA5=1 (out), PA6=2 (AF), PA9=2 (AF)
    // = (3<<2) | (1<<10) | (2<<12) | (2<<18) = 0x0008_240C
    // PA6 and PA9 are switched to TIM3 and USART1: 1 in AFRL and AFRH.
    a.ldr_lit(0, GPIOA_BASE);
    a.ldr_lit(1, 1 << 24);
    a.str_imm(1, 0, 0x20);
    a.movs(1, 1 << 4);
    a.str_imm(1, 0, 0x24);
    a.ldr_lit(1, 0x0008_240C);
    a.str_imm(1, 0, 0x00); // GPIOA->MODER

    // r2 = TIM3_BASE: CCMR1=0x60 (PWM), PSC=0, ARR=255, CCR1=128, CCER=1, CR1=1
    a.ldr_lit(2, TIM3_BASE);
    a.movs(1, 0x60);
    a.str_imm(1, 2, 0x18); // CCMR1
    a.movs(1, 0);
    a.str_imm(1, 2, 0x28); // PSC
    a.movs(1, 255);
    a.str_imm(1, 2, 0x2C); // ARR
    a.movs(1, 128);
    a.str_imm(1, 2, 0x34); // CCR1
    a.movs(1, 1);
    a.str_imm(1, 2, 0x20); // CCER
    a.str_imm(1, 2, 0x00); // CR1

    // r3 = USART1_BASE: BRR=139, CR1=0x0D (UE|RE|TE), TX "ARM\n"
    a.ldr_lit(3, USART1_BASE);
    a.movs(1, 139);
    a.str_imm(1, 3, 0x0C); // BRR
    a.movs(1, 0x0D);
    a.str_imm(1, 3, 0x00); // CR1
    for &ch in b"ARM\n" {
        a.movs(1, ch);
        a.str_imm(1, 3, 0x28); // TDR
    }

    // r4 = ADC1_BASE: CHSELR = (1<<1) -> PA1, CR = 1 (ADEN)
    a.ldr_lit(4, ADC1_BASE);
    a.movs(1, 0x02);
    a.str_imm(1, 4, 0x28); // CHSELR = CH1 (PA1)
    a.movs(1, 0x01);
    a.str_imm(1, 4, 0x08); // CR = ADEN

    // Main control loop:
    a.label("loop");
    // Check USART1->ISR bit 5 (RXNE = 0x20); if set, echo RDR -> TDR
    a.ldr_imm(5, 3, 0x1C);
    a.movs(6, 0x20);
    a.tst(5, 6);
    a.b_cond(0x0, "skip_rx"); // BEQ skip_rx
    a.ldr_imm(5, 3, 0x24); // RDR
    a.str_imm(5, 3, 0x28); // TDR
    a.label("skip_rx");

    // Start 12-bit ADC conversion: ADC1->CR = 0x05 (ADEN | ADSTART)
    a.movs(1, 0x05);
    a.str_imm(1, 4, 0x08);
    a.label("wait_adc");
    a.ldr_imm(5, 4, 0x00); // ADC1->ISR
    a.movs(6, 0x04); // EOC
    a.tst(5, 6);
    a.b_cond(0x0, "wait_adc"); // BEQ wait_adc

    // Read 12-bit ADC1->DR (0..4095) into r5; write (r5 >> 4) into TIM3->CCR1
    a.ldr_imm(5, 4, 0x40); // DR
    a.lsrs(6, 5, 4);
    a.str_imm(6, 2, 0x34); // TIM3->CCR1 = duty (0..255)

    // Compare r5 against 2048 (VDD/2): drive PA5 HIGH if >= 2048 else LOW
    a.ldr_lit(6, 2048);
    a.cmp_reg(5, 6);
    a.b_cond(0x3, "led_off"); // BCC (unsigned <) led_off
    a.movs(1, 1 << 5);
    a.str_imm(1, 0, 0x18); // GPIOA->BSRR = (1<<5) set PA5
    a.b("loop");

    a.label("led_off");
    a.movs(1, 1 << 5);
    a.str_imm(1, 0, 0x28); // GPIOA->BRR = (1<<5) clear PA5
    a.b("loop");

    let image = a.finish();
    encode_bytes_to_ihex(base, &image)
}
