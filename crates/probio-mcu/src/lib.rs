//! `probio-mcu` — Pure-Rust cycle-stepped multi-architecture microcontroller co-simulation core
//! for Probio (AVR8, ARM Cortex-M0/M0+ Thumb, and RISC-V RV32IMAC).
//!
//! Each core says in its own file what of the chip is simulated and what is not.
//!
//! Runs genuine Intel HEX (`.hex`) and ELF32 (`.elf`) machine code synchronously inside
//! `probio-sim-worker` via `libngspice`'s `ngSpice_Init_Sync` (`GetVSRCData` + `SendData`).

pub mod arm;
pub mod avr;
mod avr_chip;
mod avr_timer;
pub mod devices;
pub mod elf;
pub mod ihex;
mod pio;
pub mod riscv;
mod rp2040;
mod rp2040_rom;
mod serial;
mod stm32;
mod stm32_classic;
mod stm32_pins;
mod stm32_timer;
mod uf2;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub use arm::{builtin_arm_m0_adc_pwm_hex, ArmM0Mcu};
pub use avr::{
    canonical_avr_pin, canonical_mcu_pin, is_mcu_gpio_pin, AvrMcu, McuArch, McuPinDrive,
    McuTelemetry, McuVariant,
};
pub use devices::{
    device_drives, device_note, device_senses, Device, DeviceSpec, DeviceState, Screen, Sense,
};
pub use elf::{
    parse_avr_elf, parse_mcu_elf, resolve_symbol_for_pc, ElfArch, ElfError, ElfSymbol,
    LoadedAvrElf, LoadedMcuElf, EM_ARM, EM_AVR, EM_RISCV,
};
pub use ihex::{
    encode_avr_words_to_ihex, encode_bytes_to_ihex, parse_ihex_to_avr_flash, parse_ihex_to_bytes,
    IHexError,
};
pub use riscv::{builtin_riscv_adc_pwm_hex, Rv32Mcu};

/// Complete runtime specification passed from `probio-sim` / `probio-desktop` to `probio-sim-worker`
/// for each `ComponentClass::Mcu` symbol in a KiCad schematic.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McuRunSpec {
    /// KiCad component reference (e.g. `"U1"`).
    pub reference: String,
    /// Target MCU variant (AVR8, ARM Cortex-M0/M0+, or RISC-V RV32IMAC).
    pub variant: McuVariant,
    /// Clock frequency in Hz.
    pub f_cpu_hz: f64,
    /// Standard Intel HEX firmware text (loaded from KiCad `Sim.Firmware` `.hex`/`.elf` or built-in sample).
    pub firmware_hex: String,
    /// Map of canonical MCU pin name (`"PD6"`, `"PA6"`, `"GPIO6"`, `"VCC"`, `"GND"`, `"NRST"`) -> SPICE node name.
    pub pin_nodes: HashMap<String, String>,
    /// Optional interactive UART RX bytes injected by the user from Probio's Serial Monitor.
    #[serde(default)]
    pub uart_rx_input: String,
    /// Optional `.elf` function/label symbols for live PC symbol resolution.
    #[serde(default)]
    pub symbols: Vec<ElfSymbol>,
    /// Note what it is doing each time this happens in the circuit.
    #[serde(default)]
    pub watch: Option<McuWatch>,
    /// Where `f_cpu_hz` is from.
    #[serde(default)]
    pub crystal: Crystal,
}

/// What the schematic says about the crystal of a chip.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Crystal {
    /// Nothing: it may be on a module, or not drawn.
    #[default]
    Unknown,
    Drawn,
    /// The pin for it is there and goes nowhere.
    Missing,
}

/// The chips of a circuit that run along with it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Chips {
    pub mcus: Vec<McuRunSpec>,
    pub devices: Vec<DeviceSpec>,
    /// Go on from where the last run ended, as Live does, if they are the same chips.
    #[serde(default)]
    pub resume: bool,
}

impl Chips {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.mcus.is_empty() && self.devices.is_empty()
    }

    /// The same chips with the same programs, wired the same way. What is typed or measured may
    /// differ.
    #[must_use]
    pub fn are_those_of(&self, other: &Self) -> bool {
        let mcu = |a: &McuRunSpec, b: &McuRunSpec| {
            a.reference == b.reference
                && a.variant == b.variant
                && a.f_cpu_hz.to_bits() == b.f_cpu_hz.to_bits()
                && a.firmware_hex == b.firmware_hex
                && a.pin_nodes == b.pin_nodes
        };
        let device = |a: &DeviceSpec, b: &DeviceSpec| {
            a.reference == b.reference && a.part == b.part && a.pins == b.pins
        };
        self.mcus.len() == other.mcus.len()
            && self.devices.len() == other.devices.len()
            && self.mcus.iter().zip(&other.mcus).all(|(a, b)| mcu(a, b))
            && self
                .devices
                .iter()
                .zip(&other.devices)
                .all(|(a, b)| device(a, b))
    }
}

/// What they did in a run.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChipStates {
    pub mcus: Vec<McuTelemetry>,
    pub devices: Vec<DeviceState>,
}

/// A net passing a level: a breakpoint set on the circuit instead of on a line of code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McuWatch {
    /// The net, and in a run specification its SPICE node.
    pub net: String,
    pub level_v: f64,
    pub rising: bool,
}

impl McuWatch {
    /// Where between two samples the net passes the level this way, from 0 to 1.
    #[must_use]
    pub fn passed(&self, before: f64, now: f64) -> Option<f64> {
        let happened = if self.rising {
            before < self.level_v && now >= self.level_v
        } else {
            before > self.level_v && now <= self.level_v
        };
        happened.then_some((self.level_v - before) / (now - before))
    }
}

/// What a chip was doing at one moment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McuMoment {
    pub t_s: f64,
    /// Byte address of the next instruction.
    pub pc: u32,
    pub pc_symbol: Option<String>,
    pub in_reset: bool,
    pub adc_last: u16,
    /// The end of what it has sent so far.
    pub uart_tail: String,
    pub pin_states: HashMap<String, String>,
    pub registers: HashMap<String, u32>,
}

impl McuMoment {
    #[must_use]
    pub fn new(t_s: f64, now: McuTelemetry, symbols: &[ElfSymbol]) -> Self {
        let skip = now.uart_tx.chars().count().saturating_sub(80);
        Self {
            t_s,
            pc: now.pc_word * 2,
            pc_symbol: resolve_symbol_for_pc(symbols, now.pc_word),
            in_reset: now.in_reset,
            adc_last: now.adc_last,
            uart_tail: now.uart_tx.chars().skip(skip).collect(),
            pin_states: now.pin_states,
            registers: now.registers,
        }
    }
}

/// Unified lockstep microcontroller core wrapping AVR8, ARM Cortex-M0/M0+, and RV32IMAC.
// There are a few of them at most, and copying one must not allocate.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone)]
pub enum McuCore {
    Avr(AvrMcu),
    ArmM0(ArmM0Mcu),
    RiscV32(Rv32Mcu),
}

/// A pin of a chip: its port and bit, if it has any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McuPin(Option<(usize, usize)>);

impl McuCore {
    /// Instantiate the appropriate CPU architecture core from an `McuRunSpec`.
    pub fn from_spec(spec: &McuRunSpec) -> Result<Self, IHexError> {
        let mut core = match spec.variant.arch() {
            McuArch::Avr8 => Self::Avr(AvrMcu::from_ihex(
                spec.variant,
                spec.f_cpu_hz,
                &spec.firmware_hex,
            )?),
            McuArch::ArmCortexM0 => Self::ArmM0(ArmM0Mcu::from_ihex(
                spec.variant,
                spec.f_cpu_hz,
                &spec.firmware_hex,
            )?),
            McuArch::RiscV32 => Self::RiscV32(Rv32Mcu::from_ihex(
                spec.variant,
                spec.f_cpu_hz,
                &spec.firmware_hex,
            )?),
        };
        if let Self::ArmM0(arm) = &mut core {
            arm.crystal = spec.crystal;
        }
        if !spec.uart_rx_input.is_empty() {
            core.queue_uart_rx(spec.uart_rx_input.as_bytes());
        }
        Ok(core)
    }

    pub fn queue_uart_rx(&mut self, bytes: &[u8]) {
        match self {
            Self::Avr(m) => m.queue_uart_rx(bytes),
            Self::ArmM0(m) => m.queue_uart_rx(bytes),
            Self::RiscV32(m) => m.queue_uart_rx(bytes),
        }
    }

    pub fn reset_epoch(&mut self) {
        match self {
            Self::Avr(m) => m.reset_epoch(),
            Self::ArmM0(m) => m.reset_epoch(),
            Self::RiscV32(m) => m.reset_epoch(),
        }
    }

    pub fn set_analog_pin_voltage(&mut self, pin_name: &str, volts: f64) {
        match self {
            Self::Avr(m) => m.set_analog_pin_voltage(pin_name, volts),
            Self::ArmM0(m) => m.set_analog_pin_voltage(pin_name, volts),
            Self::RiscV32(m) => m.set_analog_pin_voltage(pin_name, volts),
        }
    }

    pub fn advance_to_time(&mut self, target_time_s: f64) {
        match self {
            Self::Avr(m) => m.advance_to_time(target_time_s),
            Self::ArmM0(m) => m.advance_to_time(target_time_s),
            Self::RiscV32(m) => m.advance_to_time(target_time_s),
        }
    }

    #[must_use]
    pub fn pin_drive(&self, pin_name: &str) -> McuPinDrive {
        match self {
            Self::Avr(m) => m.pin_drive(pin_name),
            Self::ArmM0(m) => m.pin_drive(pin_name),
            Self::RiscV32(m) => m.pin_drive(pin_name),
        }
    }

    /// A pin to ask `drive` for, without looking up its name each time.
    #[must_use]
    pub fn pin(&self, name: &str) -> McuPin {
        let name = canonical_mcu_pin(name);
        McuPin(match self {
            Self::Avr(m) => m.port_pin(&name),
            Self::ArmM0(_) => ArmM0Mcu::port_pin(&name),
            Self::RiscV32(_) => Rv32Mcu::gpio_of(&name).map(|bit| (0, bit as usize)),
        })
    }

    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn drive(&self, pin: McuPin) -> McuPinDrive {
        match self {
            Self::Avr(m) => m.drive_at(pin.0),
            Self::ArmM0(m) => m.drive_at(pin.0),
            Self::RiscV32(m) => m.drive_at(pin.0.map(|(_, bit)| bit as u32)),
        }
    }

    #[must_use]
    pub const fn sim_time_s(&self) -> f64 {
        match self {
            Self::Avr(m) => m.sim_time_s(),
            Self::ArmM0(m) => m.sim_time_s(),
            Self::RiscV32(m) => m.sim_time_s(),
        }
    }

    #[must_use]
    pub fn telemetry(&self, reference: &str, watched_pins: &[String]) -> McuTelemetry {
        match self {
            Self::Avr(m) => m.telemetry(reference, watched_pins),
            Self::ArmM0(m) => m.telemetry(reference, watched_pins),
            Self::RiscV32(m) => m.telemetry(reference, watched_pins),
        }
    }
}

/// A program from a file, ready for a chip.
#[derive(Debug, Clone)]
pub struct Firmware {
    pub hex: String,
    pub byte_count: usize,
    pub symbols: Vec<ElfSymbol>,
}

/// Reads an ELF, Intel HEX or UF2 file.
///
/// # Errors
/// If it is none of them, damaged, too large for the chip or, as far as the file tells, for another kind.
pub fn read_firmware(file: &[u8], variant: McuVariant) -> Result<Firmware, String> {
    let most = variant.max_flash_bytes();
    if uf2::is_uf2(file) {
        let (base, bytes) = uf2::parse_uf2(file, variant)?;
        return Ok(Firmware {
            hex: encode_bytes_to_ihex(base, &bytes),
            byte_count: bytes.len(),
            symbols: Vec::new(),
        });
    }
    if !file.starts_with(b"\x7FELF") {
        let hex = std::str::from_utf8(file)
            .map_err(|_| "it is neither an ELF, an Intel HEX nor a UF2 file".to_string())?;
        let (_, bytes) = parse_ihex_to_bytes(hex, most).map_err(|e| e.to_string())?;
        return Ok(Firmware {
            hex: hex.to_string(),
            byte_count: bytes.len(),
            symbols: Vec::new(),
        });
    }
    let elf = parse_mcu_elf(file, most).map_err(|e| e.to_string())?;
    let built_for = match elf.arch {
        ElfArch::Avr => McuArch::Avr8,
        ElfArch::ArmThumb => McuArch::ArmCortexM0,
        ElfArch::RiscV32 => McuArch::RiscV32,
    };
    if built_for != variant.arch() {
        return Err(format!(
            "it was built for {}, and this chip is {}",
            built_for.label(),
            variant.arch().label()
        ));
    }
    if built_for == McuArch::ArmCortexM0 && elf.base_addr >> 28 == 2 {
        return Err(uf2::IN_MEMORY.to_string());
    }
    Ok(Firmware {
        hex: encode_bytes_to_ihex(elf.base_addr, &elf.image_bytes),
        byte_count: elf.image_bytes.len(),
        symbols: elf.symbols,
    })
}

/// In place of a firmware file: the example program for that kind of chip.
pub const EXAMPLE_FIRMWARE: &str = "probio:example";

/// Return the appropriate built-in closed-loop ADC→PWM + UART + LED firmware HEX for any MCU variant.
#[must_use]
pub fn builtin_firmware_hex_for_variant(variant: McuVariant) -> String {
    match variant.arch() {
        McuArch::Avr8 => builtin_avr_adc_pwm_hex(),
        McuArch::ArmCortexM0 if variant == McuVariant::Rp2040 => arm::builtin_rp2040_hex(),
        _ if matches!(variant, McuVariant::Stm32F1 | McuVariant::Stm32F4) => {
            arm::builtin_classic_hex(variant == McuVariant::Stm32F4)
        }
        McuArch::ArmCortexM0 => builtin_arm_m0_adc_pwm_hex(),
        McuArch::RiscV32 => builtin_riscv_adc_pwm_hex(),
    }
}

/// Built-in genuine AVR machine-code firmware (ATmega328P @ 16 MHz):
/// Configures `PD6` (`OC0A`) as Fast PWM output (`TCCR0A=0x83`, `TCCR0B=0x02` prescaler 8 → ~7.8 kHz PWM),
/// continuously samples `PC0` (`ADC0`) with the 10-bit ADC (`ADMUX=0x60` AVCC ref, ADLAR left-adjusted),
/// writes the upper 8 bits (`ADCH`) straight into `OCR0A` for closed-loop analog-to-PWM control,
/// and transmits `"OK\n"` over USART0 (`UDR0`) at startup!
#[must_use]
pub fn builtin_avr_adc_pwm_hex() -> String {
    let ldi = |r: u16, k: u8| -> u16 {
        let d = (r - 16) & 0x0F;
        0xE000 | ((u16::from(k) & 0xF0) << 4) | (d << 4) | (u16::from(k) & 0x0F)
    };
    let out =
        |io: u16, r: u16| -> u16 { 0xB800 | ((io & 0x30) << 5) | ((r & 0x1F) << 4) | (io & 0x0F) };
    let sts_w1 = |r: u16| -> u16 { 0x9200 | ((r & 0x1F) << 4) };
    let lds_w1 = |r: u16| -> u16 { 0x9000 | ((r & 0x1F) << 4) };
    let sbrs = |r: u16, b: u16| -> u16 { 0xFE00 | ((r & 0x1F) << 4) | (b & 0x07) };
    let sbrc = |r: u16, b: u16| -> u16 { 0xFC00 | ((r & 0x1F) << 4) | (b & 0x07) };
    let rjmp = |rel: i16| -> u16 {
        let [lo, hi] = rel.to_le_bytes();
        0xC000 | ((u16::from(lo) | (u16::from(hi) << 8)) & 0x0FFF)
    };

    let words: Vec<u16> = vec![
        ldi(16, 0x40),
        out(0x0A, 16),
        ldi(16, 0x83),
        out(0x24, 16),
        ldi(16, 0x80),
        out(0x27, 16),
        ldi(16, 0x02),
        out(0x25, 16),
        ldi(16, 0x60),
        sts_w1(16),
        0x007C,
        ldi(16, 0x08),
        sts_w1(16),
        0x00C4,
        ldi(16, 0x18),
        sts_w1(16),
        0x00C1,
        // The wire has to rest high for a while before the first byte: 12 µs.
        ldi(16, 64),
        0x950A, // dec r16
        0xF7F1, // brne back to it
        ldi(16, b'O'),
        sts_w1(16),
        0x00C6,
        ldi(16, b'K'),
        sts_w1(16),
        0x00C6,
        ldi(16, b'\n'),
        sts_w1(16),
        0x00C6,
        lds_w1(19),
        0x00C0,
        sbrs(19, 7),
        rjmp(4),
        lds_w1(19),
        0x00C6,
        sts_w1(19),
        0x00C6,
        ldi(16, 0xC4),
        sts_w1(16),
        0x007A,
        lds_w1(16),
        0x007A,
        sbrc(16, 6),
        rjmp(-4),
        lds_w1(17),
        0x0079,
        out(0x27, 17),
        ldi(18, 0x20),
        out(0x04, 18),
        sbrs(17, 7),
        ldi(18, 0x00),
        out(0x05, 18),
        rjmp(-24),
    ];
    encode_avr_words_to_ihex(&words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ihex_roundtrip_and_checksum_validation() {
        let hex = builtin_avr_adc_pwm_hex();
        let flash = parse_ihex_to_avr_flash(&hex, 16_384).expect("valid hex");
        assert_eq!(flash[0], 0xE400);
        let bad = hex.replacen("00", "FF", 1);
        assert!(parse_ihex_to_avr_flash(&bad, 16_384).is_err());
    }

    #[test]
    fn avr_core_executes_real_adc_pwm_and_uart_firmware() {
        let hex = builtin_avr_adc_pwm_hex();
        let mut mcu = AvrMcu::from_ihex(McuVariant::ATmega328P, 16_000_000.0, &hex).unwrap();
        mcu.set_analog_pin_voltage("VCC", 5.0);
        mcu.set_analog_pin_voltage("GND", 0.0);
        mcu.set_analog_pin_voltage("PC0", 3.75);

        mcu.advance_to_time(250e-6);

        assert_eq!(mcu.uart_tx(), "OK\n", "real USART0 TX bytes must match");
        assert_eq!(mcu.pin_drive("PB5").mode_tag, "OUT·H");
        assert!((mcu.pin_drive("PB5").voltage_v - 5.0).abs() < 1e-6);
        assert!(
            (i32::from(mcu.telemetry("U1", &[]).adc_last) - 767).abs() <= 2,
            "10-bit ADC must read 3.75/5.0 * 1023 ≈ 767"
        );

        mcu.set_analog_pin_voltage("PC0", 1.0);
        mcu.advance_to_time(320e-6);
        assert_eq!(mcu.pin_drive("PB5").mode_tag, "OUT·L");
        assert!(mcu.pin_drive("PB5").voltage_v.abs() < 1e-6);

        mcu.set_analog_pin_voltage("VCC", 1.5);
        assert_eq!(mcu.pin_drive("PB5").mode_tag, "RST");
        assert!(mcu.pin_drive("PB5").conductance_s < 1e-6);
    }

    #[test]
    fn avr_physical_uart_tx_rx_echo_reset_pin_and_elf_symbols() {
        let hex = builtin_avr_adc_pwm_hex();
        let mut mcu = AvrMcu::from_ihex(McuVariant::ATmega328P, 16_000_000.0, &hex).unwrap();
        mcu.set_analog_pin_voltage("VCC", 5.0);
        mcu.set_analog_pin_voltage("GND", 0.0);
        mcu.set_analog_pin_voltage("PC0", 3.5);
        mcu.set_analog_pin_voltage("PC6", 5.0);
        mcu.queue_uart_rx(b"HI");

        let mut saw_tx_low = false;
        let mut saw_tx_high = false;
        for step in 1..=200 {
            mcu.advance_to_time(f64::from(step) * 2e-6);
            let d = mcu.pin_drive("PD1");
            if d.mode_tag == "TX·L" {
                saw_tx_low = true;
            } else if d.mode_tag == "TX·H" {
                saw_tx_high = true;
            }
        }
        assert!(
            saw_tx_low && saw_tx_high,
            "PD1 must physically toggle 8N1 TX bits"
        );
        assert_eq!(mcu.uart_tx(), "OK\nHI");

        mcu.set_analog_pin_voltage("PC6", 0.0);
        assert!(mcu.in_reset());
        assert_eq!(mcu.pin_drive("PB5").mode_tag, "RST");
        mcu.set_analog_pin_voltage("PC6", 5.0);
        assert!(!mcu.in_reset());

        let words = parse_ihex_to_avr_flash(&hex, 16_384).unwrap();
        let elf_bytes = elf::build_test_avr_elf(&words[..48], "main_adc_pwm");
        let loaded = parse_avr_elf(&elf_bytes, 16_384).expect("parse AVR ELF");
        assert_eq!(loaded.flash_words[0], words[0]);
        assert_eq!(
            resolve_symbol_for_pc(&loaded.symbols, 4).as_deref(),
            Some("main_adc_pwm+0x8")
        );
    }

    #[test]
    fn avr_timer0_ovf_interrupt_and_lpm_muls_work() {
        let mut words = vec![0x0000_u16; 0x40];
        let rjmp = |rel: i16| -> u16 {
            let [lo, hi] = rel.to_le_bytes();
            0xC000 | ((u16::from(lo) | (u16::from(hi) << 8)) & 0x0FFF)
        };
        let ldi = |r: u16, k: u8| -> u16 {
            let d = (r - 16) & 0x0F;
            0xE000 | ((u16::from(k) & 0xF0) << 4) | (d << 4) | (u16::from(k) & 0x0F)
        };
        let out = |io: u16, r: u16| -> u16 {
            0xB800 | ((io & 0x30) << 5) | ((r & 0x1F) << 4) | (io & 0x0F)
        };
        let sts = |r: u16| -> u16 { 0x9200 | ((r & 0x1F) << 4) };
        let sbi = |io: u16, bit: u16| -> u16 { 0x9A00 | ((io & 0x1F) << 3) | (bit & 0x07) };

        words[0x00] = rjmp(0x23);
        words[0x20] = sbi(0x05, 5);
        words[0x21] = 0x9518;
        words[0x24] = ldi(16, 0x20);
        words[0x25] = out(0x04, 16);
        words[0x26] = ldi(16, 0x01);
        words[0x27] = sts(16);
        words[0x28] = 0x006E;
        words[0x29] = out(0x25, 16);
        words[0x2A] = 0x9478;
        words[0x2B] = rjmp(-1);

        let mut mcu = AvrMcu::from_flash_words(McuVariant::ATmega328P, 16_000_000.0, words);
        mcu.set_analog_pin_voltage("VCC", 5.0);
        mcu.advance_to_time(5e-6);
        assert_eq!(mcu.pin_drive("PB5").mode_tag, "OUT·L");
        mcu.advance_to_time(25e-6);
        assert_eq!(mcu.pin_drive("PB5").mode_tag, "OUT·H");
    }

    #[test]
    fn arm_cortex_m0_core_executes_adc_pwm_uart_nrst_bor_and_elf() {
        let hex = builtin_arm_m0_adc_pwm_hex();
        let (base, image) = parse_ihex_to_bytes(&hex, 131_072).expect("parse ARM 32-bit IHEX");
        assert_eq!(base, 0x0800_0000);

        // Verify multi-arch ELF32 loader (EM_ARM=40) + Thumb symbol resolution
        let elf_bytes = elf::build_test_elf(EM_ARM, base, &image, "Reset_Handler", base + 0x11);
        let loaded = parse_mcu_elf(&elf_bytes, 131_072).expect("parse ARM ELF");
        assert_eq!(loaded.arch, ElfArch::ArmThumb);
        assert_eq!(loaded.base_addr, 0x0800_0000);
        assert_eq!(loaded.image_bytes, image);
        assert_eq!(
            resolve_symbol_for_pc(&loaded.symbols, (base + 0x14) / 2).as_deref(),
            Some("Reset_Handler+0x4")
        );

        let mut mcu = ArmM0Mcu::from_ihex(McuVariant::Stm32F0, 16_000_000.0, &hex).unwrap();
        mcu.set_analog_pin_voltage("VCC", 3.3);
        mcu.set_analog_pin_voltage("GND", 0.0);
        mcu.set_analog_pin_voltage("NRST", 3.3);
        mcu.set_analog_pin_voltage("PA1", 2.475); // 75% of 3.3 V -> 12-bit ADC ≈ 3071
        mcu.queue_uart_rx(b"M0");

        let mut saw_tx_low = false;
        let mut saw_tx_high = false;
        let mut pwm_hi_cnt = 0_u32;
        let mut pwm_lo_cnt = 0_u32;
        for step in 1..=250 {
            mcu.advance_to_time(f64::from(step) * 1.5e-6);
            match mcu.pin_drive("PA9").mode_tag {
                "TX·L" => saw_tx_low = true,
                "TX·H" => saw_tx_high = true,
                _ => {}
            }
            match mcu.pin_drive("PA6").mode_tag {
                "PWM·H" => pwm_hi_cnt += 1,
                "PWM·L" => pwm_lo_cnt += 1,
                _ => {}
            }
        }
        assert!(
            saw_tx_low && saw_tx_high,
            "PA9 must physically shift 8N1 TX"
        );
        assert!(
            pwm_hi_cnt > 10 && pwm_lo_cnt > 5,
            "PA6 TIM2 PWM must toggle ({pwm_hi_cnt} hi, {pwm_lo_cnt} lo)"
        );
        assert_eq!(mcu.uart_tx(), "ARM\nM0");
        assert_eq!(mcu.pin_drive("PA5").mode_tag, "OUT·H");
        let tel = mcu.telemetry(
            "U1",
            &["PA1".to_string(), "PA5".to_string(), "PA6".to_string()],
        );
        assert_eq!(tel.adc_bits, 12);
        assert!(
            (i32::from(tel.adc_last) - 3071).abs() <= 4,
            "12-bit ARM ADC must read ~3071, got {}",
            tel.adc_last
        );
        assert!(tel.registers.contains_key("SP") && tel.registers.contains_key("PC"));

        // Drop PA1 below VDD/2 -> LED on PA5 must go LOW!
        mcu.set_analog_pin_voltage("PA1", 0.5);
        mcu.advance_to_time(450e-6);
        assert_eq!(mcu.pin_drive("PA5").mode_tag, "OUT·L");

        // Active-low NRST -> enters reset, pins Hi-Z RST
        mcu.set_analog_pin_voltage("NRST", 0.0);
        assert!(mcu.in_reset());
        assert_eq!(mcu.pin_drive("PA5").mode_tag, "RST");
        mcu.set_analog_pin_voltage("NRST", 3.3);
        assert!(!mcu.in_reset());

        // BOR (< 1.8 V) -> enters reset
        mcu.set_analog_pin_voltage("VCC", 1.4);
        assert!(mcu.in_reset());
    }

    #[test]
    fn riscv_rv32imac_core_executes_adc_pwm_uart_nrst_bor_and_elf() {
        let hex = builtin_riscv_adc_pwm_hex();
        let (base, image) = parse_ihex_to_bytes(&hex, 131_072).expect("parse RV32 IHEX");
        assert_eq!(base, 0);

        // Verify multi-arch ELF32 loader (EM_RISCV=243) + symbol resolution
        let elf_bytes = elf::build_test_elf(EM_RISCV, base, &image, "_start", 0);
        let loaded = parse_mcu_elf(&elf_bytes, 131_072).expect("parse RISC-V ELF");
        assert_eq!(loaded.arch, ElfArch::RiscV32);
        assert_eq!(loaded.image_bytes, image);
        assert_eq!(
            resolve_symbol_for_pc(&loaded.symbols, 6).as_deref(),
            Some("_start+0xc")
        );

        let mut mcu = Rv32Mcu::from_ihex(McuVariant::Rv32Imac, 16_000_000.0, &hex).unwrap();
        mcu.set_analog_pin_voltage("VCC", 3.3);
        mcu.set_analog_pin_voltage("GND", 0.0);
        mcu.set_analog_pin_voltage("NRST", 3.3);
        mcu.set_analog_pin_voltage("GPIO1", 2.475); // 75% of 3.3 V -> 12-bit ADC ≈ 3071
        mcu.queue_uart_rx(b"OK");

        let mut saw_tx_low = false;
        let mut saw_tx_high = false;
        let mut pwm_hi_cnt = 0_u32;
        let mut pwm_lo_cnt = 0_u32;
        for step in 1..=250 {
            mcu.advance_to_time(f64::from(step) * 1.5e-6);
            match mcu.pin_drive("GPIO9").mode_tag {
                "TX·L" => saw_tx_low = true,
                "TX·H" => saw_tx_high = true,
                _ => {}
            }
            match mcu.pin_drive("GPIO6").mode_tag {
                "PWM·H" => pwm_hi_cnt += 1,
                "PWM·L" => pwm_lo_cnt += 1,
                _ => {}
            }
        }
        assert!(
            saw_tx_low && saw_tx_high,
            "GPIO9 must physically shift 8N1 TX"
        );
        assert!(
            pwm_hi_cnt > 10 && pwm_lo_cnt > 5,
            "GPIO6 PWM must toggle ({pwm_hi_cnt} hi, {pwm_lo_cnt} lo)"
        );
        assert_eq!(mcu.uart_tx(), "RV32\nOK");
        assert_eq!(mcu.pin_drive("GPIO5").mode_tag, "OUT·H");
        let tel = mcu.telemetry(
            "U1",
            &[
                "GPIO1".to_string(),
                "GPIO5".to_string(),
                "GPIO6".to_string(),
            ],
        );
        assert_eq!(tel.adc_bits, 12);
        assert!((i32::from(tel.adc_last) - 3071).abs() <= 4);

        // Drop GPIO1 to 0.4 V -> LED on GPIO5 must turn OFF
        mcu.set_analog_pin_voltage("GPIO1", 0.4);
        mcu.advance_to_time(450e-6);
        assert_eq!(mcu.pin_drive("GPIO5").mode_tag, "OUT·L");

        // NRST & BOR
        mcu.set_analog_pin_voltage("NRST", 0.0);
        assert!(mcu.in_reset());
        mcu.set_analog_pin_voltage("NRST", 3.3);
        assert!(!mcu.in_reset());
        mcu.set_analog_pin_voltage("VCC", 1.2);
        assert!(mcu.in_reset());
    }
}
