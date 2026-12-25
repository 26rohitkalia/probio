//! A RISC-V chip (RV32IMAC) that runs in step with the circuit.
//!
//! Simulated: every instruction, the control registers and traps of machine mode, a timer with its
//! interrupt, sleep, the reset pin and brown-out.
//!
//! RISC-V chips have an instruction set in common, and no peripherals. These are Probio's own, so
//! firmware for a chip from a shop computes here, but does not reach its pins:
//!   - `0x0200_0000`: `MSIP`, `+0x4000` `MTIMECMP`, `+0xBFF8` `MTIME` in clock cycles
//!   - `GPIO` `0x4000_0000`: `DIR`, `OUT`, `IN`, `PULLUP`, `OUT_SET`, `OUT_CLR`
//!   - `PWM` `0x4000_1000`: `CTRL` (1 runs, 2 drives GPIO6), `PSC`, `ARR`, `CNT`, `CCR0`
//!   - `ADC` `0x4000_2000`: `CTRL` (1 starts, 2 done), `CHANNEL` 0 to 7, `DATA`
//!   - `UART` `0x4000_3000`: `CTRL` (1 on), `DIVIDER`, `STATUS` (1 has room, 2 received, 4 sent
//!     everything), `TX`, `RX`, on GPIO9 and GPIO10
//!   - `SPI` `0x4000_4000`: `CTRL` (1 on, 2 idles high, 4 late, bits 8 to 15 half a clock period),
//!     `STATUS` (1 idle), `DATA`, on GPIO5, GPIO7 and GPIO4 (input)
//!   - `I2C` `0x4000_5000`: `CTRL` (1 on, 2 start, 4 stop, 8 read a byte, 16 and more follow),
//!     `STATUS` (1 idle, 2 nobody answered), `DATA`, on GPIO14 (data) and GPIO15 (clock)

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::too_many_lines
)]

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::avr::{adc_code, canonical_mcu_pin, McuPinDrive, McuTelemetry, McuVariant};
use crate::ihex::{encode_bytes_to_ihex, parse_ihex_to_bytes, IHexError};
use crate::serial::{I2c, Log, Spi, Uart};

const SRAM_BASE: u32 = 0x2000_0000;
const SRAM_SIZE: usize = 64 * 1024;

const CLINT_BASE: u32 = 0x0200_0000;
const GPIO_BASE: u32 = 0x4000_0000;
const PWM_BASE: u32 = 0x4000_1000;
const ADC_BASE: u32 = 0x4000_2000;
const UART_BASE: u32 = 0x4000_3000;
const SPI_BASE: u32 = 0x4000_4000;
const I2C_BASE: u32 = 0x4000_5000;

const SOFTWARE: u32 = 1 << 3;
const TIMER: u32 = 1 << 7;
/// Interrupts are on, and whether they were before the trap that runs.
const MIE: u32 = 1 << 3;
const MPIE: u32 = 1 << 7;

#[derive(Debug, Clone, Default)]
struct Gpio {
    dir: u32,
    out: u32,
    inp: u32,
    pullup: u32,
}

#[derive(Debug, Clone)]
struct Pwm {
    ctrl: u32,
    psc: u32,
    arr: u32,
    cnt: u32,
    ccr0: u32,
    waited: u32,
}

impl Default for Pwm {
    fn default() -> Self {
        Self {
            ctrl: 0,
            psc: 0,
            arr: 0xFFFF,
            cnt: 0,
            ccr0: 0,
            waited: 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Adc {
    ctrl: u32,
    ch: u32,
    data: u32,
    left: u32,
}

/// Control registers of machine mode.
#[derive(Debug, Clone, Default)]
struct Control {
    status: u32,
    enabled: u32,
    vector: u32,
    scratch: u32,
    epc: u32,
    cause: u32,
    value: u32,
}

/// An RV32IMAC chip.
#[derive(Debug, Clone)]
pub struct Rv32Mcu {
    pub variant: McuVariant,
    pub f_cpu_hz: f64,
    flash_base: u32,
    flash: Arc<[u8]>,
    /// Shared by copies of the chip until one of them writes to it.
    sram: Arc<Vec<u8>>,
    x: [u32; 32],
    pc: u32,
    lr_reservation: Option<u32>,
    csr: Control,
    software: bool,
    compare: u64,
    /// `MTIME` minus the cycles since the start.
    time_offset: u64,
    sleeping: bool,
    fault: Option<String>,
    cycles: u64,
    held_cycles: u64,
    /// Cycles of the last instruction that have not passed yet.
    owed: u32,
    sim_time_s: f64,
    gpio: Gpio,
    pwm: Pwm,
    adc: Adc,
    uart: Uart,
    uart_ctrl: u32,
    uart_divider: u32,
    typed: VecDeque<u8>,
    last_received: u8,
    log: Log,
    spi: Spi,
    spi_ctrl: u32,
    spi_data: u8,
    i2c: I2c,
    i2c_ctrl: u32,
    i2c_data: u8,
    volts: [f64; 32],
    wired: u32,
    high: u32,
    vcc_v: f64,
    gnd_v: f64,
    aref_v: Option<f64>,
    in_brownout_reset: bool,
    in_pin_reset: bool,
    /// The program used an address where nothing is.
    lost: bool,
}

impl Rv32Mcu {
    /// Construct a new RV32IMAC core from an Intel HEX image.
    pub fn from_ihex(
        variant: McuVariant,
        f_cpu_hz: f64,
        hex_text: &str,
    ) -> Result<Self, IHexError> {
        let (base, bytes) = parse_ihex_to_bytes(hex_text, variant.max_flash_bytes())?;
        Ok(Self::from_flash_bytes(variant, f_cpu_hz, base, bytes))
    }

    /// Construct a new RV32IMAC core directly from raw Flash bytes and load base address.
    #[must_use]
    pub fn from_flash_bytes(
        variant: McuVariant,
        f_cpu_hz: f64,
        flash_base: u32,
        flash_bytes: Vec<u8>,
    ) -> Self {
        let mut mcu = Self {
            variant,
            f_cpu_hz: f_cpu_hz.clamp(1e3, 160e6),
            flash_base,
            flash: Arc::from(flash_bytes.into_boxed_slice()),
            sram: Arc::new(Vec::new()),
            x: [0; 32],
            pc: 0,
            lr_reservation: None,
            csr: Control::default(),
            software: false,
            compare: u64::MAX,
            time_offset: 0,
            sleeping: false,
            fault: None,
            cycles: 0,
            held_cycles: 0,
            owed: 0,
            sim_time_s: 0.0,
            gpio: Gpio::default(),
            pwm: Pwm::default(),
            adc: Adc::default(),
            uart: Uart::default(),
            uart_ctrl: 0,
            uart_divider: 139,
            typed: VecDeque::new(),
            last_received: 0,
            log: Log::default(),
            spi: Spi::default(),
            spi_ctrl: 0,
            spi_data: 0,
            i2c: I2c::default(),
            i2c_ctrl: 0,
            i2c_data: 0,
            volts: [0.0; 32],
            wired: 0,
            high: 0,
            vcc_v: variant.nominal_vdd_v(),
            gnd_v: 0.0,
            aref_v: None,
            in_brownout_reset: false,
            in_pin_reset: false,
            lost: false,
        };
        mcu.reset();
        mcu
    }

    pub fn reset(&mut self) {
        self.sram = Arc::new(vec![0; SRAM_SIZE]);
        self.x.fill(0);
        self.x[2] = SRAM_BASE + SRAM_SIZE as u32; // sp
        self.pc = self.flash_base;
        self.lr_reservation = None;
        self.csr = Control::default();
        self.software = false;
        self.compare = u64::MAX;
        self.time_offset = self.cycles.wrapping_neg();
        self.sleeping = false;
        self.fault = None;
        self.gpio = Gpio::default();
        self.pwm = Pwm::default();
        self.adc = Adc::default();
        self.uart = Uart::default();
        self.uart_ctrl = 0;
        self.uart_divider = 139;
        self.spi = Spi::default();
        self.spi_ctrl = 0;
        self.i2c = I2c::default();
        self.i2c_ctrl = 0;
        self.refresh_gpio_in();
    }

    pub fn reset_epoch(&mut self) {
        self.cycles = 0;
        self.held_cycles = 0;
        self.owed = 0;
        self.typed.clear();
        self.log.clear();
        self.volts = [0.0; 32];
        self.wired = 0;
        self.high = 0;
        self.lost = false;
        self.reset();
        self.sim_time_s = 0.0;
        self.aref_v = None;
        self.in_brownout_reset = false;
        self.in_pin_reset = false;
    }

    pub fn queue_uart_rx(&mut self, bytes: &[u8]) {
        self.typed.extend(bytes);
        self.typed.truncate(1024);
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
        self.log.text()
    }

    #[must_use]
    pub const fn sim_time_s(&self) -> f64 {
        self.sim_time_s
    }

    /// Which GPIO a pin is: `GPIO0` to `31`, `GP0` to `29`, `PA0` to `15` and `PB0` to `15` after them.
    pub(crate) fn gpio_of(pin: &str) -> Option<u32> {
        let number = |rest: &str, most: u32| rest.parse::<u32>().ok().filter(|b| *b < most);
        if let Some(rest) = pin.strip_prefix("GPIO") {
            number(rest, 32)
        } else if let Some(rest) = pin.strip_prefix("GP") {
            number(rest, 30)
        } else if let Some(rest) = pin.strip_prefix("PA") {
            number(rest, 16)
        } else {
            number(pin.strip_prefix("PB")?, 16).map(|b| b + 16)
        }
    }

    pub fn set_analog_pin_voltage(&mut self, pin_name: &str, volts: f64) {
        if !volts.is_finite() {
            return;
        }
        let pin = canonical_mcu_pin(pin_name);
        let level = (volts - self.gnd_v) / (self.vcc_v - self.gnd_v).max(0.5);
        match pin.as_str() {
            "VCC" => self.vcc_v = volts,
            "GND" => self.gnd_v = volts,
            "AREF" => self.aref_v = Some(volts),
            "NRST" | "RESET" => {
                if level < 0.25 && !self.in_pin_reset {
                    self.in_pin_reset = true;
                    self.reset();
                } else if level > 0.6 {
                    self.in_pin_reset = false;
                }
            }
            _ => {
                let Some(bit) = Self::gpio_of(&pin) else {
                    return;
                };
                self.volts[bit as usize] = volts;
                self.wired |= 1 << bit;
                if level > 0.6 {
                    self.high |= 1 << bit;
                } else if level < 0.3 {
                    self.high &= !(1 << bit);
                }
            }
        }
        let low = self.vcc_v - self.gnd_v < self.variant.bor_threshold_v();
        if low && !self.in_brownout_reset {
            self.reset();
        }
        self.in_brownout_reset = low;
        self.refresh_gpio_in();
    }

    fn refresh_gpio_in(&mut self) {
        let g = &mut self.gpio;
        let wire = self.high & self.wired | g.pullup & !self.wired;
        g.inp = g.out & g.dir | wire & !g.dir;
    }

    pub fn advance_to_time(&mut self, target_time_s: f64) {
        if target_time_s <= self.sim_time_s || !target_time_s.is_finite() {
            return;
        }
        self.sim_time_s = target_time_s;
        let target = (target_time_s * self.f_cpu_hz).floor().max(0.0) as u64;
        if self.in_reset() {
            // The clock goes on without it. It must not make up for the time once it is let go.
            self.held_cycles += target.saturating_sub(self.cycles);
            self.cycles = self.cycles.max(target);
            return;
        }
        while self.cycles < target {
            if self.owed == 0 {
                self.owed = if self.fault.is_some() {
                    // The program is over, but the PWM still drives its pin.
                    4
                } else {
                    self.step()
                };
                self.x[0] = 0; // x0 is always 0
            }
            // The clock of a fast SPI bus switches more than once in an instruction.
            let cycles = if self.spi.is_busy() { 1 } else { self.owed };
            self.owed -= cycles;
            self.cycles += u64::from(cycles);
            self.tick_peripherals(cycles);
        }
    }

    // ---- Traps ----

    const fn time(&self) -> u64 {
        self.cycles.wrapping_add(self.time_offset)
    }

    fn pending(&self) -> u32 {
        let timer = if self.time() >= self.compare {
            TIMER
        } else {
            0
        };
        let software = if self.software { SOFTWARE } else { 0 };
        timer | software
    }

    fn step(&mut self) -> u32 {
        if self.csr.enabled != 0 {
            let ready = self.pending() & self.csr.enabled;
            if ready != 0 {
                self.sleeping = false;
                if self.csr.status & MIE != 0 {
                    // The software interrupt goes before the timer.
                    let cause = ready.trailing_zeros();
                    self.trap(1 << 31 | cause, 0);
                    return 4;
                }
            }
        }
        if self.sleeping {
            return 4;
        }
        self.step_instruction()
    }

    /// Go to the handler: for an interrupt, or for something the program did at `pc`.
    fn trap(&mut self, cause: u32, value: u32) {
        let interrupt = cause >> 31 != 0;
        self.csr.epc = self.pc;
        self.csr.cause = cause;
        self.csr.value = value;
        let was_on = self.csr.status & MIE != 0;
        self.csr.status = 0x1800 | if was_on { MPIE } else { 0 };
        let base = self.csr.vector & !3;
        self.pc = if interrupt && self.csr.vector & 3 == 1 {
            base.wrapping_add(4 * (cause & 0x1F))
        } else {
            base
        };
    }

    /// Something the program should not do. Without a handler it is over.
    fn exception(&mut self, pc: u32, cause: u32, value: u32, why: &str) {
        self.pc = pc;
        if self.csr.vector & !3 == 0 {
            self.fault = Some(format!("{why}, at 0x{pc:X}"));
        } else {
            self.trap(cause, value);
        }
    }

    fn read_csr(&self, number: u32) -> u32 {
        match number {
            0x300 => self.csr.status,
            0x301 => 1 << 30 | 1 << 12 | 1 << 8 | 1 << 2 | 1,
            0x304 => self.csr.enabled,
            0x305 => self.csr.vector,
            0x340 => self.csr.scratch,
            0x341 => self.csr.epc,
            0x342 => self.csr.cause,
            0x343 => self.csr.value,
            0x344 => self.pending(),
            0xB00 | 0xB02 | 0xC00 | 0xC02 => self.cycles as u32,
            0xB80 | 0xB82 | 0xC80 | 0xC82 => (self.cycles >> 32) as u32,
            0xC01 => self.time() as u32,
            0xC81 => (self.time() >> 32) as u32,
            _ => 0,
        }
    }

    fn write_csr(&mut self, number: u32, val: u32) {
        match number {
            0x300 => self.csr.status = 0x1800 | val & (MIE | MPIE),
            0x304 => self.csr.enabled = val & (SOFTWARE | TIMER | 1 << 11),
            0x305 => self.csr.vector = val & !2,
            0x340 => self.csr.scratch = val,
            0x341 => self.csr.epc = val & !1,
            0x342 => self.csr.cause = val,
            0x343 => self.csr.value = val,
            _ => {}
        }
    }

    fn exec_system(&mut self, pc: u32, insn: u32) -> u32 {
        let rd = (insn >> 7 & 0x1F) as usize;
        let source = insn >> 15 & 0x1F;
        let number = insn >> 20;
        let funct3 = insn >> 12 & 7;
        match (funct3, insn) {
            (0, 0x0000_0073) => {
                self.exception(pc, 11, 0, "it called for a system it does not have");
            }
            (0, 0x0010_0073) => {
                self.exception(pc, 3, pc, "it stopped at a breakpoint of its own");
            }
            (0, 0x3020_0073) => {
                let was_on = self.csr.status & MPIE != 0;
                self.csr.status = 0x1800 | MPIE | if was_on { MIE } else { 0 };
                self.pc = self.csr.epc;
                return 4;
            }
            (0, 0x1050_0073) => self.sleeping = true,
            (1..=3 | 5..=7, _) => {
                let by = if funct3 < 4 {
                    self.x[source as usize]
                } else {
                    source
                };
                let old = self.read_csr(number);
                match funct3 & 3 {
                    1 => self.write_csr(number, by),
                    2 if source != 0 => self.write_csr(number, old | by),
                    3 if source != 0 => self.write_csr(number, old & !by),
                    _ => {}
                }
                self.x[rd] = old;
            }
            _ => self.exception(pc, 2, insn, "it does not know an instruction"),
        }
        1
    }

    // ---- Pins ----

    #[must_use]
    pub fn pin_drive(&self, pin_name: &str) -> McuPinDrive {
        self.drive_at(Self::gpio_of(&canonical_mcu_pin(pin_name)))
    }

    pub(crate) fn drive_at(&self, gpio: Option<u32>) -> McuPinDrive {
        let pin = |high: bool, conductance_s: f64, mode_tag| McuPinDrive {
            voltage_v: if high { self.vcc_v } else { self.gnd_v },
            conductance_s,
            mode_tag,
        };
        if self.in_reset() {
            return pin(false, 1e-7, "RST");
        }
        let Some(bit) = gpio else {
            return pin(false, 1e-7, "NC");
        };
        let output =
            |high: bool, tags: [&'static str; 2]| pin(high, 1.0 / 30.0, tags[usize::from(high)]);
        let mask = 1 << bit;
        let pulled = self.gpio.pullup & mask != 0;
        let released = |tag| pin(true, if pulled { 1.0 / 40e3 } else { 1e-7 }, tag);
        match bit {
            5 if self.spi_ctrl & 1 != 0 => {
                let rests_high = self.spi_ctrl & 2 != 0;
                output(self.spi.clock() != rests_high, ["SCK·L", "SCK·H"])
            }
            7 if self.spi_ctrl & 1 != 0 => output(self.spi.data(), ["MOSI·L", "MOSI·H"]),
            6 if self.pwm.ctrl & 3 == 3 => output(self.pwm.cnt < self.pwm.ccr0, ["PWM·L", "PWM·H"]),
            9 if self.uart_ctrl & 1 != 0 => output(self.uart.line(), ["TX·L", "TX·H"]),
            14 if self.i2c_ctrl & 1 != 0 => {
                if self.i2c.data_low {
                    pin(false, 1.0 / 35.0, "SDA·L")
                } else {
                    released("SDA·Z")
                }
            }
            15 if self.i2c_ctrl & 1 != 0 => {
                if self.i2c.clock_low {
                    pin(false, 1.0 / 35.0, "SCL·L")
                } else {
                    released("SCL·Z")
                }
            }
            _ if self.gpio.dir & mask != 0 => output(self.gpio.out & mask != 0, ["OUT·L", "OUT·H"]),
            _ if pulled => released("IN·PU"),
            _ => pin(false, 1e-7, "IN·Z"),
        }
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
        registers.insert("PC".to_string(), self.pc);
        registers.insert("SP".to_string(), self.x[2]);
        registers.insert("RA".to_string(), self.x[1]);
        for (i, name) in [
            (5, "T0"),
            (6, "T1"),
            (8, "S0"),
            (10, "A0"),
            (11, "A1"),
            (12, "A2"),
        ] {
            registers.insert(name.to_string(), self.x[i]);
        }
        let lost = "Peripherals at the addresses it uses. Those of RISC-V chips differ, and Probio has its own";
        McuTelemetry {
            reference: reference.to_string(),
            variant: self.variant.label().to_string(),
            arch: self.variant.arch().label().to_string(),
            f_cpu_hz: self.f_cpu_hz,
            cycles_executed: self.cycles - self.held_cycles,
            pc_word: self.pc / 2,
            vcc_v: self.vcc_v - self.gnd_v,
            in_reset: self.in_reset(),
            adc_last: self.adc.data as u16,
            adc_bits: self.variant.adc_bits(),
            uart_tx: self.log.text(),
            pc_symbol: None,
            pin_states,
            registers,
            moments: Vec::new(),
            moment_count: 0,
            not_simulated: self.lost.then(|| lost.to_string()).into_iter().collect(),
            mistakes: Vec::new(),
            fault: self.fault.clone(),
        }
    }

    // ---- Memory ----

    fn sram_at(&self, addr: u32, width: u32) -> Option<usize> {
        let off = addr.checked_sub(SRAM_BASE)? as usize;
        (off + width as usize <= self.sram.len()).then_some(off)
    }

    /// Two bytes of the program, or None where there is none.
    fn fetch(&self, addr: u32) -> Option<u16> {
        let at = |bytes: &[u8], off: usize| {
            Some(u16::from_le_bytes([*bytes.get(off)?, *bytes.get(off + 1)?]))
        };
        if let Some(off) = self.sram_at(addr, 2) {
            return at(&self.sram, off);
        }
        at(&self.flash, addr.checked_sub(self.flash_base)? as usize)
    }

    fn read(&mut self, addr: u32, width: u32) -> u32 {
        let value = |bytes: &[u8]| bytes.iter().rev().fold(0, |v, b| v << 8 | u32::from(*b));
        if let Some(off) = self.sram_at(addr, width) {
            return value(&self.sram[off..off + width as usize]);
        }
        let off = addr.wrapping_sub(self.flash_base) as usize;
        if let Some(bytes) = self.flash.get(off..off.saturating_add(width as usize)) {
            return value(bytes);
        }
        self.read_mmio(addr & !3) >> (8 * (addr & 3))
    }

    fn write(&mut self, addr: u32, val: u32, width: u32) {
        if let Some(off) = self.sram_at(addr, width) {
            Arc::make_mut(&mut self.sram)[off..off + width as usize]
                .copy_from_slice(&val.to_le_bytes()[..width as usize]);
        } else {
            self.write_mmio(addr & !3, val << (8 * (addr & 3)));
        }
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

    fn read_mmio(&mut self, addr: u32) -> u32 {
        let offset = addr & 0xFFF;
        match addr & !0xFFF {
            _ if addr == CLINT_BASE => u32::from(self.software),
            _ if addr == CLINT_BASE + 0x4000 => self.compare as u32,
            _ if addr == CLINT_BASE + 0x4004 => (self.compare >> 32) as u32,
            _ if addr == CLINT_BASE + 0xBFF8 => self.time() as u32,
            _ if addr == CLINT_BASE + 0xBFFC => (self.time() >> 32) as u32,
            GPIO_BASE => match offset {
                0x00 => self.gpio.dir,
                0x04 => self.gpio.out,
                0x08 => self.gpio.inp,
                0x0C => self.gpio.pullup,
                _ => 0,
            },
            PWM_BASE => match offset {
                0x00 => self.pwm.ctrl,
                0x04 => self.pwm.psc,
                0x08 => self.pwm.arr,
                0x0C => self.pwm.cnt,
                0x10 => self.pwm.ccr0,
                _ => 0,
            },
            ADC_BASE => match offset {
                0x00 => self.adc.ctrl,
                0x04 => self.adc.ch,
                0x08 => {
                    self.adc.ctrl &= !(1 << 1); // Reading the result clears DONE.
                    self.adc.data
                }
                _ => 0,
            },
            UART_BASE => match offset {
                0x00 => self.uart_ctrl,
                0x04 => self.uart_divider,
                0x08 => {
                    u32::from(self.uart.has_room())
                        | u32::from(self.uart.has_received()) << 1
                        | u32::from(!self.uart.is_sending()) << 2
                }
                0x10 => {
                    self.last_received = self.uart.take().unwrap_or(self.last_received);
                    u32::from(self.last_received)
                }
                _ => 0,
            },
            SPI_BASE => match offset {
                0x00 => self.spi_ctrl,
                0x04 => u32::from(!self.spi.is_busy()),
                0x08 => u32::from(self.spi_data),
                _ => 0,
            },
            I2C_BASE => match offset {
                0x00 => self.i2c_ctrl,
                0x04 => u32::from(!self.i2c.is_busy()) | u32::from(!self.i2c.acknowledged) << 1,
                0x08 => u32::from(self.i2c_data),
                _ => 0,
            },
            _ => {
                self.lost = true;
                0
            }
        }
    }

    fn write_mmio(&mut self, addr: u32, val: u32) {
        let offset = addr & 0xFFF;
        let half = |old: u64, high: bool| {
            if high {
                old & 0xFFFF_FFFF | u64::from(val) << 32
            } else {
                old & !0xFFFF_FFFF | u64::from(val)
            }
        };
        match addr & !0xFFF {
            _ if addr == CLINT_BASE => self.software = val & 1 != 0,
            _ if addr & !4 == CLINT_BASE + 0x4000 => {
                self.compare = half(self.compare, addr & 4 != 0);
            }
            _ if addr & !4 == CLINT_BASE + 0xBFF8 => {
                let time = half(self.time(), addr & 4 != 0);
                self.time_offset = time.wrapping_sub(self.cycles);
            }
            GPIO_BASE => {
                match offset {
                    0x00 => self.gpio.dir = val,
                    0x04 => self.gpio.out = val,
                    0x0C => self.gpio.pullup = val,
                    0x10 => self.gpio.out |= val,
                    0x14 => self.gpio.out &= !val,
                    _ => {}
                }
                self.refresh_gpio_in();
            }
            PWM_BASE => match offset {
                0x00 => self.pwm.ctrl = val,
                0x04 => self.pwm.psc = val & 0xFFFF,
                0x08 => self.pwm.arr = (val & 0xFFFF).max(1),
                0x0C => self.pwm.cnt = val & 0xFFFF,
                0x10 => self.pwm.ccr0 = val & 0x1_FFFF,
                _ => {}
            },
            ADC_BASE => match offset {
                0x00 => {
                    self.adc.ctrl = val & !(1 << 1);
                    if (val & 1) != 0 && self.adc.left == 0 {
                        self.adc.left = 40;
                    }
                }
                0x04 => self.adc.ch = val & 0x7,
                _ => {}
            },
            UART_BASE => match offset {
                0x00 => self.uart_ctrl = val,
                0x04 => self.uart_divider = (val & 0xFFFF).max(1),
                0x0C if self.uart_ctrl & 1 != 0 => {
                    self.log.push(val as u8);
                    self.uart.send(val as u8, self.uart_divider);
                }
                _ => {}
            },
            SPI_BASE => match offset {
                0x00 => self.spi_ctrl = val,
                0x08 if (self.spi_ctrl & 1) != 0 => {
                    let half = match self.spi_ctrl >> 8 & 0xFF {
                        0 => 2,
                        n => n,
                    };
                    self.spi.send(val as u8, half, self.spi_ctrl & 4 != 0);
                }
                _ => {}
            },
            I2C_BASE => match offset {
                0x00 => {
                    self.i2c_ctrl = val & !0xE;
                    if val & 1 == 0 {
                        self.i2c = I2c::default();
                    } else if val & 1 << 1 != 0 {
                        self.i2c.start(self.i2c_period());
                    } else if val & 1 << 2 != 0 {
                        self.i2c.stop(self.i2c_period());
                    } else if val & 1 << 3 != 0 {
                        self.i2c.read(val & 1 << 4 != 0, self.i2c_period());
                    }
                }
                0x08 if (self.i2c_ctrl & 1) != 0 => {
                    self.i2c.write(val as u8, self.i2c_period());
                }
                _ => {}
            },
            _ => self.lost = true,
        }
    }

    /// 100 kHz.
    fn i2c_period(&self) -> u32 {
        (self.f_cpu_hz / 100e3) as u32
    }

    // ---- Peripherals ----

    fn tick_peripherals(&mut self, cyc: u32) {
        if (self.pwm.ctrl & 1) != 0 {
            self.pwm.waited += cyc;
            while self.pwm.waited > self.pwm.psc {
                self.pwm.waited -= self.pwm.psc + 1;
                self.pwm.cnt = if self.pwm.cnt >= self.pwm.arr {
                    0
                } else {
                    self.pwm.cnt + 1
                };
            }
        }
        if self.adc.left > 0 {
            if cyc >= self.adc.left {
                self.adc.left = 0;
                let supply = (self.vcc_v - self.gnd_v).max(0.1);
                let reference = self
                    .aref_v
                    .map_or(supply, |v| (v - self.gnd_v).clamp(0.1, supply));
                let volts = self.volts[(self.adc.ch & 7) as usize] - self.gnd_v;
                self.adc.data = u32::from(adc_code(volts / reference, 12));
                self.adc.ctrl = (self.adc.ctrl & !1) | (1 << 1); // Clear START, set DONE
            } else {
                self.adc.left -= cyc;
            }
        }
        if self.uart_ctrl & 1 != 0 {
            let wire = (self.wired & 1 << 10 != 0).then_some(self.high & 1 << 10 != 0);
            if !self.uart.is_quiet(&self.typed, wire) {
                self.uart
                    .tick(cyc, self.uart_divider, true, &mut self.typed, wire);
            }
        }
        if self.spi.is_busy() {
            // Nothing connected reads as ones.
            let input = self.wired & 1 << 4 == 0 || self.gpio.inp & 1 << 4 != 0;
            if let Some(byte) = self.spi.tick(cyc, input) {
                self.spi_data = byte;
            }
        }
        if self.i2c.is_busy() {
            let wire = self.wired & 1 << 14 == 0 || self.high & 1 << 14 != 0;
            if let Some(byte) = self.i2c.tick(cyc, wire) {
                self.i2c_data = byte;
            }
        }
    }

    // ---- RV32IMAC Decoder & Executor ----

    fn step_instruction(&mut self) -> u32 {
        let pc = self.pc;
        let Some(lo) = self.fetch(pc) else {
            self.exception(pc, 1, pc, "it jumped to where there is no program");
            return 1;
        };
        if (lo & 0b11) != 0b11 {
            // 16-bit RVC compressed instruction
            if lo == 0 {
                self.exception(pc, 2, 0, "it does not know an instruction");
                return 1;
            }
            return self.exec_rvc(pc, lo);
        }
        let hi = self.fetch(pc.wrapping_add(2)).unwrap_or(0xFFFF);
        let insn = u32::from(lo) | (u32::from(hi) << 16);
        self.pc = pc.wrapping_add(4);
        self.exec_rv32(pc, insn)
    }

    fn exec_rvc(&mut self, pc: u32, insn: u16) -> u32 {
        self.pc = pc.wrapping_add(2);
        let op = insn & 0b11;
        let funct3 = (insn >> 13) & 0x7;
        match op {
            // Quadrant 0
            0b00 => {
                let rd_p = usize::from(((insn >> 2) & 0x7) + 8);
                let rs1_p = usize::from(((insn >> 7) & 0x7) + 8);
                match funct3 {
                    0b000 => {
                        // C.ADDI4SPN
                        let nzuimm = (((insn >> 11) & 0x3) << 4)
                            | (((insn >> 7) & 0xF) << 6)
                            | (((insn >> 6) & 0x1) << 2)
                            | (((insn >> 5) & 0x1) << 3);
                        if nzuimm != 0 {
                            self.x[rd_p] = self.x[2].wrapping_add(u32::from(nzuimm));
                        }
                        1
                    }
                    0b010 => {
                        // C.LW
                        let off = (((insn >> 6) & 1) << 2)
                            | (((insn >> 10) & 7) << 3)
                            | (((insn >> 5) & 1) << 6);
                        let addr = self.x[rs1_p].wrapping_add(u32::from(off));
                        self.x[rd_p] = self.read_u32(addr);
                        2
                    }
                    0b110 => {
                        // C.SW
                        let off = (((insn >> 6) & 1) << 2)
                            | (((insn >> 10) & 7) << 3)
                            | (((insn >> 5) & 1) << 6);
                        let addr = self.x[rs1_p].wrapping_add(u32::from(off));
                        self.write_u32(addr, self.x[rd_p]);
                        2
                    }
                    _ => 1,
                }
            }
            // Quadrant 1
            0b01 => {
                let rd = usize::from((insn >> 7) & 0x1F);
                let imm6 = sign_ext(
                    (u32::from((insn >> 12) & 1) << 5) | u32::from((insn >> 2) & 0x1F),
                    6,
                );
                match funct3 {
                    0b000 => {
                        // C.NOP / C.ADDI
                        if rd != 0 {
                            self.x[rd] = self.x[rd].wrapping_add(imm6 as u32);
                        }
                        1
                    }
                    0b001 | 0b101 => {
                        // C.JAL (001) / C.J (101)
                        let off = rvc_j_offset(insn);
                        if funct3 == 0b001 {
                            self.x[1] = pc.wrapping_add(2);
                        }
                        self.pc = pc.wrapping_add(off as u32);
                        2
                    }
                    0b010 => {
                        // C.LI
                        if rd != 0 {
                            self.x[rd] = imm6 as u32;
                        }
                        1
                    }
                    0b011 => {
                        if rd == 2 {
                            // C.ADDI16SP
                            let raw = (u32::from((insn >> 12) & 1) << 9)
                                | (u32::from((insn >> 3) & 3) << 7)
                                | (u32::from((insn >> 5) & 1) << 6)
                                | (u32::from((insn >> 2) & 1) << 5)
                                | (u32::from((insn >> 6) & 1) << 4);
                            self.x[2] = self.x[2].wrapping_add(sign_ext(raw, 10) as u32);
                        } else if rd != 0 {
                            // C.LUI
                            self.x[rd] = (imm6 as u32) << 12;
                        }
                        1
                    }
                    0b100 => {
                        let rd_p = usize::from(((insn >> 7) & 0x7) + 8);
                        let rs2_p = usize::from(((insn >> 2) & 0x7) + 8);
                        let shamt = ((u32::from((insn >> 12) & 1) << 5)
                            | u32::from((insn >> 2) & 0x1F))
                            & 0x1F;
                        match (insn >> 10) & 0x3 {
                            0 => self.x[rd_p] >>= shamt,                                 // C.SRLI
                            1 => self.x[rd_p] = ((self.x[rd_p] as i32) >> shamt) as u32, // C.SRAI
                            2 => self.x[rd_p] &= imm6 as u32,                            // C.ANDI
                            _ => match (insn >> 5) & 0x3 {
                                0 => self.x[rd_p] = self.x[rd_p].wrapping_sub(self.x[rs2_p]),
                                1 => self.x[rd_p] ^= self.x[rs2_p],
                                2 => self.x[rd_p] |= self.x[rs2_p],
                                _ => self.x[rd_p] &= self.x[rs2_p],
                            },
                        }
                        1
                    }
                    0b110 | 0b111 => {
                        // C.BEQZ / C.BNEZ
                        let rs1_p = usize::from(((insn >> 7) & 0x7) + 8);
                        let taken = if funct3 == 0b110 {
                            self.x[rs1_p] == 0
                        } else {
                            self.x[rs1_p] != 0
                        };
                        if taken {
                            let raw = (u32::from((insn >> 12) & 1) << 8)
                                | (u32::from((insn >> 5) & 3) << 6)
                                | (u32::from((insn >> 2) & 1) << 5)
                                | (u32::from((insn >> 10) & 3) << 3)
                                | (u32::from((insn >> 3) & 3) << 1);
                            self.pc = pc.wrapping_add(sign_ext(raw, 9) as u32);
                            2
                        } else {
                            1
                        }
                    }
                    _ => 1,
                }
            }
            // Quadrant 2
            _ => {
                let rd = usize::from((insn >> 7) & 0x1F);
                let rs2 = usize::from((insn >> 2) & 0x1F);
                match funct3 {
                    0b000 => {
                        let shamt = u32::from((insn >> 2) & 0x1F);
                        if rd != 0 {
                            self.x[rd] <<= shamt;
                        }
                        1
                    }
                    0b010 => {
                        // C.LWSP
                        let off = (u32::from((insn >> 4) & 7) << 2)
                            | (u32::from((insn >> 12) & 1) << 5)
                            | (u32::from((insn >> 2) & 3) << 6);
                        if rd != 0 {
                            self.x[rd] = self.read_u32(self.x[2].wrapping_add(off));
                        }
                        2
                    }
                    0b100 => {
                        let bit12 = (insn >> 12) & 1;
                        if bit12 == 0 {
                            if rs2 == 0 {
                                // C.JR
                                if rd != 0 {
                                    self.pc = self.x[rd] & !1;
                                }
                                2
                            } else {
                                // C.MV
                                if rd != 0 {
                                    self.x[rd] = self.x[rs2];
                                }
                                1
                            }
                        } else if rd == 0 && rs2 == 0 {
                            // C.EBREAK
                            self.exception(pc, 3, pc, "it stopped at a breakpoint of its own");
                            1
                        } else if rs2 == 0 {
                            // C.JALR
                            let target = self.x[rd] & !1;
                            self.x[1] = pc.wrapping_add(2);
                            self.pc = target;
                            2
                        } else {
                            // C.ADD
                            if rd != 0 {
                                self.x[rd] = self.x[rd].wrapping_add(self.x[rs2]);
                            }
                            1
                        }
                    }
                    0b110 => {
                        // C.SWSP
                        let off =
                            (u32::from((insn >> 9) & 0xF) << 2) | (u32::from((insn >> 7) & 3) << 6);
                        self.write_u32(self.x[2].wrapping_add(off), self.x[rs2]);
                        2
                    }
                    _ => 1,
                }
            }
        }
    }

    fn exec_rv32(&mut self, pc: u32, insn: u32) -> u32 {
        let opcode = insn & 0x7F;
        let rd = ((insn >> 7) & 0x1F) as usize;
        let funct3 = (insn >> 12) & 0x7;
        let rs1 = ((insn >> 15) & 0x1F) as usize;
        let rs2 = ((insn >> 20) & 0x1F) as usize;
        let funct7 = (insn >> 25) & 0x7F;

        match opcode {
            // LUI
            0x37 => {
                self.x[rd] = insn & 0xFFFF_F000;
                1
            }
            // AUIPC
            0x17 => {
                self.x[rd] = pc.wrapping_add(insn & 0xFFFF_F000);
                1
            }
            // JAL
            0x6F => {
                let raw = (((insn >> 31) & 1) << 20)
                    | (((insn >> 12) & 0xFF) << 12)
                    | (((insn >> 20) & 1) << 11)
                    | (((insn >> 21) & 0x3FF) << 1);
                let off = sign_ext(raw, 21) as u32;
                self.x[rd] = pc.wrapping_add(4);
                self.pc = pc.wrapping_add(off);
                2
            }
            // JALR
            0x67 => {
                let imm = sign_ext(insn >> 20, 12) as u32;
                let target = self.x[rs1].wrapping_add(imm) & !1;
                self.x[rd] = pc.wrapping_add(4);
                self.pc = target;
                2
            }
            // Branches
            0x63 => {
                let a = self.x[rs1];
                let b = self.x[rs2];
                let taken = match funct3 {
                    0 => a == b,
                    1 => a != b,
                    4 => (a as i32) < (b as i32),
                    5 => (a as i32) >= (b as i32),
                    6 => a < b,
                    7 => a >= b,
                    _ => false,
                };
                if taken {
                    let raw = (((insn >> 31) & 1) << 12)
                        | (((insn >> 7) & 1) << 11)
                        | (((insn >> 25) & 0x3F) << 5)
                        | (((insn >> 8) & 0xF) << 1);
                    self.pc = pc.wrapping_add(sign_ext(raw, 13) as u32);
                    2
                } else {
                    1
                }
            }
            // Loads
            0x03 => {
                let imm = sign_ext(insn >> 20, 12) as u32;
                let addr = self.x[rs1].wrapping_add(imm);
                self.x[rd] = match funct3 {
                    0 => i32::from(self.read_u8(addr) as i8) as u32,
                    1 => i32::from(self.read_u16(addr) as i16) as u32,
                    2 => self.read_u32(addr),
                    4 => u32::from(self.read_u8(addr)),
                    5 => u32::from(self.read_u16(addr)),
                    _ => 0,
                };
                2
            }
            // Stores
            0x23 => {
                let raw = (((insn >> 25) & 0x7F) << 5) | ((insn >> 7) & 0x1F);
                let imm = sign_ext(raw, 12) as u32;
                let addr = self.x[rs1].wrapping_add(imm);
                let val = self.x[rs2];
                match funct3 {
                    0 => self.write_u8(addr, val as u8),
                    1 => self.write_u16(addr, val as u16),
                    2 => self.write_u32(addr, val),
                    _ => {}
                }
                2
            }
            // OP-IMM
            0x13 => {
                let imm = sign_ext(insn >> 20, 12) as u32;
                let shamt = (insn >> 20) & 0x1F;
                let a = self.x[rs1];
                self.x[rd] = match funct3 {
                    0 => a.wrapping_add(imm),
                    2 => u32::from((a as i32) < (imm as i32)),
                    3 => u32::from(a < imm),
                    4 => a ^ imm,
                    6 => a | imm,
                    7 => a & imm,
                    1 => a << shamt,
                    5 => {
                        if (insn & 0x4000_0000) != 0 {
                            ((a as i32) >> shamt) as u32
                        } else {
                            a >> shamt
                        }
                    }
                    _ => 0,
                };
                1
            }
            // OP (RV32I + RV32M)
            0x33 => {
                let a = self.x[rs1];
                let b = self.x[rs2];
                if funct7 == 0x01 {
                    // RV32M Multiply / Divide
                    self.x[rd] = match funct3 {
                        0 => a.wrapping_mul(b),
                        1 => ((i64::from(a as i32) * i64::from(b as i32)) >> 32) as u32,
                        2 => ((i64::from(a as i32) * i64::from(b)) >> 32) as u32,
                        3 => ((u64::from(a) * u64::from(b)) >> 32) as u32,
                        4 => {
                            let (sa, sb) = (a as i32, b as i32);
                            if sb == 0 {
                                !0_u32
                            } else if sa == i32::MIN && sb == -1 {
                                sa as u32
                            } else {
                                (sa / sb) as u32
                            }
                        }
                        5 => a.checked_div(b).unwrap_or(!0_u32),
                        6 => {
                            let (sa, sb) = (a as i32, b as i32);
                            if sb == 0 {
                                a
                            } else if sa == i32::MIN && sb == -1 {
                                0
                            } else {
                                (sa % sb) as u32
                            }
                        }
                        _ => a.checked_rem(b).unwrap_or(a),
                    };
                    2
                } else {
                    self.x[rd] = match (funct3, funct7) {
                        (0, 0x20) => a.wrapping_sub(b),
                        (0, _) => a.wrapping_add(b),
                        (1, _) => a << (b & 0x1F),
                        (2, _) => u32::from((a as i32) < (b as i32)),
                        (3, _) => u32::from(a < b),
                        (4, _) => a ^ b,
                        (5, 0x20) => ((a as i32) >> (b & 0x1F)) as u32,
                        (5, _) => a >> (b & 0x1F),
                        (6, _) => a | b,
                        (7, _) => a & b,
                        _ => 0,
                    };
                    1
                }
            }
            // RV32A Atomics (LR.W / SC.W / AMO*.W)
            0x2F if funct3 == 2 => {
                let addr = self.x[rs1];
                let funct5 = funct7 >> 2;
                let src = self.x[rs2];
                match funct5 {
                    0x02 => {
                        // LR.W
                        self.x[rd] = self.read_u32(addr);
                        self.lr_reservation = Some(addr);
                    }
                    0x03 => {
                        // SC.W
                        if self.lr_reservation == Some(addr) {
                            self.write_u32(addr, src);
                            self.x[rd] = 0;
                        } else {
                            self.x[rd] = 1;
                        }
                        self.lr_reservation = None;
                    }
                    _ => {
                        let old = self.read_u32(addr);
                        let new_val = match funct5 {
                            0x01 => src,
                            0x00 => old.wrapping_add(src),
                            0x04 => old ^ src,
                            0x0C => old & src,
                            0x08 => old | src,
                            0x10 => (old as i32).min(src as i32) as u32,
                            0x14 => (old as i32).max(src as i32) as u32,
                            0x18 => old.min(src),
                            0x1C => old.max(src),
                            _ => old,
                        };
                        self.write_u32(addr, new_val);
                        self.x[rd] = old;
                    }
                }
                3
            }
            // FENCE has nothing to wait for.
            0x0F => 1,
            0x73 => self.exec_system(pc, insn),
            _ => {
                self.exception(pc, 2, insn, "it does not know an instruction");
                1
            }
        }
    }
}

fn sign_ext(val: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((val << shift) as i32) >> shift
}

fn rvc_j_offset(insn: u16) -> i32 {
    let raw = (u32::from((insn >> 12) & 1) << 11)
        | (u32::from((insn >> 8) & 1) << 10)
        | (u32::from((insn >> 9) & 3) << 8)
        | (u32::from((insn >> 6) & 1) << 7)
        | (u32::from((insn >> 7) & 1) << 6)
        | (u32::from((insn >> 2) & 1) << 5)
        | (u32::from((insn >> 11) & 1) << 4)
        | (u32::from((insn >> 3) & 7) << 1);
    sign_ext(raw, 12)
}

/// Tiny RV32IMAC assembler helper emitting 100% genuine RISC-V machine code (including RVC + M).
struct RvAsm {
    bytes: Vec<u8>,
    labels: HashMap<&'static str, u32>,
    branch_fixups: Vec<(usize, &'static str, u32, u32, u32)>,
    jal_fixups: Vec<(usize, &'static str)>,
}

impl RvAsm {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            labels: HashMap::new(),
            branch_fixups: Vec::new(),
            jal_fixups: Vec::new(),
        }
    }

    fn pc(&self) -> u32 {
        self.bytes.len() as u32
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

    fn lui(&mut self, rd: u32, upper20: u32) {
        self.emit32((upper20 & 0xFFFF_F000) | ((rd & 31) << 7) | 0x37);
    }

    fn addi(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit32((((imm as u32) & 0xFFF) << 20) | ((rs1 & 31) << 15) | ((rd & 31) << 7) | 0x13);
    }

    /// Compressed 16-bit `C.LI rd, imm6` (exercising the C extension directly!).
    fn c_li(&mut self, rd: u32, imm6: i32) {
        let v = (imm6 as u32) & 0x3F;
        let w = 0x4001 | (((v >> 5) & 1) << 12) | ((rd & 31) << 7) | ((v & 0x1F) << 2);
        self.emit16(w as u16);
    }

    fn srli(&mut self, rd: u32, rs1: u32, shamt: u32) {
        self.emit32(
            ((shamt & 31) << 20) | ((rs1 & 31) << 15) | (5 << 12) | ((rd & 31) << 7) | 0x13,
        );
    }

    fn andi(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit32(
            (((imm as u32) & 0xFFF) << 20)
                | ((rs1 & 31) << 15)
                | (7 << 12)
                | ((rd & 31) << 7)
                | 0x13,
        );
    }

    fn lw(&mut self, rd: u32, rs1: u32, imm: i32) {
        self.emit32(
            (((imm as u32) & 0xFFF) << 20)
                | ((rs1 & 31) << 15)
                | (2 << 12)
                | ((rd & 31) << 7)
                | 0x03,
        );
    }

    fn sw(&mut self, rs2: u32, rs1: u32, imm: i32) {
        let u = (imm as u32) & 0xFFF;
        self.emit32(
            (((u >> 5) & 0x7F) << 25)
                | ((rs2 & 31) << 20)
                | ((rs1 & 31) << 15)
                | (2 << 12)
                | ((u & 0x1F) << 7)
                | 0x23,
        );
    }

    fn branch(&mut self, funct3: u32, rs1: u32, rs2: u32, target: &'static str) {
        let pos = self.bytes.len();
        self.branch_fixups.push((pos, target, funct3, rs1, rs2));
        self.emit32(0x63);
    }

    fn j(&mut self, target: &'static str) {
        let pos = self.bytes.len();
        self.jal_fixups.push((pos, target));
        self.emit32(0x6F);
    }

    fn finish(mut self) -> Vec<u8> {
        for (pos, target, funct3, rs1, rs2) in self.branch_fixups {
            let off = (self.labels[target] as i32 - pos as i32) as u32;
            let w = (((off >> 12) & 1) << 31)
                | (((off >> 5) & 0x3F) << 25)
                | ((rs2 & 31) << 20)
                | ((rs1 & 31) << 15)
                | ((funct3 & 7) << 12)
                | (((off >> 1) & 0xF) << 8)
                | (((off >> 11) & 1) << 7)
                | 0x63;
            self.bytes[pos..pos + 4].copy_from_slice(&w.to_le_bytes());
        }
        for (pos, target) in self.jal_fixups {
            let off = (self.labels[target] as i32 - pos as i32) as u32;
            let w = (((off >> 20) & 1) << 31)
                | (((off >> 1) & 0x3FF) << 21)
                | (((off >> 11) & 1) << 20)
                | (((off >> 12) & 0xFF) << 12)
                | 0x6F;
            self.bytes[pos..pos + 4].copy_from_slice(&w.to_le_bytes());
        }
        self.bytes
    }
}

/// Built-in genuine RV32IMAC machine-code firmware (Intel HEX at `0x0000_0000`):
/// - Uses both 32-bit RV32I and 16-bit RVC compressed instructions (`C.LI`).
/// - Configures `GPIO5` (`PA5`) LED output, `GPIO6` (`PA6`) hardware PWM (`ARR=255`, `62.5 kHz` @ 16 MHz),
///   and `GPIO9` (`PA9`) physical 8N1 UART TX/RX at 115200 baud (`BAUD_DIV=139`), transmitting `"RV32\n"`.
/// - Continuously echoes interactive UART RX bytes, samples 12-bit `ADC` on `CH1` (`GPIO1`/`PA1`),
///   updates `PWM.CCR0 = data >> 4` (closed-loop analog-to-PWM duty), and drives `GPIO5` LED HIGH
///   when `V(GPIO1) >= VDD/2` (`data >= 2048`) else LOW.
#[must_use]
pub fn builtin_riscv_adc_pwm_hex() -> String {
    let mut a = RvAsm::new();
    // Peripheral base pointers:
    // x10 (a0) = GPIO_BASE (0x4000_0000)
    // x11 (a1) = PWM_BASE  (0x4000_1000)
    // x12 (a2) = ADC_BASE  (0x4000_2000)
    // x13 (a3) = UART_BASE (0x4000_3000)
    a.lui(10, GPIO_BASE);
    a.lui(11, PWM_BASE);
    a.lui(12, ADC_BASE);
    a.lui(13, UART_BASE);

    // GPIO.DIR = (1<<5) | (1<<6) = 0x60
    a.addi(5, 0, 0x60);
    a.sw(5, 10, 0x00);

    // PWM: PSC=0, ARR=255, CCR0=128, CTRL=3 (EN | PWM0_EN)
    a.c_li(5, 0);
    a.sw(5, 11, 0x04); // PSC
    a.addi(5, 0, 255);
    a.sw(5, 11, 0x08); // ARR
    a.addi(5, 0, 128);
    a.sw(5, 11, 0x10); // CCR0
    a.c_li(5, 3);
    a.sw(5, 11, 0x00); // CTRL

    // UART: BAUD_DIV=139, CTRL=3 (TX_EN | RX_EN), TX "RV32\n"
    a.addi(5, 0, 139);
    a.sw(5, 13, 0x04); // BAUD_DIV
    a.c_li(5, 3);
    a.sw(5, 13, 0x00); // CTRL
    for &ch in b"RV32\n" {
        a.addi(5, 0, i32::from(ch));
        a.sw(5, 13, 0x0C); // TX_DATA
    }

    // ADC: CH = 1 (GPIO1 / PA1)
    a.c_li(5, 1);
    a.sw(5, 12, 0x04);

    // x14 = 2048 (VDD/2 threshold for 12-bit ADC)
    a.addi(14, 0, 2047);
    a.addi(14, 14, 1);

    // Main loop:
    a.label("loop");
    // Check UART.STATUS bit 1 (RX_VALID): echo RX_DATA -> TX_DATA
    a.lw(5, 13, 0x08);
    a.andi(5, 5, 2);
    a.branch(0, 5, 0, "skip_rx"); // BEQ x5, x0, skip_rx
    a.lw(5, 13, 0x10); // RX_DATA
    a.sw(5, 13, 0x0C); // TX_DATA
    a.label("skip_rx");

    // Start 12-bit ADC conversion: ADC.CTRL = 1
    a.c_li(5, 1);
    a.sw(5, 12, 0x00);
    a.label("wait_adc");
    a.lw(5, 12, 0x00);
    a.andi(5, 5, 2); // DONE bit
    a.branch(0, 5, 0, "wait_adc"); // BEQ x5, x0, wait_adc

    // Read ADC.DATA (0..4095) into x6; write x6 >> 4 into PWM.CCR0
    a.lw(6, 12, 0x08);
    a.srli(7, 6, 4);
    a.sw(7, 11, 0x10); // PWM.CCR0

    // Compare x6 < 2048 (BLTU): LED on GPIO5
    a.branch(6, 6, 14, "led_off"); // BLTU x6, x14, led_off
    a.addi(5, 0, 1 << 5);
    a.sw(5, 10, 0x10); // GPIO.OUT_SET = (1<<5)
    a.j("loop");

    a.label("led_off");
    a.addi(5, 0, 1 << 5);
    a.sw(5, 10, 0x14); // GPIO.OUT_CLR = (1<<5)
    a.j("loop");

    let image = a.finish();
    encode_bytes_to_ihex(0, &image)
}
