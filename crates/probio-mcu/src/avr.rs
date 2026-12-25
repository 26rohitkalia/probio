//! An AVR (ATmega328P, ATmega2560, ATmega32U4 or ATtiny85) that runs in step with the circuit.
//!
//! Simulated: every instruction, interrupts, the pins with their pull-ups and input thresholds,
//! brown-out and the reset pin, Timer0, Timer1 and Timer2, the ADC, USART0, SPI and TWI as the
//! controlling side, sleep, pin and external interrupts.
//! Not simulated, and said so if a program uses it: the watchdog, the comparator, writing to flash,
//! and on an ATtiny85 its Timer1 and USI.

#![allow(
    clippy::verbose_bit_mask,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::manual_checked_ops
)]

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::avr_chip::{Chip, B, C, D, EIFR, EIMSK, F, K, LETTERS, PCICR, PCIFR, PORTS, TIFR};
use crate::avr_timer::{Setup, Timer};
use crate::ihex::{parse_ihex_to_avr_flash, IHexError};
use crate::serial::{I2c, Log, Spi, Uart};
use crate::McuMoment;

// ATmega328P / ATtiny85 standard I/O register addresses (data memory space = 0x20 + io_addr)
const PINB: usize = 0x23;
const DDRB: usize = 0x24;
const PORTB: usize = 0x25;

const TIFR0: usize = 0x35;
const EECR: usize = 0x3F;
const EEDR: usize = 0x40;
const EEARL: usize = 0x41;
const EEARH: usize = 0x42;

// Timer0 (ATmega328P data addresses)
const TCCR0A: usize = 0x44;
const TCCR0B: usize = 0x45;
const TCNT0: usize = 0x46;
const OCR0A: usize = 0x47;
const OCR0B: usize = 0x48;

// SPI
const SPCR: usize = 0x4C;
const SPSR: usize = 0x4D;
const SPDR: usize = 0x4E;

const SMCR: usize = 0x53;
const SPL: usize = 0x5D;
const SPH: usize = 0x5E;
const SREG: usize = 0x5F;

const WDTCSR: usize = 0x60;
const EICRA: usize = 0x69;
const EICRB: usize = 0x6A;
const PCMSK0: usize = 0x6B;
const TIMSK0: usize = 0x6E;

// 10-bit ADC
const ADCL: usize = 0x78;
const ADCH: usize = 0x79;
const ADCSRA: usize = 0x7A;
const ADCSRB: usize = 0x7B;
const ADMUX: usize = 0x7C;

// The registers of the 16-bit timers, from where each one's start.
const TCNT: usize = 4;
const ICR: usize = 6;
const OCRA: usize = 8;
const OCRC: usize = 0xC;
const OCRC_END: usize = OCRC + 1;
const WIDE: [(usize, usize); 4] = [(1, 0x80), (3, 0x90), (4, 0xA0), (5, 0x120)];

// Timer2
const TCCR2A: usize = 0xB0;
const TCCR2B: usize = 0xB1;
const TCNT2: usize = 0xB2;
const OCR2A: usize = 0xB3;
const OCR2B: usize = 0xB4;

// TWI (I2C)
const TWBR: usize = 0xB8;
const TWSR: usize = 0xB9;
const TWDR: usize = 0xBB;
const TWCR: usize = 0xBC;

// The registers of a serial port, from where its own start.
const UCSRA: usize = 0;
const UCSRB: usize = 1;
const UCSRC: usize = 2;
const UBRRL: usize = 4;
const UBRRH: usize = 5;
const UDR: usize = 6;

// Only an ATmega2560 has more program than an address of 16 bits reaches.
const RAMPZ: usize = 0x5B;
const EIND: usize = 0x5C;

// Only on an ATmega32U4.
const PLLCSR: usize = 0x49;
const PLLFRQ: usize = 0x52;
const TCNT4: usize = 0xBE;
const TC4H: usize = 0xBF;
const TCCR4A: usize = 0xC0;
const TCCR4D: usize = 0xC3;
const OCR4A: usize = 0xCF;
const OCR4D: usize = 0xD2;
const USBCON: usize = 0xD8;

/// Registers of an ATtiny85 that work like one of an ATmega328P at another address.
const TINY: [(usize, usize); 17] = [
    (0x23, ADCSRB),
    (0x24, ADCL),
    (0x25, ADCH),
    (0x26, ADCSRA),
    (0x27, ADMUX),
    (0x35, PCMSK0),
    (0x36, PINB),
    (0x37, DDRB),
    (0x38, PORTB),
    (0x3C, EECR),
    (0x3D, EEDR),
    (0x3E, EEARL),
    (0x3F, EEARH),
    (0x48, OCR0B),
    (0x49, OCR0A),
    (0x4A, TCCR0A),
    (0x52, TCNT0),
];
const TINY_TCCR0B: usize = 0x53;
const TINY_MCUCR: usize = 0x55;
const TINY_TIFR: usize = 0x58;
const TINY_TIMSK: usize = 0x59;
const TINY_GIFR: usize = 0x5A;
const TINY_GIMSK: usize = 0x5B;
/// Where the registers of an ATtiny85 are kept that have no counterpart: after the memory.
const TINY_REST: usize = 0x0900;

const SREG_C: u8 = 1 << 0;
const SREG_Z: u8 = 1 << 1;
const SREG_N: u8 = 1 << 2;
const SREG_V: u8 = 1 << 3;
const SREG_S: u8 = 1 << 4;
const SREG_H: u8 = 1 << 5;
const SREG_T: u8 = 1 << 6;
const SREG_I: u8 = 1 << 7;

/// MCU architecture family supported by `probio-mcu`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McuArch {
    Avr8,
    ArmCortexM0,
    RiscV32,
}

impl McuArch {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Avr8 => "AVR8",
            Self::ArmCortexM0 => "ARM Cortex-M",
            Self::RiscV32 => "RISC-V RV32IMAC",
        }
    }
}

/// Supported microcontroller target variants across AVR8, ARM Cortex-M0/M0+, and RISC-V RV32IMAC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McuVariant {
    ATmega328P,
    ATmega2560,
    ATmega32U4,
    ATtiny85,
    Stm32F0,
    Stm32G0,
    Stm32F1,
    Stm32F4,
    Rp2040,
    Rv32Imac,
}

impl McuVariant {
    /// The chip a part name or symbol stands for. None for one whose programs would not run here:
    /// a chip of the same family with other registers does something else with them.
    #[must_use]
    pub fn from_name(raw: &str) -> Option<Self> {
        let up = raw.trim().to_ascii_uppercase();
        let has = |words: &[&str]| words.iter().any(|w| up.contains(w));
        // Pico is also the name of connectors and fuses.
        let is_pico = has(&["PICO"]) && has(&["RASPBERRY", "RPI", "PI_PICO", "PI PICO", "PI-PICO"])
            || matches!(
                up.rsplit(':').next(),
                Some("PICO" | "PICO W" | "PICO_W" | "PICO-W" | "PICOW" | "PICO H" | "PICO_H")
            );
        if (is_pico || has(&["RP2040"])) && !has(&["RP2350", "PICO2", "PICO_2", "PICO 2"]) {
            return Some(Self::Rp2040);
        }
        if has(&["NUCLEO"]) {
            // NUCLEO64-F411RE, NUCLEO-F103RB: the family of the chip on it.
            let family = [
                ("-F0", Self::Stm32F0),
                ("-G0", Self::Stm32G0),
                ("-F1", Self::Stm32F1),
                ("-F4", Self::Stm32F4),
            ];
            let found = family.iter().find(|(name, _)| up.contains(name));
            return found.map(|(_, chip)| *chip);
        }
        if has(&["MEGA2560", "MEGA2561", "MEGA1280", "MEGA1281", "MEGA640"]) {
            return Some(Self::ATmega2560);
        }
        if has(&["32U4", "16U4", "PRO MICRO", "PROMICRO", "PRO_MICRO"]) {
            return (!has(&["ESP32", "NRF", "RP2350"])).then_some(Self::ATmega32U4);
        }
        if has(&["ARDUINO", "GENUINO"]) && !has(&["MEGA328"]) {
            if has(&["LEONARDO", "MICRO", "YUN", "ESPLORA"]) {
                return Some(Self::ATmega32U4);
            }
            if has(&["MEGA"]) && !has(&["4809", "AVR"]) {
                return Some(Self::ATmega2560);
            }
            // The others have a 4809, or no AVR at all.
            let other = [
                "MEGA", "EVERY", "ESP32", "DUE", "ZERO", "MKR", "IOT", "BLE", "33", "R4",
            ];
            return (!has(&other)).then_some(Self::ATmega328P);
        }
        // An ATmega4808 or 4809 is of another family.
        if has(&["MEGA328", "MEGA168", "MEGA88", "MEGA48", "M328P"]) && !has(&["MEGA480"]) {
            Some(Self::ATmega328P)
        } else if has(&["TINY85", "TINY45", "TINY25"]) {
            Some(Self::ATtiny85)
        } else if has(&["STM32G0", "STM32C0", "CORTEX-M0+", "CORTEX_M0+"]) {
            Some(Self::Stm32G0)
        } else if has(&["STM32F0", "CORTEX-M0", "CORTEX_M0", "ARM_M0", "ARMM0"]) {
            Some(Self::Stm32F0)
        } else if has(&[
            "STM32F1",
            "BLUEPILL",
            "BLUE_PILL",
            "BLUE PILL",
            "MAPLE_MINI",
        ]) {
            Some(Self::Stm32F1)
        } else if has(&["STM32F4", "BLACKPILL", "BLACK_PILL", "BLACK PILL"]) {
            Some(Self::Stm32F4)
        } else if has(&["RV32"]) {
            Some(Self::Rv32Imac)
        } else {
            None
        }
    }

    /// What to know about a program for the chip `name` that runs on this one, if they differ.
    #[must_use]
    pub fn difference_from(self, name: &str) -> Option<&'static str> {
        let up = name.to_ascii_uppercase();
        match self {
            Self::Stm32G0 if up.contains("STM32C0") => {
                Some("simulated as an STM32G0, whose registers and pin functions may differ")
            }
            Self::Stm32F1 if up.contains("STM32F105") || up.contains("STM32F107") => {
                Some("simulated as an STM32F103, whose clock is set up in another way")
            }
            _ => None,
        }
    }

    /// The pin a symbol means by `name`, as the other functions here call it. An Arduino numbers
    /// its pins itself, and an RP2040's `GPIO7` is not one of a RISC-V chip.
    #[must_use]
    pub fn pin_named(self, symbol: &str, name: &str) -> String {
        let up = name.to_ascii_uppercase();
        let arduino = self.is_avr() && {
            let symbol = symbol.to_ascii_uppercase();
            ["ARDUINO", "GENUINO", "MICRO"]
                .iter()
                .any(|w| symbol.contains(w))
        };
        if arduino {
            for word in up.split(['/', ' ', '(', ')', ',']) {
                let pin = |start: char| {
                    let n = word.strip_prefix(start)?.parse().ok()?;
                    Chip::arduino_pin(self, start == 'A', n)
                };
                if let Some((port, bit)) = pin('D').or_else(|| pin('A')) {
                    return format!("P{}{bit}", char::from(LETTERS[port]));
                }
            }
            return match up.trim_start_matches('+') {
                "5V" => "VCC".to_string(),
                // Made on the board for others. The chip itself runs at 5 V.
                "3V3" | "3.3V" | "IOREF" => up,
                _ => canonical_mcu_pin(name),
            };
        }
        if self == Self::Rp2040 {
            let number = up.strip_prefix("GPIO").map(|rest| {
                rest.chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>()
            });
            if let Some(n) = number
                .and_then(|n| n.parse::<u8>().ok())
                .filter(|n| *n < 30)
            {
                return format!("GP{n}");
            }
            if up == "3V3_EN" {
                return up;
            }
            if symbol.to_ascii_uppercase().contains("NANO") {
                // The pins of an Arduino Nano RP2040 Connect: D0 to D13, then A0 to A5.
                const NANO: [u8; 20] = [
                    1, 0, 25, 15, 16, 17, 18, 19, 20, 21, 5, 7, 4, 6, 26, 27, 28, 29, 12, 13,
                ];
                let pin = |word: &str| {
                    let n = |start: char| word.strip_prefix(start)?.parse::<usize>().ok();
                    let analog = || n('A').filter(|n| *n < 6).map(|n| n + 14);
                    NANO.get(n('D').filter(|n| *n < 14).or_else(analog)?)
                };
                if let Some(n) = up.split('/').find_map(pin) {
                    return format!("GP{n}");
                }
            }
        }
        if matches!(self, Self::Stm32F1 | Self::Stm32F4) {
            let symbol = symbol.to_ascii_uppercase();
            let words = || up.split(['/', ' ', '~', '{', '}', '(', ')', '-']);
            if symbol.contains("MAPLE") {
                // The pins of a Maple Mini: D0 to D33.
                const MAPLE: [&str; 34] = [
                    "PB11", "PB10", "PB2", "PB0", "PA7", "PA6", "PA5", "PA4", "PA3", "PA2", "PA1",
                    "PA0", "PC15", "PC14", "PC13", "PB7", "PB6", "PB5", "PB4", "PB3", "PA15",
                    "PA14", "PA13", "PA12", "PA11", "PA10", "PA9", "PA8", "PB15", "PB14", "PB13",
                    "PB12", "PB8", "PB1",
                ];
                let pin = |w: &str| MAPLE.get(w.strip_prefix('D')?.parse::<usize>().ok()?);
                if let Some(pin) = words().find_map(pin) {
                    return (*pin).to_string();
                }
            } else if symbol.contains("PILL") {
                // Many symbols call the pins what is printed next to them: A0, B12, C13.
                let pin = |w: &str| port_pin_name(&format!("P{w}"));
                if let Some(pin) = words().find_map(pin) {
                    return pin;
                }
            }
            if words().any(|w| w == "BOOT0") {
                return "BOOT0".to_string();
            }
        }
        canonical_mcu_pin(name)
    }

    #[must_use]
    pub const fn arch(self) -> McuArch {
        match self {
            Self::ATmega328P | Self::ATmega2560 | Self::ATmega32U4 | Self::ATtiny85 => {
                McuArch::Avr8
            }
            Self::Stm32F0 | Self::Stm32G0 | Self::Stm32F1 | Self::Stm32F4 | Self::Rp2040 => {
                McuArch::ArmCortexM0
            }
            Self::Rv32Imac => McuArch::RiscV32,
        }
    }

    #[must_use]
    pub const fn is_avr(self) -> bool {
        matches!(self.arch(), McuArch::Avr8)
    }

    #[must_use]
    pub const fn flash_words(self) -> usize {
        match self {
            Self::ATmega328P | Self::ATmega32U4 => 16_384,
            Self::ATmega2560 => 131_072,
            Self::ATtiny85 => 4_096,
            Self::Stm32F0 | Self::Stm32G0 | Self::Rv32Imac => 262_144,
            // 2 MB, as on a Pico.
            Self::Stm32F1 => 524_288,
            Self::Stm32F4 | Self::Rp2040 => 1_048_576,
        }
    }

    #[must_use]
    pub const fn max_flash_bytes(self) -> usize {
        self.flash_words() * 2
    }

    #[must_use]
    pub const fn ram_end(self) -> u16 {
        match self {
            Self::ATmega328P => 0x08FF,
            Self::ATmega2560 => 0x21FF,
            Self::ATmega32U4 => 0x0AFF,
            Self::ATtiny85 => 0x025F,
            Self::Stm32F0
            | Self::Stm32G0
            | Self::Stm32F1
            | Self::Stm32F4
            | Self::Rp2040
            | Self::Rv32Imac => 0x3FFF,
        }
    }

    #[must_use]
    pub const fn default_clock_hz(self) -> f64 {
        match self {
            Self::ATmega328P
            | Self::ATmega2560
            | Self::ATmega32U4
            | Self::Stm32G0
            | Self::Rv32Imac => 16_000_000.0,
            Self::Rp2040 => 12_000_000.0,
            // The clock inside, which it starts with, or the usual crystal.
            Self::ATtiny85 | Self::Stm32F0 | Self::Stm32F1 | Self::Stm32F4 => 8_000_000.0,
        }
    }

    #[must_use]
    pub const fn adc_bits(self) -> u8 {
        match self.arch() {
            McuArch::Avr8 => 10,
            McuArch::ArmCortexM0 | McuArch::RiscV32 => 12,
        }
    }

    #[must_use]
    pub const fn adc_max_code(self) -> u16 {
        match self.arch() {
            McuArch::Avr8 => 1023,
            McuArch::ArmCortexM0 | McuArch::RiscV32 => 4095,
        }
    }

    #[must_use]
    pub const fn nominal_vdd_v(self) -> f64 {
        match self.arch() {
            McuArch::Avr8 => 5.0,
            McuArch::ArmCortexM0 | McuArch::RiscV32 => 3.3,
        }
    }

    #[must_use]
    pub const fn bor_threshold_v(self) -> f64 {
        match self.arch() {
            McuArch::Avr8 => 2.2,
            McuArch::ArmCortexM0 | McuArch::RiscV32 => 1.8,
        }
    }

    #[must_use]
    pub const fn pin_abs_max_ma(self) -> f64 {
        match self.arch() {
            McuArch::Avr8 => 40.0,
            McuArch::ArmCortexM0 | McuArch::RiscV32 => 25.0,
        }
    }

    #[must_use]
    pub const fn pin_warn_ma(self) -> f64 {
        match self.arch() {
            McuArch::Avr8 => 25.0,
            McuArch::ArmCortexM0 | McuArch::RiscV32 => 16.0,
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ATmega328P => "ATmega328P",
            Self::ATmega2560 => "ATmega2560",
            Self::ATmega32U4 => "ATmega32U4",
            Self::ATtiny85 => "ATtiny85",
            Self::Stm32F0 => "STM32F0 (Cortex-M0)",
            Self::Stm32G0 => "STM32G0 (Cortex-M0+)",
            Self::Stm32F1 => "STM32F1 (Cortex-M3)",
            Self::Stm32F4 => "STM32F4 (Cortex-M4F)",
            Self::Rp2040 => "RP2040 (Cortex-M0+)",
            Self::Rv32Imac => "RV32IMAC (RISC-V)",
        }
    }
}

/// Physical Thevenin electrical state driven by an AVR GPIO pin onto its SPICE net.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct McuPinDrive {
    /// Target open-circuit voltage (`V_gnd` or `V_vcc`).
    pub voltage_v: f64,
    /// Output conductance `G = 1 / R_out` in Siemens (`1/30` S push-pull, `1/35k` S pull-up, `1e-7` S Hi-Z).
    pub conductance_s: f64,
    /// Human-readable pin mode (`OUT·H`, `OUT·L`, `PWM·H`, `PWM·L`, `IN·PU`, `IN·Z`, `RST`).
    pub mode_tag: &'static str,
}

/// Complete live telemetry snapshot returned to the Probio UI & CLI after simulation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McuTelemetry {
    pub reference: String,
    pub variant: String,
    #[serde(default)]
    pub arch: String,
    pub f_cpu_hz: f64,
    pub cycles_executed: u64,
    pub pc_word: u32,
    pub vcc_v: f64,
    pub in_reset: bool,
    pub adc_last: u16,
    #[serde(default)]
    pub adc_bits: u8,
    pub uart_tx: String,
    #[serde(default)]
    pub pc_symbol: Option<String>,
    pub pin_states: HashMap<String, String>,
    #[serde(default)]
    pub registers: HashMap<String, u32>,
    /// The first times that what is watched for happened.
    #[serde(default)]
    pub moments: Vec<McuMoment>,
    /// How often it happened in all.
    #[serde(default)]
    pub moment_count: usize,
    /// Parts of the chip that the program uses and that do nothing here.
    #[serde(default)]
    pub not_simulated: Vec<String>,
    /// What the program does that can't work on the real chip either, and does not stop it.
    #[serde(default)]
    pub mistakes: Vec<String>,
    /// Why the program stopped, if it crashed.
    #[serde(default)]
    pub fault: Option<String>,
}

/// Complete pure-Rust AVR microcontroller runtime state (clonable for SPICE step rollback!).
#[derive(Debug, Clone)]
pub struct AvrMcu {
    pub variant: McuVariant,
    pub f_cpu_hz: f64,
    chip: &'static Chip,
    flash: Arc<[u16]>,
    /// Registers and memory, by their address.
    data: Vec<u8>,
    eeprom: Vec<u8>,
    pc: usize,
    cycles: u64,
    sei_delay: bool,
    timers: [Timer; 6],
    /// The compare values of Timer4 of an ATmega32U4, which have 10 bits: A, B, the top and D.
    fourth: [u16; 4],
    /// Something happened that may interrupt the program.
    attention: bool,
    /// The upper half of a 16-bit register, held between the two accesses to it.
    held_byte: u8,
    sleeping: bool,
    adc_cycles_left: u32,
    adc_last: u16,
    /// Voltages of the pins of each port.
    analog: [[f64; 8]; 11],
    /// Pins that are in the circuit, and those of them that read high.
    wired: [u8; 11],
    high: [u8; 11],
    uarts: [Uart; 4],
    /// What the user sends to it, on its first serial port.
    typed: VecDeque<u8>,
    /// What it sent on each serial port.
    logs: [Log; 4],
    spi: Spi,
    i2c: I2c,
    /// What the bus does: a status for `TWSR` once it is over.
    i2c_status: u8,
    missing: BTreeSet<&'static str>,
    vcc_v: f64,
    gnd_v: f64,
    aref_v: Option<f64>,
    in_brownout_reset: bool,
    in_pin_reset: bool,
    /// Cycles that passed in reset.
    held_cycles: u64,
    /// Cycles of the last instruction that have not passed yet.
    owed: u32,
    /// Committed simulation timestamp (`s`) matching `self.cycles`.
    sim_time_s: f64,
}

impl AvrMcu {
    /// Construct a new AVR core loaded with a real Intel HEX firmware image.
    pub fn from_ihex(
        variant: McuVariant,
        f_cpu_hz: f64,
        hex_text: &str,
    ) -> Result<Self, IHexError> {
        let flash = parse_ihex_to_avr_flash(hex_text, variant.flash_words())?;
        Ok(Self::from_flash_words(variant, f_cpu_hz, flash))
    }

    /// Construct a new AVR core directly from decoded Flash words (used by both `.hex` and `.elf` loaders).
    #[must_use]
    pub fn from_flash_words(variant: McuVariant, f_cpu_hz: f64, mut flash: Vec<u16>) -> Self {
        let min_words = variant.flash_words();
        if flash.len() < min_words {
            flash.resize(min_words, 0xFFFF);
        }
        let mut mcu = Self {
            variant,
            f_cpu_hz: f_cpu_hz.clamp(1e3, 32e6),
            chip: Chip::of(variant),
            flash: flash.into(),
            data: vec![0_u8; (usize::from(variant.ram_end()) + 1).max(TINY_REST + 0x40)],
            eeprom: vec![
                0xFF_u8;
                if variant == McuVariant::ATmega2560 {
                    4096
                } else {
                    1024
                }
            ],
            pc: 0,
            cycles: 0,
            sei_delay: false,
            timers: Default::default(),
            fourth: [0; 4],
            attention: false,
            held_byte: 0,
            sleeping: false,
            adc_cycles_left: 0,
            adc_last: 0,
            analog: [[0.0; 8]; 11],
            wired: [0; 11],
            high: [0; 11],
            uarts: Default::default(),
            typed: VecDeque::new(),
            logs: Default::default(),
            spi: Spi::default(),
            i2c: I2c::default(),
            i2c_status: 0,
            missing: BTreeSet::new(),
            vcc_v: 5.0,
            gnd_v: 0.0,
            aref_v: None,
            in_brownout_reset: false,
            in_pin_reset: false,
            held_cycles: 0,
            owed: 0,
            sim_time_s: 0.0,
        };
        mcu.reset();
        mcu
    }

    /// Queue incoming serial bytes for `USART0`.
    pub fn queue_uart_rx(&mut self, bytes: &[u8]) {
        self.typed.extend(bytes);
        self.typed.truncate(1024);
    }

    /// How long a bit takes on the serial port whose registers start at `base`.
    fn uart_bit_cycles(&self, base: usize) -> u32 {
        let d = &self.data[base..];
        let ubrr = u32::from(d[UBRRL]) | (u32::from(d[UBRRH] & 0x0F) << 8);
        let twice = (d[UCSRA] & (1 << 1)) != 0;
        (ubrr + 1) * if twice { 8 } else { 16 }
    }

    pub fn reset(&mut self) {
        self.data.fill(0);
        let ram_end = self.variant.ram_end();
        self.data[SPL] = (ram_end & 0xFF) as u8;
        self.data[SPH] = ((ram_end >> 8) & 0xFF) as u8;
        for port in self.chip.serial {
            // Room for a byte, and 8 bits with one to stop.
            self.data[port.base + UCSRA] = 1 << 5;
            self.data[port.base + UCSRC] = 0x06;
        }
        self.fourth = [0, 0, 0xFF, 0];
        self.data[TWSR] = 0xF8;
        self.pc = 0;
        self.sei_delay = false;
        self.timers = Default::default();
        self.sleeping = false;
        self.adc_cycles_left = 0;
        self.uarts = Default::default();
        self.spi = Spi::default();
        self.i2c = I2c::default();
    }

    /// Full simulation-epoch reset (used before warm `alterparam` reruns at `t = 0`).
    pub fn reset_epoch(&mut self) {
        self.reset();
        self.typed.clear();
        self.eeprom.fill(0xFF);
        self.cycles = 0;
        self.held_cycles = 0;
        self.owed = 0;
        self.sim_time_s = 0.0;
        self.adc_last = 0;
        self.logs.iter_mut().for_each(Log::clear);
        self.analog = [[0.0; 8]; 11];
        self.wired = [0; 11];
        self.high = [0; 11];
        self.missing.clear();
        self.aref_v = None;
        self.in_brownout_reset = false;
        self.in_pin_reset = false;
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
        let mut all = self.logs[0].text();
        for (k, log) in self.logs.iter().enumerate().skip(1) {
            let text = log.text();
            if !text.is_empty() {
                let gap = if all.is_empty() { "" } else { "\n" };
                all = format!("{all}{gap}Serial{k}: {text}");
            }
        }
        all
    }

    #[must_use]
    pub const fn sim_time_s(&self) -> f64 {
        self.sim_time_s
    }

    /// Update continuous analog pin voltages from `libngspice` (including `VCC`, `GND`, `AREF`, `RESET`/`PC6`).
    pub fn set_analog_pin_voltage(&mut self, pin_name: &str, volts: f64) {
        if !volts.is_finite() {
            return;
        }
        let up = canonical_avr_pin(pin_name);
        if matches!(up.as_str(), "VCC" | "AVCC" | "VDD") {
            self.vcc_v = volts;
        } else if matches!(up.as_str(), "GND" | "AGND" | "VSS") {
            self.gnd_v = volts;
        } else if up == "AREF" {
            self.aref_v = Some(volts);
        } else {
            let v_rail = (self.vcc_v - self.gnd_v).max(0.5);
            let rel = volts - self.gnd_v;
            let reset = match self.variant {
                McuVariant::ATtiny85 => "PB5",
                McuVariant::ATmega328P => "PC6",
                _ => "RESET",
            };
            if up == "RESET" || up == reset {
                if rel < 0.25 * v_rail {
                    if !self.in_pin_reset {
                        self.in_pin_reset = true;
                        self.reset();
                    }
                } else if rel > 0.6 * v_rail {
                    self.in_pin_reset = false;
                }
            }
            if let Some((port, bit)) = self.port_pin(&up) {
                let mask = 1 << bit;
                self.analog[port][bit] = volts;
                self.wired[port] |= mask;
                let before = self.high[port] & mask != 0;
                let now = rel > 0.6 * v_rail || (before && rel >= 0.3 * v_rail);
                if now != before {
                    self.high[port] ^= mask;
                    self.record_edge(port, mask, now);
                }
            }
        }
        let supply = self.vcc_v - self.gnd_v;
        if supply < 2.2 {
            if !self.in_brownout_reset {
                self.in_brownout_reset = true;
                self.reset();
            }
        } else {
            self.in_brownout_reset = false;
        }
    }

    const fn is_tiny(&self) -> bool {
        matches!(self.variant, McuVariant::ATtiny85)
    }

    const fn is_u4(&self) -> bool {
        matches!(self.variant, McuVariant::ATmega32U4)
    }

    /// The port, by its place in [`PORTS`], and bit of a pin such as `PD6`.
    pub(crate) fn port_pin(&self, pin: &str) -> Option<(usize, usize)> {
        let &[b'P', port, bit] = pin.as_bytes() else {
            return None;
        };
        let port = LETTERS.iter().position(|letter| *letter == port)?;
        let bit = usize::from(bit.checked_sub(b'0')?);
        (bit < 8 && self.chip.has_port(port)).then_some((port, bit))
    }

    /// What reads as high: a pin that is an output has the level it is given.
    fn read_port(&self, port: usize) -> u8 {
        let (ddr, out) = (PORTS[port] + 1, PORTS[port] + 2);
        let mut driven = self.data[out];
        for &((at, bit), timer, side) in self.chip.outputs {
            if at == port {
                if let Some(high) = self.timers[timer].output(side) {
                    driven = driven & !(1 << bit) | u8::from(high) << bit;
                }
            }
        }
        let wired = self.high[port] & self.wired[port] | self.data[out] & !self.wired[port];
        driven & self.data[ddr] | wired & !self.data[ddr]
    }

    fn is_high(&self, port: usize, bit: usize) -> bool {
        self.read_port(port) >> bit & 1 != 0
    }

    /// The level a timer gives a pin it has taken over.
    fn timer_output(&self, port: usize, bit: usize) -> Option<bool> {
        let mut all = self.chip.outputs.iter();
        all.find_map(|(pin, timer, side)| {
            (*pin == (port, bit)).then(|| self.timers[*timer].output(*side))?
        })
    }

    /// What an external interrupt waits for: 0 a low level, 1 any change, 2 a falling edge, 3 a
    /// rising one.
    fn waits_for(&self, k: usize) -> u8 {
        self.data[if k < 4 { EICRA } else { EICRB }] >> (2 * (k % 4)) & 3
    }

    /// A pin changed: note it for the interrupts on pins.
    fn record_edge(&mut self, port: usize, mask: u8, now: bool) {
        if self.in_reset() {
            return;
        }
        self.attention = true;
        for (k, pin) in self.chip.external.iter().enumerate() {
            if pin.is_some_and(|(at, bit)| at == port && mask == 1 << bit) {
                let wanted = match self.waits_for(k) {
                    0 => false, // A low level counts while it lasts, not when it starts.
                    1 => true,
                    2 => !now,
                    _ => now,
                };
                self.data[EIFR] |= u8::from(wanted) << k;
            }
        }
        for &(at, pins, group, shift) in self.chip.changes {
            if at == port && self.data[PCMSK0 + usize::from(group)] & (mask & pins) << shift != 0 {
                self.data[PCIFR] |= 1 << group;
            }
        }
    }

    /// Advance the AVR core cleanly up to absolute simulation time `target_time_s`.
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
                self.step_instruction();
            }
            // The clock of a fast SPI bus switches more than once in an instruction.
            let cycles = if self.spi.is_busy() { 1 } else { self.owed };
            self.owed -= cycles;
            self.tick_peripherals(cycles);
        }
    }

    /// Query the real physical Thevenin drive `(voltage_v, conductance_s)` of an AVR GPIO pin.
    #[must_use]
    pub fn pin_drive(&self, pin_name: &str) -> McuPinDrive {
        self.drive_at(self.port_pin(&canonical_avr_pin(pin_name)))
    }

    /// The same for a pin of a port, as `port_pin` gives it.
    pub(crate) fn drive_at(&self, pin: Option<(usize, usize)>) -> McuPinDrive {
        let drive = |voltage_v, conductance_s, mode_tag| McuPinDrive {
            voltage_v,
            conductance_s,
            mode_tag,
        };
        if self.in_reset() {
            return drive(self.gnd_v, 1e-7, "RST");
        }
        let Some((port, bit)) = pin else {
            return drive(self.gnd_v, 1e-7, "NC");
        };
        for (serial, uart) in self.chip.serial.iter().zip(&self.uarts) {
            let on = self.data[serial.base + UCSRB] & (1 << 3) != 0 || uart.is_sending();
            if serial.tx == (port, bit) && on {
                return if uart.line() {
                    drive(self.vcc_v, 1.0 / 30.0, "TX·H")
                } else {
                    drive(self.gnd_v, 1.0 / 30.0, "TX·L")
                };
            }
        }
        // TWI only pulls its two pins low.
        if self.chip.i2c.contains(&(port, bit)) && self.data[TWCR] & (1 << 2) != 0 {
            let (low, tags) = if self.chip.i2c[1] == (port, bit) {
                (self.i2c.data_low, ["SDA·Z", "SDA·L"])
            } else {
                (self.i2c.clock_low, ["SCL·Z", "SCL·L"])
            };
            return if low {
                drive(self.gnd_v, 1.0 / 35.0, tags[1])
            } else if self.data[PORTS[port] + 2] >> bit & 1 != 0 {
                drive(self.vcc_v, 1.0 / 35_000.0, tags[0])
            } else {
                drive(self.vcc_v, 1e-7, tags[0])
            };
        }
        let mask = 1_u8 << bit;
        let (ddr, out) = (PORTS[port] + 1, PORTS[port] + 2);
        let is_output = (self.data[ddr] & mask) != 0;
        let port_bit = (self.data[out] & mask) != 0;

        if is_output {
            let output = |high: bool, tags: [&'static str; 2]| McuPinDrive {
                voltage_v: if high { self.vcc_v } else { self.gnd_v },
                conductance_s: 1.0 / 30.0,
                mode_tag: tags[usize::from(high)],
            };
            // SPI as the controlling side has two pins.
            let [clock, data, _] = self.chip.spi;
            if self.data[SPCR] & 0x50 == 0x50 {
                let rests_high = self.data[SPCR] & 1 << 3 != 0;
                if clock == (port, bit) {
                    return output(self.spi.clock() != rests_high, ["SCK·L", "SCK·H"]);
                } else if data == (port, bit) {
                    return output(self.spi.data(), ["MOSI·L", "MOSI·H"]);
                }
            }
            if let Some(high) = self.timer_output(port, bit) {
                return output(high, ["PWM·L", "PWM·H"]);
            }
            McuPinDrive {
                voltage_v: if port_bit { self.vcc_v } else { self.gnd_v },
                conductance_s: 1.0 / 30.0,
                mode_tag: if port_bit { "OUT·H" } else { "OUT·L" },
            }
        } else if port_bit {
            McuPinDrive {
                voltage_v: self.vcc_v,
                conductance_s: 1.0 / 35_000.0,
                mode_tag: "IN·PU",
            }
        } else {
            McuPinDrive {
                voltage_v: self.gnd_v,
                conductance_s: 1e-7,
                mode_tag: "IN·Z",
            }
        }
    }

    /// Build a live telemetry snapshot for the Probio Inspector & CLI.
    #[must_use]
    pub fn telemetry(&self, reference: &str, watched_pins: &[String]) -> McuTelemetry {
        let mut pin_states = HashMap::new();
        for p in watched_pins {
            let up = canonical_avr_pin(p);
            if matches!(up.as_str(), "VCC" | "AVCC" | "VDD" | "GND" | "AGND" | "VSS") {
                continue;
            }
            let d = self.pin_drive(&up);
            pin_states.insert(up, d.mode_tag.to_string());
        }
        let mut registers = HashMap::new();
        let sp = u32::from(self.data[SPL]) | (u32::from(self.data[SPH]) << 8);
        registers.insert("PC".to_string(), (u32::try_from(self.pc).unwrap_or(0)) * 2);
        registers.insert("SP".to_string(), sp);
        registers.insert("SREG".to_string(), u32::from(self.data[SREG]));
        for (r, &v) in self.data.iter().enumerate().take(21).skip(16) {
            registers.insert(format!("R{r}"), u32::from(v));
        }
        McuTelemetry {
            reference: reference.to_string(),
            variant: self.variant.label().to_string(),
            arch: self.variant.arch().label().to_string(),
            f_cpu_hz: self.f_cpu_hz,
            cycles_executed: self.cycles - self.held_cycles,
            pc_word: u32::try_from(self.pc).unwrap_or(0),
            vcc_v: self.vcc_v - self.gnd_v,
            in_reset: self.in_reset(),
            adc_last: self.adc_last,
            adc_bits: self.variant.adc_bits(),
            uart_tx: self.uart_tx(),
            pc_symbol: None,
            pin_states,
            registers,
            moments: Vec::new(),
            moment_count: 0,
            not_simulated: self.missing.iter().map(ToString::to_string).collect(),
            mistakes: Vec::new(),
            fault: None,
        }
    }

    /// Where a register or memory byte of an ATtiny85 is kept. The memory starts right after the
    /// registers there, where an ATmega328P has more of them.
    fn tiny_slot(addr: usize) -> usize {
        match addr {
            0x60..=0x25F => addr - 0x60 + 0x100,
            // No memory there.
            0x260.. => usize::MAX,
            TINY_TCCR0B => TCCR0B,
            0x20..=0x5C => TINY
                .iter()
                .find(|(tiny, _)| *tiny == addr)
                .map_or(TINY_REST + addr - 0x20, |(_, slot)| *slot),
            _ => addr,
        }
    }

    fn read_data(&mut self, addr: usize) -> u8 {
        if self.is_tiny() {
            let d = &self.data;
            // The flags and masks of the timers and pins are in other places in their registers.
            return match addr {
                TINY_TIFR | TINY_TIMSK => {
                    let v = d[if addr == TINY_TIFR { TIFR0 } else { TIMSK0 }];
                    (v & 1) << 1 | (v & 2) << 3 | (v & 4) << 1
                }
                TINY_GIFR | TINY_GIMSK => {
                    let (int, pin) = if addr == TINY_GIFR {
                        (EIFR, PCIFR)
                    } else {
                        (EIMSK, PCICR)
                    };
                    (d[int] & 1) << 6 | (d[pin] & 1) << 5
                }
                _ => self.read_slot(Self::tiny_slot(addr)),
            };
        }
        self.read_slot(addr)
    }

    fn write_data(&mut self, addr: usize, val: u8) {
        if !self.is_tiny() {
            return self.write_slot(addr, val);
        }
        match addr {
            TINY_TIFR | TINY_TIMSK => {
                let v = (val >> 1) & 1 | (val >> 3) & 2 | (val >> 1) & 4;
                self.write_slot(if addr == TINY_TIFR { TIFR0 } else { TIMSK0 }, v);
            }
            TINY_GIFR | TINY_GIMSK => {
                let (int, pin) = if addr == TINY_GIFR {
                    (EIFR, PCIFR)
                } else {
                    (EIMSK, PCICR)
                };
                self.write_slot(int, val >> 6 & 1);
                self.write_slot(pin, val >> 5 & 1);
            }
            TINY_MCUCR => {
                self.data[EICRA] = val & 3;
                self.data[SMCR] = val >> 5 & 1;
                self.data[TINY_REST + TINY_MCUCR - 0x20] = val;
            }
            _ => {
                match addr {
                    0x50 if val & 0xF != 0 => self.missing.insert("Timer1"),
                    0x2D if val & 0x30 != 0 => self.missing.insert("USI (I²C and SPI)"),
                    0x41 if val & 0x48 != 0 => self.missing.insert("Watchdog"),
                    _ => false,
                };
                self.write_slot(Self::tiny_slot(addr), val);
            }
        }
    }

    fn read_slot(&mut self, addr: usize) -> u8 {
        if addr >= self.chip.ram_start {
            return self.data.get(addr).copied().unwrap_or(0);
        }
        match addr {
            TCNT0 => self.timers[0].count as u8,
            TCNT2 if !self.is_u4() => self.timers[2].count as u8,
            SPDR => {
                self.data[SPSR] &= !(1 << 7);
                self.data[SPDR]
            }
            _ => self.read_numbered(addr),
        }
    }

    /// The registers of what a chip has several of: ports, 16-bit timers and serial ports.
    fn read_numbered(&mut self, addr: usize) -> u8 {
        if let Some((port, 0)) = self.chip.port_at(addr) {
            return self.read_port(port);
        }
        // Reading the lower half keeps the upper one as it was then.
        let (n, low) = match self.chip.wide_timer_at(addr) {
            Some((n, TCNT)) => (n, true),
            Some((n, at)) if at == TCNT + 1 => (n, false),
            _ if self.is_u4() && addr == TCNT4 => (4, true),
            _ if self.is_u4() && addr == TC4H => (4, false),
            _ => {
                let mut ports = self.chip.serial.iter();
                if let Some(k) = ports.position(|port| port.base + UDR == addr) {
                    let byte = self.uarts[k].take().unwrap_or(self.data[addr]);
                    self.data[addr] = byte;
                    self.show_uart(k);
                }
                return self.data[addr];
            }
        };
        if low {
            self.held_byte = (self.timers[n].count >> 8) as u8;
            self.timers[n].count as u8
        } else {
            self.held_byte
        }
    }

    /// Bring the flags in `UCSRnA` up to date.
    fn show_uart(&mut self, k: usize) {
        let flags = self.chip.serial[k].base + UCSRA;
        self.data[flags] = self.data[flags] & !(1 << 7 | 1 << 5)
            | u8::from(self.uarts[k].has_received()) << 7
            | u8::from(self.uarts[k].has_room()) << 5;
    }

    /// Whether `write_numbered` had something to do.
    fn write_numbered(&mut self, addr: usize, val: u8) -> bool {
        if let Some((port, which)) = self.chip.port_at(addr) {
            if which == 0 {
                // Writing ones to PINx switches the outputs over.
                self.data[PORTS[port] + 2] ^= val;
            } else {
                self.data[addr] = val;
            }
            return true;
        }
        if let Some((n, at)) = self.chip.wide_timer_at(addr) {
            match at {
                // The upper half waits for the lower one, so that both change at once.
                TCNT..=OCRC_END if at % 2 == 1 => self.held_byte = val,
                TCNT => self.timers[n].count = u32::from(self.held_byte) << 8 | u32::from(val),
                ICR..=OCRC_END => {
                    self.data[addr] = val;
                    self.data[addr + 1] = self.held_byte;
                    self.set_up_timers();
                }
                _ => {
                    self.data[addr] = val;
                    self.set_up_timers();
                }
            }
            return true;
        }
        if self.is_u4() && self.write_u4(addr, val) {
            return true;
        }
        let bases = self.chip.serial.iter().map(|port| port.base);
        let mut ports = bases.enumerate();
        let Some((k, base)) = ports.find(|(_, base)| [base + UCSRA, base + UDR].contains(&addr))
        else {
            return false;
        };
        if addr == base + UDR {
            if self.data[base + UCSRB] & 1 << 3 != 0 {
                self.logs[k].push(val);
                self.uarts[k].send(val, self.uart_bit_cycles(base));
                self.show_uart(k);
            }
        } else {
            // Two settings, a flag to clear, and flags that only the port itself sets.
            let kept = self.data[addr] & !(val & 1 << 6) & !3;
            self.data[addr] = kept | val & 3;
        }
        true
    }

    /// Registers that only an ATmega32U4 has, or has something else at.
    fn write_u4(&mut self, addr: usize, val: u8) -> bool {
        match addr {
            // The clock for USB is steady at once.
            PLLCSR => self.data[addr] = val & !1 | val >> 1 & 1,
            PLLFRQ => {
                if val & 0x30 != 0 {
                    self.missing.insert("Timer4's own fast clock");
                }
                self.data[addr] = val;
            }
            USBCON => {
                if val & 1 << 7 != 0 {
                    self.missing.insert("USB (and Serial, which goes over it)");
                }
                self.data[addr] = val;
            }
            TC4H => self.held_byte = val & 3,
            TCNT4 => self.timers[4].count = u32::from(self.held_byte) << 8 | u32::from(val),
            OCR4A..=OCR4D => {
                self.data[addr] = val;
                self.fourth[addr - OCR4A] = u16::from(self.held_byte) << 8 | u16::from(val);
                self.set_up_timers();
            }
            TCCR4A..=TCCR4D => {
                self.data[addr] = val;
                self.set_up_timers();
            }
            _ => return false,
        }
        true
    }

    fn write_slot(&mut self, addr: usize, val: u8) {
        if addr >= self.chip.ram_start {
            if let Some(byte) = self.data.get_mut(addr) {
                *byte = val;
            }
            return;
        }
        self.attention = true;
        match addr {
            // Flags are cleared by writing ones to them.
            _ if TIFR.contains(&addr) => self.data[addr] &= !val,
            EIFR | PCIFR => self.data[addr] &= !val,
            EECR => {
                self.data[EECR] = val;
                let at = (usize::from(self.data[EEARL]) | (usize::from(self.data[EEARH]) << 8))
                    % self.eeprom.len();
                if (val & (1 << 0)) != 0 {
                    self.data[EEDR] = self.eeprom[at];
                    self.data[EECR] &= !(1 << 0);
                } else if (val & (1 << 1)) != 0 {
                    self.eeprom[at] = self.data[EEDR];
                    self.data[EECR] &= !((1 << 1) | (1 << 2));
                }
            }
            TCNT0 => self.timers[0].count = u32::from(val),
            TCNT2 if !self.is_u4() => self.timers[2].count = u32::from(val),
            TCCR0A | TCCR0B | OCR0A | OCR0B | TCCR2A | TCCR2B | OCR2A | OCR2B => {
                self.data[addr] = val;
                self.set_up_timers();
            }
            SPDR => {
                self.data[SPSR] &= !(1 << 7);
                let control = self.data[SPCR];
                if control & 0x50 == 0x50 {
                    let divider = [4, 16, 64, 128][usize::from(control & 3)];
                    let half = divider / 2 / if self.data[SPSR] & 1 == 0 { 1 } else { 2 };
                    let byte = if control & 1 << 5 == 0 {
                        val
                    } else {
                        val.reverse_bits()
                    };
                    self.spi.send(byte, half, control & 1 << 2 != 0);
                }
            }
            SPSR => self.data[SPSR] = self.data[SPSR] & 0x80 | val & 1,
            TWCR => self.control_bus(val),
            ADCSRA => {
                // A conversion that has started goes on. The flag is cleared by writing a one.
                let before = self.data[ADCSRA];
                let running = before & 1 << 6;
                let flag = before & !val & 1 << 4;
                self.data[ADCSRA] = val & !(1 << 4) | flag | running;
                if val & 1 << 7 == 0 {
                    self.data[ADCSRA] &= !(1 << 6);
                    self.adc_cycles_left = 0;
                } else if val & 1 << 6 != 0 && running == 0 {
                    // The first one after switching it on takes longer.
                    let clocks = if before & 1 << 7 == 0 { 25 } else { 13 };
                    self.adc_cycles_left = clocks * self.adc_prescale();
                }
            }
            _ => {
                if self.write_numbered(addr, val) {
                    return;
                }
                if addr == WDTCSR && val & 0x48 != 0 {
                    self.missing.insert("Watchdog");
                }
                if let Some(byte) = self.data.get_mut(addr) {
                    *byte = val;
                }
            }
        }
    }

    fn adc_prescale(&self) -> u32 {
        1 << (self.data[ADCSRA] & 7).max(1)
    }

    fn set_up_timers(&mut self) {
        let d = &self.data;
        let wide = |low: usize| u16::from_le_bytes([d[low], d[low + 1]]);
        self.timers[0].setup = Setup::narrow([d[TCCR0A], d[TCCR0B]], [d[OCR0A], d[OCR0B]], false);
        self.timers[2].setup = Setup::narrow([d[TCCR2A], d[TCCR2B]], [d[OCR2A], d[OCR2B]], true);
        for (n, base) in WIDE {
            if self.chip.wide_timer_at(base).is_some() {
                let third = self.chip.ports > 0b111;
                self.timers[n].setup = Setup::wide(
                    [d[base], d[base + 1]],
                    [
                        Some(wide(base + OCRA)),
                        Some(wide(base + OCRA + 2)),
                        third.then(|| wide(base + OCRC)),
                    ],
                    wide(base + ICR),
                );
            }
        }
        if self.is_u4() {
            let [a, b, top, other] = self.fourth;
            let control = [d[TCCR4A], d[TCCR4A + 1], d[TCCR4A + 2], d[TCCR4D]];
            self.timers[4].setup = Setup::fourth(control, [a, b, other], top);
        }
    }

    /// A write to `TWCR`. Writing a one to its flag lets the bus go on to the next step.
    fn control_bus(&mut self, val: u8) {
        let flag = if val & 1 << 7 == 0 {
            self.data[TWCR] & 1 << 7
        } else {
            0
        };
        self.data[TWCR] = val & 0x7F | flag;
        if val & 0x84 != 0x84 {
            return;
        }
        let period = 16 + ((2 * u32::from(self.data[TWBR])) << (2 * (self.data[TWSR] & 3)));
        let before = self.data[TWSR] & 0xF8;
        self.i2c_status = if val & 1 << 4 != 0 {
            self.i2c.stop(period);
            0xF8
        } else if val & 1 << 5 != 0 {
            self.i2c.start(period);
            if before == 0xF8 {
                0x08
            } else {
                0x10
            }
        } else if matches!(before, 0x40 | 0x50) {
            let more = val & 1 << 6 != 0;
            self.i2c.read(more, period);
            if more {
                0x50
            } else {
                0x58
            }
        } else {
            let byte = self.data[TWDR];
            self.i2c.write(byte, period);
            match (before, byte & 1) {
                (0x08 | 0x10, 0) => 0x18,
                (0x08 | 0x10, _) => 0x40,
                _ => 0x28,
            }
        };
    }

    fn sp(&self) -> usize {
        usize::from(self.data[SPL]) | (usize::from(self.data[SPH]) << 8)
    }

    fn set_sp(&mut self, sp: usize) {
        self.data[SPL] = (sp & 0xFF) as u8;
        self.data[SPH] = ((sp >> 8) & 0xFF) as u8;
    }

    fn push_u8(&mut self, v: u8) {
        let sp = self.sp();
        self.write_data(sp, v);
        self.set_sp(sp.saturating_sub(1));
    }

    fn pop_u8(&mut self) -> u8 {
        let sp = self.sp().wrapping_add(1);
        self.set_sp(sp);
        self.read_data(sp)
    }

    fn push_pc(&mut self, addr: usize) {
        for k in 0..self.chip.return_bytes {
            self.push_u8((addr >> (8 * k) & 0xFF) as u8);
        }
    }

    fn pop_pc(&mut self) -> usize {
        (0..self.chip.return_bytes).fold(0, |pc, _| pc << 8 | usize::from(self.pop_u8()))
    }

    /// The cycles that a call or return takes more where addresses are longer.
    const fn longer(&self) -> u32 {
        self.chip.return_bytes - 2
    }

    /// A byte of the program.
    fn flash_byte(&self, at: usize) -> u8 {
        let word = self.flash.get(at / 2).copied().unwrap_or(0);
        word.to_le_bytes()[at % 2]
    }

    fn set_sreg_bit(&mut self, mask: u8, on: bool) {
        if on {
            self.data[SREG] |= mask;
        } else {
            self.data[SREG] &= !mask;
        }
    }

    fn update_zn_logic(&mut self, r: u8) {
        let n = (r & 0x80) != 0;
        let z = r == 0;
        self.set_sreg_bit(SREG_V, false);
        self.set_sreg_bit(SREG_N, n);
        self.set_sreg_bit(SREG_S, n);
        self.set_sreg_bit(SREG_Z, z);
    }

    fn update_add_flags(&mut self, rd: u8, rr: u8, r: u8) {
        let h = (((rd & rr) | (rr & !r) | (!r & rd)) & 0x08) != 0;
        let v = (((rd & rr & !r) | (!rd & !rr & r)) & 0x80) != 0;
        let n = (r & 0x80) != 0;
        let c = (((rd & rr) | (rr & !r) | (!r & rd)) & 0x80) != 0;
        self.set_sreg_bit(SREG_H, h);
        self.set_sreg_bit(SREG_V, v);
        self.set_sreg_bit(SREG_N, n);
        self.set_sreg_bit(SREG_S, n ^ v);
        self.set_sreg_bit(SREG_Z, r == 0);
        self.set_sreg_bit(SREG_C, c);
    }

    fn update_sub_flags(&mut self, rd: u8, rr: u8, r: u8, keep_z: bool) {
        let h = (((!rd & rr) | (rr & r) | (r & !rd)) & 0x08) != 0;
        let v = (((rd & !rr & !r) | (!rd & rr & r)) & 0x80) != 0;
        let n = (r & 0x80) != 0;
        let c = (((!rd & rr) | (rr & r) | (r & !rd)) & 0x80) != 0;
        self.set_sreg_bit(SREG_H, h);
        self.set_sreg_bit(SREG_V, v);
        self.set_sreg_bit(SREG_N, n);
        self.set_sreg_bit(SREG_S, n ^ v);
        if keep_z {
            if r != 0 {
                self.set_sreg_bit(SREG_Z, false);
            }
        } else {
            self.set_sreg_bit(SREG_Z, r == 0);
        }
        self.set_sreg_bit(SREG_C, c);
    }

    fn reg16(&self, lo_reg: usize) -> usize {
        usize::from(self.data[lo_reg]) | (usize::from(self.data[lo_reg + 1]) << 8)
    }

    fn set_reg16(&mut self, lo_reg: usize, val: usize) {
        self.data[lo_reg] = (val & 0xFF) as u8;
        self.data[lo_reg + 1] = ((val >> 8) & 0xFF) as u8;
    }

    fn is_two_word_opcode(op: u16) -> bool {
        (op & 0xFE0F) == 0x9000 // LDS
            || (op & 0xFE0F) == 0x9200 // STS
            || (op & 0xFE0E) == 0x940C // JMP
            || (op & 0xFE0E) == 0x940E // CALL
    }

    fn step_instruction(&mut self) {
        // Dispatch enabled hardware interrupts when global I-flag is set (honoring 1-instruction SEI delay!)
        if self.sei_delay {
            self.sei_delay = false;
        } else if self.attention
            && (self.data[SREG] & SREG_I) != 0
            && self.dispatch_pending_interrupt()
        {
            return;
        }
        if self.sleeping {
            self.owed = 4;
            return;
        }

        let op = self.flash.get(self.pc).copied().unwrap_or(0);
        self.pc = (self.pc + 1) % self.flash.len();
        let mut cyc = 1_u32;

        let d5 = usize::from((op >> 4) & 0x1F);
        let r5 = usize::from((op & 0x0F) | ((op >> 5) & 0x10));
        let d4 = usize::from(16 + ((op >> 4) & 0x0F));
        let k8 = ((op & 0x0F) | ((op >> 4) & 0xF0)) as u8;

        match op & 0xF000 {
            0x0000 => {
                if op == 0x0000 {
                    // NOP
                } else if (op & 0xFF00) == 0x0100 {
                    // MOVW
                    let rd = usize::from(((op >> 4) & 0x0F) * 2);
                    let rr = usize::from((op & 0x0F) * 2);
                    self.data[rd] = self.data[rr];
                    self.data[rd + 1] = self.data[rr + 1];
                } else if (op & 0xFF00) == 0x0200 {
                    // MULS (signed 8x8 -> R1:R0, r16..r31)
                    let rd = 16 + usize::from((op >> 4) & 0x0F);
                    let rr = 16 + usize::from(op & 0x0F);
                    let prod =
                        (i16::from(self.data[rd] as i8) * i16::from(self.data[rr] as i8)) as u16;
                    self.data[0] = (prod & 0xFF) as u8;
                    self.data[1] = ((prod >> 8) & 0xFF) as u8;
                    self.set_sreg_bit(SREG_C, (prod & 0x8000) != 0);
                    self.set_sreg_bit(SREG_Z, prod == 0);
                    cyc = 2;
                } else if (op & 0xFF00) == 0x0300 {
                    // MULSU / FMUL / FMULS / FMULSU (r16..r23)
                    let rd = 16 + usize::from((op >> 4) & 0x07);
                    let rr = 16 + usize::from(op & 0x07);
                    let f_mode = ((op >> 4) & 0x08) | (op & 0x08);
                    let (prod, carry) = match f_mode {
                        0x00 => {
                            // MULSU (signed * unsigned)
                            let p =
                                (i16::from(self.data[rd] as i8) * i16::from(self.data[rr])) as u16;
                            (p, (p & 0x8000) != 0)
                        }
                        0x08 => {
                            // FMUL (unsigned << 1)
                            let p = u16::from(self.data[rd]) * u16::from(self.data[rr]);
                            (p << 1, (p & 0x8000) != 0)
                        }
                        0x80 => {
                            // FMULS (signed << 1)
                            let p = (i16::from(self.data[rd] as i8)
                                * i16::from(self.data[rr] as i8))
                                as u16;
                            (p << 1, (p & 0x8000) != 0)
                        }
                        _ => {
                            // FMULSU (signed * unsigned << 1)
                            let p =
                                (i16::from(self.data[rd] as i8) * i16::from(self.data[rr])) as u16;
                            (p << 1, (p & 0x8000) != 0)
                        }
                    };
                    self.data[0] = (prod & 0xFF) as u8;
                    self.data[1] = ((prod >> 8) & 0xFF) as u8;
                    self.set_sreg_bit(SREG_C, carry);
                    self.set_sreg_bit(SREG_Z, prod == 0);
                    cyc = 2;
                } else if (op & 0xFC00) == 0x0400 {
                    // CPC
                    let carry = u8::from((self.data[SREG] & SREG_C) != 0);
                    let rd = self.data[d5];
                    let rr = self.data[r5];
                    let res = rd.wrapping_sub(rr).wrapping_sub(carry);
                    self.update_sub_flags(rd, rr, res, true);
                } else if (op & 0xFC00) == 0x0800 {
                    // SBC
                    let carry = u8::from((self.data[SREG] & SREG_C) != 0);
                    let rd = self.data[d5];
                    let rr = self.data[r5];
                    let res = rd.wrapping_sub(rr).wrapping_sub(carry);
                    self.data[d5] = res;
                    self.update_sub_flags(rd, rr, res, true);
                } else if (op & 0xFC00) == 0x0C00 {
                    // ADD / LSL
                    let rd = self.data[d5];
                    let rr = self.data[r5];
                    let res = rd.wrapping_add(rr);
                    self.data[d5] = res;
                    self.update_add_flags(rd, rr, res);
                }
            }
            0x1000 => match op & 0xFC00 {
                0x1000 => {
                    // CPSE
                    if self.data[d5] == self.data[r5] {
                        let next_op = self.flash.get(self.pc).copied().unwrap_or(0);
                        let skip = if Self::is_two_word_opcode(next_op) {
                            2
                        } else {
                            1
                        };
                        self.pc = (self.pc + skip) % self.flash.len();
                        cyc += u32::try_from(skip).unwrap_or(1);
                    }
                }
                0x1400 => {
                    // CP
                    let rd = self.data[d5];
                    let rr = self.data[r5];
                    self.update_sub_flags(rd, rr, rd.wrapping_sub(rr), false);
                }
                0x1800 => {
                    // SUB
                    let rd = self.data[d5];
                    let rr = self.data[r5];
                    let res = rd.wrapping_sub(rr);
                    self.data[d5] = res;
                    self.update_sub_flags(rd, rr, res, false);
                }
                0x1C00 => {
                    // ADC / ROL
                    let carry = u8::from((self.data[SREG] & SREG_C) != 0);
                    let rd = self.data[d5];
                    let rr = self.data[r5];
                    let res = rd.wrapping_add(rr).wrapping_add(carry);
                    self.data[d5] = res;
                    self.update_add_flags(rd, rr, res);
                }
                _ => {}
            },
            0x2000 => match op & 0xFC00 {
                0x2000 => {
                    let res = self.data[d5] & self.data[r5];
                    self.data[d5] = res;
                    self.update_zn_logic(res);
                }
                0x2400 => {
                    let res = self.data[d5] ^ self.data[r5];
                    self.data[d5] = res;
                    self.update_zn_logic(res);
                }
                0x2800 => {
                    let res = self.data[d5] | self.data[r5];
                    self.data[d5] = res;
                    self.update_zn_logic(res);
                }
                0x2C00 => self.data[d5] = self.data[r5], // MOV
                _ => {}
            },
            0x3000 => {
                // CPI
                let rd = self.data[d4];
                self.update_sub_flags(rd, k8, rd.wrapping_sub(k8), false);
            }
            0x4000 => {
                // SBCI
                let carry = u8::from((self.data[SREG] & SREG_C) != 0);
                let rd = self.data[d4];
                let res = rd.wrapping_sub(k8).wrapping_sub(carry);
                self.data[d4] = res;
                self.update_sub_flags(rd, k8, res, true);
            }
            0x5000 => {
                // SUBI
                let rd = self.data[d4];
                let res = rd.wrapping_sub(k8);
                self.data[d4] = res;
                self.update_sub_flags(rd, k8, res, false);
            }
            0x6000 => {
                // ORI
                let res = self.data[d4] | k8;
                self.data[d4] = res;
                self.update_zn_logic(res);
            }
            0x7000 => {
                // ANDI
                let res = self.data[d4] & k8;
                self.data[d4] = res;
                self.update_zn_logic(res);
            }
            0x8000 | 0xA000 => {
                // LDD / STD with Y (bit 3 = 1) or Z (bit 3 = 0) + 6-bit displacement q
                let q = usize::from((op & 0x07) | ((op >> 7) & 0x18) | ((op >> 8) & 0x20));
                let ptr_reg = if (op & 0x0008) != 0 { 28 } else { 30 };
                let addr = self.reg16(ptr_reg).wrapping_add(q);
                if (op & 0x0200) == 0 {
                    self.data[d5] = self.read_data(addr);
                } else {
                    self.write_data(addr, self.data[d5]);
                }
                cyc = 2;
            }
            0x9000 => {
                cyc = self.exec_0x9000(op, d5);
            }
            0xB000 => {
                // IN / OUT (`A` is 6-bit I/O address -> data space `0x20 + A`)
                let io = usize::from((op & 0x0F) | ((op >> 5) & 0x30)) + 0x20;
                if (op & 0x0800) == 0 {
                    self.data[d5] = self.read_data(io);
                } else {
                    self.write_data(io, self.data[d5]);
                }
            }
            0xC000 => {
                // RJMP (signed 12-bit offset)
                let raw = i32::from(op & 0x0FFF);
                let rel = if raw >= 2048 { raw - 4096 } else { raw };
                #[allow(clippy::cast_sign_loss, clippy::cast_possible_wrap)]
                let next = (self.pc as i32 + rel).rem_euclid(self.flash.len() as i32) as usize;
                self.pc = next;
                cyc = 2;
            }
            0xD000 => {
                // RCALL
                let raw = i32::from(op & 0x0FFF);
                let rel = if raw >= 2048 { raw - 4096 } else { raw };
                self.push_pc(self.pc);
                #[allow(clippy::cast_sign_loss, clippy::cast_possible_wrap)]
                let next = (self.pc as i32 + rel).rem_euclid(self.flash.len() as i32) as usize;
                self.pc = next;
                cyc = 3 + self.longer();
            }
            0xE000 => {
                // LDI
                self.data[d4] = k8;
            }
            0xF000 => {
                if (op & 0xF800) == 0xF000 {
                    // BRBS / BRBC (all 16 conditional branches)
                    let bit = (op & 0x07) as u8;
                    let is_set = (self.data[SREG] & (1 << bit)) != 0;
                    let want_set = (op & 0x0400) == 0;
                    if is_set == want_set {
                        let raw = i32::from((op >> 3) & 0x7F);
                        let rel = if raw >= 64 { raw - 128 } else { raw };
                        #[allow(clippy::cast_sign_loss, clippy::cast_possible_wrap)]
                        let next =
                            (self.pc as i32 + rel).rem_euclid(self.flash.len() as i32) as usize;
                        self.pc = next;
                        cyc = 2;
                    }
                } else if (op & 0xFE08) == 0xF800 {
                    // BLD
                    let b = (op & 0x07) as u8;
                    if (self.data[SREG] & SREG_T) != 0 {
                        self.data[d5] |= 1 << b;
                    } else {
                        self.data[d5] &= !(1 << b);
                    }
                } else if (op & 0xFE08) == 0xFA00 {
                    // BST
                    let b = (op & 0x07) as u8;
                    self.set_sreg_bit(SREG_T, (self.data[d5] & (1 << b)) != 0);
                } else if (op & 0xFC08) == 0xFC00 {
                    // SBRC (0xFC00) / SBRS (0xFE00)
                    let b = (op & 0x07) as u8;
                    let is_set = (self.data[d5] & (1 << b)) != 0;
                    let want_set = (op & 0x0200) != 0;
                    if is_set == want_set {
                        let next_op = self.flash.get(self.pc).copied().unwrap_or(0);
                        let skip = if Self::is_two_word_opcode(next_op) {
                            2
                        } else {
                            1
                        };
                        self.pc = (self.pc + skip) % self.flash.len();
                        cyc += u32::try_from(skip).unwrap_or(1);
                    }
                }
            }
            _ => {}
        }

        self.owed = cyc;
    }

    fn exec_0x9000(&mut self, op: u16, d5: usize) -> u32 {
        // SBI / CBI / SBIC / SBIS (`0x9800..0x9BFF`)
        if (op & 0xFC00) == 0x9800 {
            let io = usize::from((op >> 3) & 0x1F) + 0x20;
            let bit = (op & 0x07) as u8;
            let mask = 1_u8 << bit;
            match op & 0xFF00 {
                0x9800 => {
                    let v = self.read_data(io) & !mask;
                    self.write_data(io, v);
                    return 2;
                }
                0x9A00 => {
                    // For these, a one does something: only the one that is meant is written.
                    let ones = if self.is_tiny() {
                        [0x36, TINY_TIFR, TINY_GIFR].contains(&io)
                    } else {
                        TIFR.contains(&io)
                            || matches!(io, EIFR | PCIFR)
                            || matches!(self.chip.port_at(io), Some((_, 0)))
                    };
                    let v = if ones {
                        mask
                    } else {
                        self.read_data(io) | mask
                    };
                    self.write_data(io, v);
                    return 2;
                }
                0x9900 | 0x9B00 => {
                    let is_set = (self.read_data(io) & mask) != 0;
                    let want_set = (op & 0xFF00) == 0x9B00;
                    if is_set == want_set {
                        let next_op = self.flash.get(self.pc).copied().unwrap_or(0);
                        let skip = if Self::is_two_word_opcode(next_op) {
                            2
                        } else {
                            1
                        };
                        self.pc = (self.pc + skip) % self.flash.len();
                        return 1 + u32::try_from(skip).unwrap_or(1);
                    }
                    return 1;
                }
                _ => return 1,
            }
        }

        // MUL (`0x9C00..0x9FFF`)
        if (op & 0xFC00) == 0x9C00 {
            let r5 = usize::from((op & 0x0F) | ((op >> 5) & 0x10));
            let prod = u16::from(self.data[d5]) * u16::from(self.data[r5]);
            self.data[0] = (prod & 0xFF) as u8;
            self.data[1] = ((prod >> 8) & 0xFF) as u8;
            self.set_sreg_bit(SREG_C, (prod & 0x8000) != 0);
            self.set_sreg_bit(SREG_Z, prod == 0);
            return 2;
        }

        // ADIW (`0x9600`) / SBIW (`0x9700`)
        if (op & 0xFE00) == 0x9600 {
            let reg = 24 + usize::from(((op >> 4) & 0x03) * 2);
            let k6 = usize::from((op & 0x0F) | ((op >> 2) & 0x30));
            let prev = self.reg16(reg);
            let is_sub = (op & 0x0100) != 0;
            let res = if is_sub {
                prev.wrapping_sub(k6) & 0xFFFF
            } else {
                prev.wrapping_add(k6) & 0xFFFF
            };
            self.set_reg16(reg, res);
            let n = (res & 0x8000) != 0;
            let v = if is_sub {
                (prev & 0x8000) != 0 && !n
            } else {
                (prev & 0x8000) == 0 && n
            };
            let c = if is_sub {
                n && (prev & 0x8000) == 0
            } else {
                !n && (prev & 0x8000) != 0
            };
            self.set_sreg_bit(SREG_V, v);
            self.set_sreg_bit(SREG_N, n);
            self.set_sreg_bit(SREG_S, n ^ v);
            self.set_sreg_bit(SREG_Z, res == 0);
            self.set_sreg_bit(SREG_C, c);
            return 2;
        }

        // RET / RETI / IJMP / ICALL / LPM(implicit) / WDR / SLEEP / BSET / BCLR
        if op == 0x9508 {
            self.pc = self.pop_pc() % self.flash.len();
            return 4 + self.longer();
        }
        if op == 0x9518 {
            self.pc = self.pop_pc() % self.flash.len();
            self.set_sreg_bit(SREG_I, true);
            // One instruction of the program runs before the next interrupt.
            self.sei_delay = true;
            return 4 + self.longer();
        }
        if op == 0x95C8 {
            // LPM into R0
            self.data[0] = self.flash_byte(self.reg16(30));
            return 3;
        }
        let far = self.variant == McuVariant::ATmega2560;
        if far && op == 0x95D8 {
            // ELPM into R0
            self.data[0] = self.flash_byte(usize::from(self.data[RAMPZ]) << 16 | self.reg16(30));
            return 3;
        }
        if far && matches!(op, 0x9419 | 0x9519) {
            // EIJMP / EICALL
            if op == 0x9519 {
                self.push_pc(self.pc);
            }
            let to = usize::from(self.data[EIND]) << 16 | self.reg16(30);
            self.pc = to % self.flash.len();
            return if op == 0x9519 { 4 } else { 2 };
        }
        if op == 0x95A8 || op == 0x9588 || op == 0x9598 {
            // WDR / SLEEP / BREAK
            self.sleeping = op == 0x9588 && self.data[SMCR] & 1 != 0;
            return 1;
        }
        if op == 0x95E8 {
            self.missing.insert("Writing to flash");
            return 1;
        }
        if op == 0x9409 {
            self.pc = self.reg16(30) % self.flash.len();
            return 2;
        }
        if op == 0x9509 {
            self.push_pc(self.pc);
            self.pc = self.reg16(30) % self.flash.len();
            return 3 + self.longer();
        }
        if (op & 0xFF8F) == 0x9408 {
            let s = ((op >> 4) & 0x07) as u8;
            if s == 7 && (self.data[SREG] & SREG_I) == 0 {
                self.sei_delay = true;
            }
            self.set_sreg_bit(1 << s, true);
            return 1;
        }
        if (op & 0xFF8F) == 0x9488 {
            let s = ((op >> 4) & 0x07) as u8;
            self.set_sreg_bit(1 << s, false);
            return 1;
        }

        // JMP / CALL (2-word opcodes)
        if (op & 0xFE0E) == 0x940C || (op & 0xFE0E) == 0x940E {
            let low = usize::from(self.flash.get(self.pc).copied().unwrap_or(0));
            let high = usize::from(((op & 0x01F0) >> 3) | (op & 0x01));
            self.pc = (self.pc + 1) % self.flash.len();
            let target = ((high << 16) | low) % self.flash.len();
            if (op & 0x0002) != 0 {
                self.push_pc(self.pc);
                self.pc = target;
                return 4 + self.longer();
            }
            self.pc = target;
            return 3;
        }

        // LDS / STS (2-word opcodes)
        if (op & 0xFE0F) == 0x9000 {
            let addr = usize::from(self.flash.get(self.pc).copied().unwrap_or(0));
            self.pc = (self.pc + 1) % self.flash.len();
            self.data[d5] = self.read_data(addr);
            return 2;
        }
        if (op & 0xFE0F) == 0x9200 {
            let addr = usize::from(self.flash.get(self.pc).copied().unwrap_or(0));
            self.pc = (self.pc + 1) % self.flash.len();
            self.write_data(addr, self.data[d5]);
            return 2;
        }

        // PUSH / POP / LD / ST (X/Y/Z with +/-) / LPM
        if (op & 0xFE0F) == 0x920F {
            self.push_u8(self.data[d5]);
            return 2;
        }
        if (op & 0xFE0F) == 0x900F {
            self.data[d5] = self.pop_u8();
            return 2;
        }
        if (op & 0xFE0F) == 0x9004 || (op & 0xFE0F) == 0x9005 {
            // LPM Rd, Z / LPM Rd, Z+
            let z = self.reg16(30);
            self.data[d5] = self.flash_byte(z);
            if (op & 0x0001) != 0 {
                self.set_reg16(30, z.wrapping_add(1));
            }
            return 3;
        }
        if far && matches!(op & 0xFE0F, 0x9006 | 0x9007) {
            // ELPM Rd, Z / ELPM Rd, Z+
            let z = usize::from(self.data[RAMPZ]) << 16 | self.reg16(30);
            self.data[d5] = self.flash_byte(z);
            if op & 1 != 0 {
                self.set_reg16(30, (z + 1) & 0xFFFF);
                self.data[RAMPZ] = ((z + 1) >> 16) as u8;
            }
            return 3;
        }
        if (op & 0xFC00) == 0x9000 {
            let is_store = (op & 0x0200) != 0;
            let mode = op & 0x000F;
            let ptr = match mode {
                0xC..=0xE => Some(26),
                0x9 | 0xA => Some(28),
                0x1 | 0x2 => Some(30),
                _ => None,
            };
            if let Some(p) = ptr {
                let mut addr = self.reg16(p);
                let pre_dec = matches!(mode, 0x2 | 0xA | 0xE);
                let post_inc = matches!(mode, 0x1 | 0x9 | 0xD);
                if pre_dec {
                    addr = addr.wrapping_sub(1);
                    self.set_reg16(p, addr);
                }
                if is_store {
                    self.write_data(addr, self.data[d5]);
                } else {
                    self.data[d5] = self.read_data(addr);
                }
                if post_inc {
                    self.set_reg16(p, addr.wrapping_add(1));
                }
                return 2;
            }
        }

        // Single-register ALU (`0x9400..0x95FF`): COM, NEG, SWAP, INC, ASR, LSR, ROR, DEC
        if (op & 0xFE00) == 0x9400 {
            let v = self.data[d5];
            match op & 0x000F {
                0x0 => {
                    let r = !v;
                    self.data[d5] = r;
                    self.update_zn_logic(r);
                    self.set_sreg_bit(SREG_C, true);
                }
                0x1 => {
                    let r = 0_u8.wrapping_sub(v);
                    self.data[d5] = r;
                    self.update_sub_flags(0, v, r, false);
                }
                0x2 => self.data[d5] = v.rotate_left(4), // SWAP
                0x3 => {
                    let r = v.wrapping_add(1);
                    self.data[d5] = r;
                    let n = (r & 0x80) != 0;
                    let ov = v == 0x7F;
                    self.set_sreg_bit(SREG_V, ov);
                    self.set_sreg_bit(SREG_N, n);
                    self.set_sreg_bit(SREG_S, n ^ ov);
                    self.set_sreg_bit(SREG_Z, r == 0);
                }
                0x5 => {
                    // ASR
                    let c = (v & 1) != 0;
                    let r = (v >> 1) | (v & 0x80);
                    self.data[d5] = r;
                    let n = (r & 0x80) != 0;
                    let ov = n ^ c;
                    self.set_sreg_bit(SREG_C, c);
                    self.set_sreg_bit(SREG_N, n);
                    self.set_sreg_bit(SREG_V, ov);
                    self.set_sreg_bit(SREG_S, n ^ ov);
                    self.set_sreg_bit(SREG_Z, r == 0);
                }
                0x6 => {
                    // LSR
                    let c = (v & 1) != 0;
                    let r = v >> 1;
                    self.data[d5] = r;
                    self.set_sreg_bit(SREG_C, c);
                    self.set_sreg_bit(SREG_N, false);
                    self.set_sreg_bit(SREG_V, c);
                    self.set_sreg_bit(SREG_S, c);
                    self.set_sreg_bit(SREG_Z, r == 0);
                }
                0x7 => {
                    // ROR
                    let old_c = u8::from((self.data[SREG] & SREG_C) != 0);
                    let c = (v & 1) != 0;
                    let r = (v >> 1) | (old_c << 7);
                    self.data[d5] = r;
                    let n = (r & 0x80) != 0;
                    let ov = n ^ c;
                    self.set_sreg_bit(SREG_C, c);
                    self.set_sreg_bit(SREG_N, n);
                    self.set_sreg_bit(SREG_V, ov);
                    self.set_sreg_bit(SREG_S, n ^ ov);
                    self.set_sreg_bit(SREG_Z, r == 0);
                }
                0xA => {
                    // DEC
                    let r = v.wrapping_sub(1);
                    self.data[d5] = r;
                    let n = (r & 0x80) != 0;
                    let ov = v == 0x80;
                    self.set_sreg_bit(SREG_V, ov);
                    self.set_sreg_bit(SREG_N, n);
                    self.set_sreg_bit(SREG_S, n ^ ov);
                    self.set_sreg_bit(SREG_Z, r == 0);
                }
                _ => {}
            }
        }
        1
    }

    fn tick_peripherals(&mut self, cycles: u32) {
        self.cycles = self.cycles.saturating_add(u64::from(cycles));

        for &n in self.chip.timers {
            let mut flags = self.timers[n].tick(cycles);
            if flags != 0 {
                if n == 4 && self.is_u4() {
                    // An overflow and matches of A, B and D.
                    flags =
                        (flags & 1) << 2 | (flags & 2) << 5 | (flags & 4) << 3 | (flags & 8) << 4;
                }
                self.data[TIFR[n]] |= flags;
                self.attention = true;
            }
        }
        if self.adc_cycles_left > 0 {
            if cycles >= self.adc_cycles_left {
                self.adc_cycles_left = 0;
                self.finish_conversion();
            } else {
                self.adc_cycles_left -= cycles;
            }
        }
        if self.is_tiny() {
            return;
        }
        for k in 0..self.chip.serial.len() {
            self.tick_uart(k, cycles);
        }
        if self.spi.is_busy() {
            let (port, bit) = self.chip.spi[2];
            let input = self.is_high(port, bit);
            self.attention = true;
            if let Some(byte) = self.spi.tick(cycles, input) {
                self.data[SPDR] = if self.data[SPCR] & 1 << 5 == 0 {
                    byte
                } else {
                    byte.reverse_bits()
                };
                self.data[SPSR] |= 1 << 7;
            }
        }
        if self.i2c.is_busy() {
            let (port, bit) = self.chip.i2c[1];
            let wire = self.wired[port] & 1 << bit == 0 || self.high[port] & 1 << bit != 0;
            self.attention = true;
            if let Some(byte) = self.i2c.tick(cycles, wire) {
                if matches!(self.i2c_status, 0x18 | 0x28 | 0x40) && !self.i2c.acknowledged {
                    // Nobody answered: 0x20, 0x30 and 0x48.
                    self.i2c_status += 8;
                }
                self.data[TWSR] = self.data[TWSR] & 3 | self.i2c_status;
                match self.i2c_status {
                    // A stop raises no flag: it takes back the request for it.
                    0xF8 => self.data[TWCR] &= !(1 << 4),
                    status => {
                        self.data[TWCR] |= 1 << 7;
                        if matches!(status, 0x50 | 0x58) {
                            self.data[TWDR] = byte;
                        }
                    }
                }
            }
        }
    }

    fn tick_uart(&mut self, k: usize, cycles: u32) {
        let port = &self.chip.serial[k];
        let control = self.data[port.base + UCSRB];
        if control & 0x18 == 0 {
            return;
        }
        let (at, bit) = port.rx;
        let wire = (self.wired[at] >> bit & 1 != 0).then_some(self.high[at] >> bit & 1 != 0);
        let mut nothing = VecDeque::new();
        let time = self.uart_bit_cycles(port.base);
        let typed = if k == 0 {
            &mut self.typed
        } else {
            &mut nothing
        };
        let uart = &mut self.uarts[k];
        if uart.is_quiet(typed, wire) {
            return;
        }
        let was_sending = uart.is_sending();
        uart.tick(cycles, time, control & 1 << 4 != 0, typed, wire);
        if was_sending && !uart.is_sending() {
            self.data[port.base + UCSRA] |= 1 << 6;
        }
        self.show_uart(k);
        self.attention = true;
    }

    /// The voltage that the ADC measures, if it is that of a pin or a source inside.
    fn adc_input(&self, setting: u8) -> Option<f64> {
        let pin = |port: usize, bit: usize| Some(self.analog[port][bit] - self.gnd_v);
        // Besides the pins: a sensor for the temperature at 25 °C, the 1.1 V reference and ground.
        let n = usize::from(setting & 0x1F);
        match self.variant {
            McuVariant::ATtiny85 => match n & 0xF {
                0 => pin(B, 5),
                1 => pin(B, 2),
                2 => pin(B, 4),
                3 => pin(B, 3),
                12 => Some(1.1),
                13 => Some(0.0),
                15 => Some(0.3),
                _ => None,
            },
            McuVariant::ATmega2560 => match (self.data[ADCSRB] & 1 << 3 != 0, n) {
                (false, 0..=7) => pin(F, n),
                (true, 0..=7) => pin(K, n),
                (_, 30) => Some(1.1),
                (_, 31) => Some(0.0),
                _ => None,
            },
            McuVariant::ATmega32U4 => match (self.data[ADCSRB] & 1 << 5 != 0, n) {
                (false, 0 | 1 | 4..=7) => pin(F, n),
                (true, 0) => pin(D, 4),
                (true, 1 | 2) => pin(D, n + 5),
                (true, 3..=5) => pin(B, n + 1),
                (true, 7) => Some(0.314),
                (false, 30) => Some(1.1),
                (false, 31) => Some(0.0),
                _ => None,
            },
            _ => match n & 0xF {
                0..=5 => pin(C, n & 0xF),
                8 => Some(0.314),
                14 => Some(1.1),
                _ => Some(0.0),
            },
        }
    }

    fn finish_conversion(&mut self) {
        let setting = self.data[ADMUX];
        let supply = (self.vcc_v - self.gnd_v).max(0.5);
        let external = self
            .aref_v
            .map_or(supply, |a| (a - self.gnd_v).clamp(0.1, supply));
        let reference = match (self.variant, setting >> 6) {
            (McuVariant::ATtiny85, 0 | 3) => supply,
            (McuVariant::ATtiny85, 1) | (_, 0) => external,
            (McuVariant::ATtiny85 | McuVariant::ATmega2560, 2) | (McuVariant::ATmega328P, 3) => 1.1,
            (_, 3) => 2.56,
            _ => supply,
        };
        let volts = self.adc_input(setting).unwrap_or_else(|| {
            self.missing
                .insert("Differences between two pins in the ADC");
            0.0
        });
        let code = adc_code(volts / reference, 10);
        self.adc_last = code;
        let [low, high] = if (setting & (1 << 5)) != 0 {
            (code << 6).to_le_bytes()
        } else {
            code.to_le_bytes()
        };
        self.data[ADCL] = low;
        self.data[ADCH] = high;
        self.data[ADCSRA] |= 1 << 4;
        self.attention = true;
        // Free running: the next one starts at once.
        if self.data[ADCSRA] & 1 << 5 != 0 && self.data[ADCSRB] & 7 == 0 {
            self.adc_cycles_left = 13 * self.adc_prescale();
        } else {
            self.data[ADCSRA] &= !(1 << 6);
        }
    }

    fn dispatch_pending_interrupt(&mut self) -> bool {
        let d = &self.data;
        // While an external interrupt waits for a low level, there is no flag for it.
        let (mut low, mut by_level) = (0, false);
        if d[EIMSK] != 0 {
            for (k, pin) in self.chip.external.iter().enumerate() {
                if let Some((port, bit)) = pin.filter(|_| d[EIMSK] >> k & 1 != 0) {
                    if self.waits_for(k) == 0 {
                        by_level = true;
                        low |= u8::from(!self.is_high(port, bit)) << k;
                    }
                }
            }
        }
        let pending = self.chip.interrupts.iter().find(|it| {
            let flags = d[it.flags] | if it.flags == EIFR { low } else { 0 };
            flags >> it.bit & d[it.mask] >> it.mask_bit & 1 != 0
        });
        let Some(it) = pending else {
            // Nothing until something happens. A level may change without that.
            self.attention = by_level;
            return false;
        };
        if it.clears {
            self.data[it.flags] &= !(1 << it.bit);
        }
        self.sleeping = false;
        self.set_sreg_bit(SREG_I, false);
        self.push_pc(self.pc);
        self.pc = it.vector % self.flash.len();
        self.owed = 4 + self.longer();
        true
    }
}

/// What an ADC of so many bits makes of a voltage, given as a part of its reference.
pub(crate) fn adc_code(part: f64, bits: u32) -> u16 {
    let steps = f64::from(1_u32 << bits);
    // Three quarters of the reference must not come out a hair below it.
    (part * steps + 1e-6).floor().clamp(0.0, steps - 1.0) as u16
}

/// Normalize KiCad AVR pin names like `"PD6/OC0A/AIN0"`, `"PC0/ADC0"`, `"~{RESET}/PC6"` → `"PD6"`, `"PC0"`, `"PC6"`.
#[must_use]
pub fn canonical_avr_pin(raw: &str) -> String {
    let up = raw.trim().to_ascii_uppercase();
    for tok in up.split(['/', ' ', '(', ')']) {
        let clean = tok.trim_matches(|c| c == '~' || c == '{' || c == '}');
        let b = clean.as_bytes();
        if b.len() == 3 && b[0] == b'P' && LETTERS.contains(&b[1]) && b[2].is_ascii_digit() {
            return clean.to_string();
        }
        if matches!(
            clean,
            "VCC" | "AVCC" | "VDD" | "GND" | "AGND" | "VSS" | "AREF" | "RESET"
        ) {
            return clean.to_string();
        }
    }
    up
}

/// Normalize KiCad MCU pin names across AVR (`PD6/OC0A`), ARM STM32 (`PA6/TIM2_CH1`, `PB7/I2C1_SDA`, `NRST`),
/// RP2040 (`GP6/PWM3A`, `RUN`), and RISC-V (`GPIO6/PWM0`, `PA1/ADC1`) to canonical pin identifiers.
#[must_use]
pub fn canonical_mcu_pin(raw: &str) -> String {
    let up = raw.trim().to_ascii_uppercase();
    // `VREF-` is a ground, not the reference.
    if up == "VREF-" {
        return "GND".to_string();
    }
    let words = || {
        up.split(['/', ' ', '(', ')', ',', '-'])
            .map(|word| word.trim_matches(|c| matches!(c, '~' | '{' | '}' | '+')))
            .filter(|word| !word.is_empty())
    };
    // A pin with several names is first of all the reset, and then a pin of its port:
    // `~{RESET}/PC6`, `AREF/PB0`, `XTAL1/PB6`, `PC14-OSC32_IN`.
    for word in words() {
        match word {
            "RESET" => return word.to_string(),
            "NRST" | "NRESET" | "RUN" => return "NRST".to_string(),
            _ => {}
        }
    }
    if let Some(pin) = words().find_map(port_pin_name) {
        return pin;
    }
    for word in words() {
        match word {
            "VCC" | "AVCC" | "VDD" | "VDDA" | "3V3" | "IOVDD" => return "VCC".to_string(),
            "GND" | "AGND" | "VSS" | "VSSA" => return "GND".to_string(),
            "AREF" | "VREF" => return "AREF".to_string(),
            _ => {}
        }
    }
    canonical_avr_pin(raw)
}

/// `PA0` to `PL15`, `GP0` to `GP29` and `GPIO0` to `GPIO31`, without leading zeros.
fn port_pin_name(word: &str) -> Option<String> {
    let number = |digits: &str, end: u8| -> Option<u8> {
        let plain = !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit());
        plain
            .then(|| digits.parse::<u8>().ok())
            .flatten()
            .filter(|n| *n < end)
    };
    if let Some(rest) = word.strip_prefix("GPIO") {
        return number(rest, 32).map(|n| format!("GPIO{n}"));
    }
    if let Some(rest) = word.strip_prefix("GP") {
        return number(rest, 30).map(|n| format!("GP{n}"));
    }
    let rest = word.strip_prefix('P')?;
    let port = rest.chars().next().filter(|c| ('A'..='L').contains(c))?;
    number(&rest[1..], 16).map(|n| format!("P{port}{n}"))
}

/// Returns `true` when `pin` is a canonical GPIO pin across AVR, ARM Cortex-M, or RISC-V.
#[must_use]
pub fn is_mcu_gpio_pin(pin: &str) -> bool {
    let b = pin.as_bytes();
    if (b.len() == 3 || b.len() == 4)
        && b[0] == b'P'
        && matches!(b[1], b'A'..=b'L')
        && b[2..].iter().all(u8::is_ascii_digit)
    {
        return pin[2..].parse::<u8>().is_ok_and(|n| n < 16);
    }
    if let Some(rest) = pin.strip_prefix("GP") {
        if !rest.is_empty() && rest.bytes().all(|c| c.is_ascii_digit()) {
            return rest.parse::<u8>().is_ok_and(|n| n < 30);
        }
    }
    if let Some(rest) = pin.strip_prefix("GPIO") {
        if !rest.is_empty() && rest.bytes().all(|c| c.is_ascii_digit()) {
            return rest.parse::<u8>().is_ok_and(|n| n < 32);
        }
    }
    false
}
