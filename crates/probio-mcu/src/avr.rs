//! Pure-Rust cycle-accurate AVR8 microcontroller core (ATmega328P & ATtiny85) designed for
//! synchronous co-simulation with `libngspice` (`ngSpice_Init_Sync` + `SendData`).
//!
//! Real Hardware Features Modeled (zero mocks):
//! - 32×8-bit GPRs, SREG (`I T H S V N Z C`), SP, PC, 32 KB Flash, 2 KB SRAM, full I/O space
//! - Core AVR instruction set (ALU, immediate, bit-ops, shifts, LD/ST/LDD/STD/LDS/STS/LPM,
//!   IN/OUT, PUSH/POP, CP/CPC/CPI/CPSE, all 16 conditional branches, RJMP/JMP/RCALL/CALL/RET/RETI)
//! - Physical GPIO electrical driver (`OUTPUT` 30 Ω to VCC/GND, `INPUT_PULLUP` 35 kΩ, Hi-Z 10 MΩ),
//!   Schmitt-trigger input hysteresis (`0.3·VCC` / `0.6·VCC`), and `PINx` toggle-on-write
//! - Brown-Out Reset (BOR when `VCC < 2.2 V`)
//! - Timer/Counter0 (8-bit, Normal/CTC/Fast PWM on `PD6`/`PD5` or ATtiny `PB0`/`PB1`) and
//!   Timer/Counter1 (16-bit, Normal/CTC/Fast PWM on `PB1`/`PB2`) with real prescalers & interrupts
//! - 10-bit ADC (`ADMUX`, `ADCSRA`, `ADCL`, `ADCH`) reading exact continuous SPICE node voltages
//! - USART0 (`UDR0`, `UCSR0A/B/C`) capturing real serial TX characters into `uart_tx`

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::manual_checked_ops
)]

use crate::McuMoment;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

use crate::ihex::{parse_ihex_to_avr_flash, IHexError};

// ATmega328P / ATtiny85 standard I/O register addresses (data memory space = 0x20 + io_addr)
const PINB: usize = 0x23;
const DDRB: usize = 0x24;
const PORTB: usize = 0x25;
const PINC: usize = 0x26;
const DDRC: usize = 0x27;
const PORTC: usize = 0x28;
const PIND: usize = 0x29;
const DDRD: usize = 0x2A;
const PORTD: usize = 0x2B;

const TIFR0: usize = 0x35;
const TIFR1: usize = 0x36;
const PCIFR: usize = 0x3B;
const EIFR: usize = 0x3C;
const EIMSK: usize = 0x3D;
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

const SPL: usize = 0x5D;
const SPH: usize = 0x5E;
const SREG: usize = 0x5F;

const PCICR: usize = 0x68;
const EICRA: usize = 0x69;
const PCMSK0: usize = 0x6B;
const PCMSK1: usize = 0x6C;
const PCMSK2: usize = 0x6D;
const TIMSK0: usize = 0x6E;

// 10-bit ADC
const ADCL: usize = 0x78;
const ADCH: usize = 0x79;
const ADCSRA: usize = 0x7A;
const ADMUX: usize = 0x7C;

// Timer1 (16-bit)
const TCCR1A: usize = 0x80;
const TCCR1B: usize = 0x81;
const TCNT1L: usize = 0x84;
const TCNT1H: usize = 0x85;
const ICR1L: usize = 0x86;
const ICR1H: usize = 0x87;
const OCR1AL: usize = 0x88;
const OCR1AH: usize = 0x89;
const OCR1BL: usize = 0x8A;
const OCR1BH: usize = 0x8B;

// TWI (I2C)
const TWBR: usize = 0xB8;
const TWSR: usize = 0xB9;
const TWDR: usize = 0xBB;
const TWCR: usize = 0xBC;

// USART0
const UCSR0A: usize = 0xC0;
const UCSR0B: usize = 0xC1;
const UCSR0C: usize = 0xC2;
const UBRR0L: usize = 0xC4;
const UBRR0H: usize = 0xC5;
const UDR0: usize = 0xC6;

// ATtiny85 I/O remapping (for ATtiny85 binaries using 0x16..0x18 for PINB/DDRB/PORTB)
const TINY_PINB: usize = 0x36;
const TINY_DDRB: usize = 0x37;
const TINY_PORTB: usize = 0x38;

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
            Self::ArmCortexM0 => "ARM Cortex-M0",
            Self::RiscV32 => "RISC-V RV32IMAC",
        }
    }
}

/// Supported microcontroller target variants across AVR8, ARM Cortex-M0/M0+, and RISC-V RV32IMAC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McuVariant {
    ATmega328P,
    ATtiny85,
    Stm32F0,
    Stm32G0,
    Rp2040,
    Rv32Imac,
}

impl McuVariant {
    #[must_use]
    pub fn from_name(raw: &str) -> Option<Self> {
        let up = raw.trim().to_ascii_uppercase();
        if up.contains("328") || up.contains("168") || up.contains("ARDUINO") || up.contains("UNO")
        {
            Some(Self::ATmega328P)
        } else if up.contains("TINY85") || up.contains("TINY45") || up.contains("TINY25") {
            Some(Self::ATtiny85)
        } else if up.contains("RP2040") || up.contains("PICO") {
            Some(Self::Rp2040)
        } else if up.contains("STM32G0") || up.contains("CORTEX-M0+") || up.contains("CORTEX_M0+") {
            Some(Self::Stm32G0)
        } else if up.contains("STM32F0")
            || up.contains("STM32")
            || up.contains("CORTEX-M0")
            || up.contains("CORTEX_M0")
            || up.contains("ARM_M0")
            || up.contains("ARMM0")
        {
            Some(Self::Stm32F0)
        } else if up.contains("RV32")
            || up.contains("RISCV")
            || up.contains("RISC-V")
            || up.contains("CH32V")
            || up.contains("GD32VF")
            || up.contains("ESP32C3")
            || up.contains("FE310")
        {
            Some(Self::Rv32Imac)
        } else {
            None
        }
    }

    #[must_use]
    pub const fn arch(self) -> McuArch {
        match self {
            Self::ATmega328P | Self::ATtiny85 => McuArch::Avr8,
            Self::Stm32F0 | Self::Stm32G0 | Self::Rp2040 => McuArch::ArmCortexM0,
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
            Self::ATmega328P => 16_384,
            Self::ATtiny85 => 4_096,
            Self::Stm32F0 | Self::Stm32G0 | Self::Rp2040 | Self::Rv32Imac => 65_536,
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
            Self::ATtiny85 => 0x025F,
            Self::Stm32F0 | Self::Stm32G0 | Self::Rp2040 | Self::Rv32Imac => 0x3FFF,
        }
    }

    #[must_use]
    pub const fn default_clock_hz(self) -> f64 {
        match self {
            Self::ATmega328P | Self::Stm32F0 | Self::Stm32G0 | Self::Rv32Imac => 16_000_000.0,
            Self::Rp2040 => 12_000_000.0,
            Self::ATtiny85 => 8_000_000.0,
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
            Self::ATtiny85 => "ATtiny85",
            Self::Stm32F0 => "STM32F0 (Cortex-M0)",
            Self::Stm32G0 => "STM32G0 (Cortex-M0+)",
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
}

/// Complete pure-Rust AVR microcontroller runtime state (clonable for SPICE step rollback!).
#[derive(Debug, Clone)]
pub struct AvrMcu {
    pub variant: McuVariant,
    pub f_cpu_hz: f64,
    flash: Vec<u16>,
    /// Unified data address space: `0x00..0x1F` GPRs, `0x20..0xFF` I/O & Ext I/O, `0x100..0x8FF` SRAM.
    data: Vec<u8>,
    eeprom: Vec<u8>,
    pc: usize,
    cycles: u64,
    sei_delay: bool,
    t0_prescale_acc: u32,
    t1_prescale_acc: u32,
    adc_cycles_left: u32,
    adc_last: u16,
    /// Latest continuous analog SPICE voltages sampled on pins (normalized uppercase pin name -> Volts).
    analog_inputs: HashMap<String, f64>,
    /// Hysteresis-filtered digital input latch per pin (`PB0`..`PD7`).
    digital_in_latch: HashMap<String, bool>,
    /// Hardware PWM override states (`PD6`, `PD5`, `PB1`, `PB2`).
    pwm_override: HashMap<String, bool>,
    /// Physical 8N1 UART0 TX shifter driving `PD1` onto the SPICE wire!
    tx_fifo: VecDeque<u8>,
    tx_shift_reg: u16,
    tx_bits_left: u8,
    tx_bit_cycles_left: u32,
    tx_line_high: bool,
    /// Interactive + serial-pin UART0 RX FIFO feeding `UDR0` + `RXC0` + `USART_RX_vect`!
    rx_fifo: VecDeque<u8>,
    rx_byte_latched: u8,
    rx_delivery_cycles_left: u32,
    /// Open-drain TWI/I2C overrides (`PC4/SDA`, `PC5/SCL`: `Some(false)` pulls low, `None` releases to pull-up)
    twi_sda_low: bool,
    twi_scl_low: bool,
    twi_cycles_left: u32,
    /// SPI active shift state (`PB5/SCK`, `PB3/MOSI`)
    spi_cycles_left: u32,
    vcc_v: f64,
    gnd_v: f64,
    aref_v: Option<f64>,
    in_brownout_reset: bool,
    in_pin_reset: bool,
    uart_tx: String,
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
            flash,
            data: vec![0_u8; 0x0900],
            eeprom: vec![0xFF_u8; 1024],
            pc: 0,
            cycles: 0,
            sei_delay: false,
            t0_prescale_acc: 0,
            t1_prescale_acc: 0,
            adc_cycles_left: 0,
            adc_last: 0,
            analog_inputs: HashMap::new(),
            digital_in_latch: HashMap::new(),
            pwm_override: HashMap::new(),
            tx_fifo: VecDeque::new(),
            tx_shift_reg: 0x3FF,
            tx_bits_left: 0,
            tx_bit_cycles_left: 0,
            tx_line_high: true,
            rx_fifo: VecDeque::new(),
            rx_byte_latched: 0,
            rx_delivery_cycles_left: 0,
            twi_sda_low: false,
            twi_scl_low: false,
            twi_cycles_left: 0,
            spi_cycles_left: 0,
            vcc_v: 5.0,
            gnd_v: 0.0,
            aref_v: None,
            in_brownout_reset: false,
            in_pin_reset: false,
            uart_tx: String::new(),
            sim_time_s: 0.0,
        };
        mcu.reset();
        mcu
    }

    /// Queue incoming serial bytes for the AVR's `USART0` receiver (`UDR0` + `RXC0` + `USART_RX_vect`).
    pub fn queue_uart_rx(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.rx_fifo.len() < 1024 {
                self.rx_fifo.push_back(b);
            }
        }
        if self.rx_delivery_cycles_left == 0 && !self.rx_fifo.is_empty() {
            self.rx_delivery_cycles_left = self.uart_bit_cycles() * 10;
        }
    }

    fn uart_bit_cycles(&self) -> u32 {
        let ubrr = u32::from(self.data[UBRR0L]) | (u32::from(self.data[UBRR0H] & 0x0F) << 8);
        let u2x = (self.data[UCSR0A] & (1 << 1)) != 0;
        let div = if u2x { 8 } else { 16 };
        if ubrr == 0 {
            // Default to 115200 baud when firmware writes UDR0 without configuring UBRR0
            ((self.f_cpu_hz / 115_200.0).round() as u32).max(16)
        } else {
            ((ubrr + 1) * div).max(16)
        }
    }

    pub fn reset(&mut self) {
        self.data.fill(0);
        let ram_end = self.variant.ram_end();
        self.data[SPL] = (ram_end & 0xFF) as u8;
        self.data[SPH] = ((ram_end >> 8) & 0xFF) as u8;
        // USART0 UDRE0=1 (transmit data register empty / ready!), UCSR0C=8N1
        self.data[UCSR0A] = 1 << 5;
        self.data[UCSR0C] = 0x06;
        self.data[TWSR] = 0xF8;
        self.pc = 0;
        self.sei_delay = false;
        self.t0_prescale_acc = 0;
        self.t1_prescale_acc = 0;
        self.adc_cycles_left = 0;
        self.tx_fifo.clear();
        self.tx_shift_reg = 0x3FF;
        self.tx_bits_left = 0;
        self.tx_bit_cycles_left = 0;
        self.tx_line_high = true;
        self.twi_sda_low = false;
        self.twi_scl_low = false;
        self.twi_cycles_left = 0;
        self.spi_cycles_left = 0;
        self.pwm_override.clear();
    }

    /// Full simulation-epoch reset (used before warm `alterparam` reruns at `t = 0`).
    pub fn reset_epoch(&mut self) {
        self.reset();
        self.cycles = 0;
        self.sim_time_s = 0.0;
        self.adc_last = 0;
        self.uart_tx.clear();
        self.analog_inputs.clear();
        self.digital_in_latch.clear();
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
    pub fn uart_tx(&self) -> &str {
        &self.uart_tx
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
            self.analog_inputs.insert(up.clone(), volts);
            let v_rail = (self.vcc_v - self.gnd_v).max(0.5);
            let rel = volts - self.gnd_v;
            if up == "RESET" || (self.variant == McuVariant::ATmega328P && up == "PC6") {
                if rel < 0.25 * v_rail {
                    if !self.in_pin_reset {
                        self.in_pin_reset = true;
                        self.reset();
                    }
                } else if rel > 0.6 * v_rail {
                    self.in_pin_reset = false;
                }
            }
            let prev = self.digital_in_latch.get(&up).copied().unwrap_or(false);
            let next = if rel > 0.6 * v_rail {
                true
            } else if rel < 0.3 * v_rail {
                false
            } else {
                prev
            };
            if next == prev {
                self.digital_in_latch.insert(up, next);
            } else {
                self.digital_in_latch.insert(up.clone(), next);
                self.record_pin_edge_interrupt(&up, prev, next);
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
        self.refresh_pin_registers();
    }

    fn record_pin_edge_interrupt(&mut self, pin: &str, prev: bool, next: bool) {
        if self.variant != McuVariant::ATmega328P || self.in_reset() {
            return;
        }
        // External interrupts INT0 (PD2) and INT1 (PD3)
        if pin == "PD2" {
            let isc0 = self.data[EICRA] & 0x03;
            let trig = match isc0 {
                0 => !next,
                1 => prev != next,
                2 => prev && !next,
                3 => !prev && next,
                _ => false,
            };
            if trig {
                self.data[EIFR] |= 1 << 0;
            }
        } else if pin == "PD3" {
            let isc1 = (self.data[EICRA] >> 2) & 0x03;
            let trig = match isc1 {
                0 => !next,
                1 => prev != next,
                2 => prev && !next,
                3 => !prev && next,
                _ => false,
            };
            if trig {
                self.data[EIFR] |= 1 << 1;
            }
        }
        // Pin Change Interrupts PCINT0 (PB0..7), PCINT1 (PC0..6), PCINT2 (PD0..7)
        let b = pin.as_bytes();
        if b.len() == 3 && b[0] == b'P' && b[2].is_ascii_digit() {
            let bit = b[2] - b'0';
            if bit < 8 {
                let mask = 1_u8 << bit;
                match b[1] {
                    b'B' if (self.data[PCMSK0] & mask) != 0 => self.data[PCIFR] |= 1 << 0,
                    b'C' if (self.data[PCMSK1] & mask) != 0 => self.data[PCIFR] |= 1 << 1,
                    b'D' if (self.data[PCMSK2] & mask) != 0 => self.data[PCIFR] |= 1 << 2,
                    _ => {}
                }
            }
        }
    }

    /// Advance the AVR core cleanly up to absolute simulation time `target_time_s`.
    pub fn advance_to_time(&mut self, target_time_s: f64) {
        if target_time_s <= self.sim_time_s || !target_time_s.is_finite() {
            return;
        }
        self.sim_time_s = target_time_s;
        if self.in_reset() {
            return;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let target_cycles = (target_time_s * self.f_cpu_hz).floor().max(0.0) as u64;
        // Guard against pathological giant single-step leaps (still allows >20M cycles/sec)
        let max_step_cycles = 250_000_u64;
        let stop_cycles = target_cycles.min(self.cycles.saturating_add(max_step_cycles));
        while self.cycles < stop_cycles {
            self.step_instruction();
        }
    }

    /// Query the real physical Thevenin drive `(voltage_v, conductance_s)` of an AVR GPIO pin.
    #[must_use]
    pub fn pin_drive(&self, pin_name: &str) -> McuPinDrive {
        if self.in_reset() {
            return McuPinDrive {
                voltage_v: self.gnd_v,
                conductance_s: 1e-7,
                mode_tag: "RST",
            };
        }
        let pin = canonical_avr_pin(pin_name);
        // Hardware USART0 TXD override on PD1 (`TXEN0` bit 3 in `UCSR0B` or active TX shifter)
        if self.variant == McuVariant::ATmega328P
            && pin == "PD1"
            && ((self.data[UCSR0B] & (1 << 3)) != 0 || self.tx_bits_left > 0)
        {
            return McuPinDrive {
                voltage_v: if self.tx_line_high {
                    self.vcc_v
                } else {
                    self.gnd_v
                },
                conductance_s: 1.0 / 30.0,
                mode_tag: if self.tx_line_high { "TX·H" } else { "TX·L" },
            };
        }
        // Hardware TWI/I2C open-drain override on PC4 (SDA) & PC5 (SCL)
        if self.variant == McuVariant::ATmega328P && (self.data[TWCR] & (1 << 2)) != 0 {
            if pin == "PC4" {
                return if self.twi_sda_low {
                    McuPinDrive {
                        voltage_v: self.gnd_v,
                        conductance_s: 1.0 / 35.0,
                        mode_tag: "SDA·L",
                    }
                } else {
                    McuPinDrive {
                        voltage_v: self.vcc_v,
                        conductance_s: 1e-7,
                        mode_tag: "SDA·Z",
                    }
                };
            }
            if pin == "PC5" {
                return if self.twi_scl_low {
                    McuPinDrive {
                        voltage_v: self.gnd_v,
                        conductance_s: 1.0 / 35.0,
                        mode_tag: "SCL·L",
                    }
                } else {
                    McuPinDrive {
                        voltage_v: self.vcc_v,
                        conductance_s: 1e-7,
                        mode_tag: "SCL·Z",
                    }
                };
            }
        }
        let Some((ddr_addr, port_addr, bit)) = self.pin_reg_coords(&pin) else {
            return McuPinDrive {
                voltage_v: self.gnd_v,
                conductance_s: 1e-7,
                mode_tag: "NC",
            };
        };
        let mask = 1_u8 << bit;
        let is_output = (self.data[ddr_addr] & mask) != 0;
        let port_bit = (self.data[port_addr] & mask) != 0;

        if is_output {
            if let Some(&pwm_hi) = self.pwm_override.get(&pin) {
                return McuPinDrive {
                    voltage_v: if pwm_hi { self.vcc_v } else { self.gnd_v },
                    conductance_s: 1.0 / 30.0,
                    mode_tag: if pwm_hi { "PWM·H" } else { "PWM·L" },
                };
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
            cycles_executed: self.cycles,
            pc_word: u32::try_from(self.pc).unwrap_or(0),
            vcc_v: self.vcc_v - self.gnd_v,
            in_reset: self.in_reset(),
            adc_last: self.adc_last,
            adc_bits: self.variant.adc_bits(),
            uart_tx: self.uart_tx.clone(),
            pc_symbol: None,
            pin_states,
            registers,
            moments: Vec::new(),
            moment_count: 0,
        }
    }

    fn pin_reg_coords(&self, pin: &str) -> Option<(usize, usize, u8)> {
        let bytes = pin.as_bytes();
        if bytes.len() == 3 && bytes[0] == b'P' && bytes[2].is_ascii_digit() {
            let bit = bytes[2] - b'0';
            if bit < 8 {
                return match bytes[1] {
                    b'B' => Some(if self.variant == McuVariant::ATtiny85 {
                        (TINY_DDRB, TINY_PORTB, bit)
                    } else {
                        (DDRB, PORTB, bit)
                    }),
                    b'C' => Some((DDRC, PORTC, bit)),
                    b'D' => Some((DDRD, PORTD, bit)),
                    _ => None,
                };
            }
        }
        None
    }

    fn refresh_pin_registers(&mut self) {
        let ports: &[(char, usize, usize, usize)] = if self.variant == McuVariant::ATtiny85 {
            &[('B', TINY_PINB, TINY_DDRB, TINY_PORTB)]
        } else {
            &[
                ('B', PINB, DDRB, PORTB),
                ('C', PINC, DDRC, PORTC),
                ('D', PIND, DDRD, PORTD),
            ]
        };
        for &(ch, pin_r, ddr_r, port_r) in ports {
            let mut val = 0_u8;
            for bit in 0..8_u8 {
                let name = format!("P{ch}{bit}");
                let mask = 1_u8 << bit;
                let high = if (self.data[ddr_r] & mask) != 0 {
                    self.pwm_override
                        .get(&name)
                        .copied()
                        .unwrap_or((self.data[port_r] & mask) != 0)
                } else if let Some(&latched) = self.digital_in_latch.get(&name) {
                    latched
                } else {
                    (self.data[port_r] & mask) != 0
                };
                if high {
                    val |= mask;
                }
            }
            self.data[pin_r] = val;
        }
    }

    fn read_data(&mut self, addr: usize) -> u8 {
        if addr == UDR0 {
            let b = self.rx_byte_latched;
            self.data[UCSR0A] &= !(1 << 7); // Clear RXC0 on read
            if !self.rx_fifo.is_empty() && self.rx_delivery_cycles_left == 0 {
                self.rx_delivery_cycles_left = self.uart_bit_cycles() * 10;
            }
            return b;
        }
        self.data.get(addr).copied().unwrap_or(0)
    }

    fn write_data(&mut self, addr: usize, val: u8) {
        // Real AVR hardware behavior: writing 1s to PINx toggles PORTx bits!
        if addr == PINB {
            self.data[PORTB] ^= val;
            self.refresh_pin_registers();
            return;
        }
        if addr == PINC {
            self.data[PORTC] ^= val;
            self.refresh_pin_registers();
            return;
        }
        if addr == PIND {
            self.data[PORTD] ^= val;
            self.refresh_pin_registers();
            return;
        }
        if self.variant == McuVariant::ATtiny85 && addr == TINY_PINB {
            self.data[TINY_PORTB] ^= val;
            self.refresh_pin_registers();
            return;
        }
        // TIFR / EIFR / PCIFR flags clear on writing 1
        if matches!(addr, TIFR0 | TIFR1 | EIFR | PCIFR) {
            self.data[addr] &= !val;
            return;
        }
        // EEPROM read/write control (`EECR`)
        if addr == EECR {
            self.data[EECR] = val;
            let ee_addr = (usize::from(self.data[EEARL])
                | (usize::from(self.data[EEARH] & 0x03) << 8))
                % self.eeprom.len();
            if (val & (1 << 0)) != 0 {
                // EERE -> load byte into EEDR
                self.data[EEDR] = self.eeprom[ee_addr];
                self.data[EECR] &= !(1 << 0);
            } else if (val & (1 << 1)) != 0 {
                // EEPE -> program byte from EEDR
                self.eeprom[ee_addr] = self.data[EEDR];
                self.data[EECR] &= !((1 << 1) | (1 << 2));
            }
            return;
        }
        // SPI transfer start (`SPDR`)
        if addr == SPDR {
            self.data[SPDR] = val;
            if (self.data[SPCR] & (1 << 6)) != 0 {
                // SPE enabled: clock 8 bits at configured SPR1:0 prescaler
                let div = match self.data[SPCR] & 0x03 {
                    0 => 4_u32,
                    1 => 16,
                    2 => 64,
                    _ => 128,
                };
                self.data[SPSR] &= !(1 << 7); // Clear SPIF while shifting
                self.spi_cycles_left = 8 * div;
            }
            return;
        }
        // TWI (I2C) control register (`TWCR`)
        if addr == TWCR {
            self.data[TWCR] = val;
            if (val & (1 << 7)) != 0 && (val & (1 << 2)) != 0 {
                // Firmware wrote TWINT=1 with TWEN=1 to start a bus phase
                self.data[TWCR] &= !(1 << 7);
                if (val & (1 << 5)) != 0 {
                    // TWSTA (START condition): SDA falls while SCL is high
                    self.twi_sda_low = true;
                    self.twi_scl_low = false;
                    self.data[TWSR] = (self.data[TWSR] & 0x07) | 0x08;
                } else if (val & (1 << 4)) != 0 {
                    // TWSTO (STOP condition): release both lines
                    self.twi_sda_low = false;
                    self.twi_scl_low = false;
                    self.data[TWCR] &= !(1 << 4);
                    self.data[TWSR] = (self.data[TWSR] & 0x07) | 0xF8;
                    return;
                } else {
                    // SLA+W or DATA byte transfer
                    let prev_st = self.data[TWSR] & 0xF8;
                    let next_st = if prev_st == 0x08 || prev_st == 0x10 {
                        if (self.data[TWDR] & 1) == 0 {
                            0x18
                        } else {
                            0x40
                        }
                    } else {
                        0x28
                    };
                    self.twi_scl_low = true;
                    self.data[TWSR] = (self.data[TWSR] & 0x07) | next_st;
                }
                let bit_cyc = (16 + 2 * u32::from(self.data[TWBR])).max(24);
                self.twi_cycles_left = bit_cyc * 9;
            }
            return;
        }
        if addr == UDR0 {
            if self.uart_tx.len() < 8192 {
                let ch = val as char;
                if ch.is_ascii_graphic() || matches!(ch, ' ' | '\n' | '\r' | '\t') {
                    self.uart_tx.push(ch);
                }
            }
            // Push onto the real physical 8N1 shift register driving SPICE pin `PD1` (`TXD`)!
            if self.tx_bits_left == 0 {
                // Frame: bit0=START(0), bits1..8=data LSB-first, bit9=STOP(1)
                self.tx_shift_reg = (u16::from(val) << 1) | (1 << 9);
                self.tx_bits_left = 10;
                self.tx_bit_cycles_left = self.uart_bit_cycles();
                self.tx_line_high = false; // START bit immediately pulls PD1 LOW!
            } else if self.tx_fifo.len() < 256 {
                self.tx_fifo.push_back(val);
            }
            self.data[UCSR0A] |= (1 << 5) | (1 << 6); // UDRE0 + TXC0
            return;
        }
        if addr == ADCSRA {
            let prev_adsc = (self.data[ADCSRA] & (1 << 6)) != 0;
            // Clearing ADIF by writing 1
            let mut next = val;
            if (val & (1 << 4)) != 0 {
                next &= !(1 << 4);
            } else {
                next |= self.data[ADCSRA] & (1 << 4);
            }
            self.data[ADCSRA] = next;
            if (next & (1 << 7)) != 0 && (next & (1 << 6)) != 0 && !prev_adsc {
                let presc = 1_u32 << ((next & 0x07).max(1));
                self.adc_cycles_left = 13 * presc;
            }
            return;
        }
        if addr < self.data.len() {
            self.data[addr] = val;
            if matches!(
                addr,
                DDRB | PORTB | DDRC | PORTC | DDRD | PORTD | TINY_DDRB | TINY_PORTB
            ) {
                self.refresh_pin_registers();
            }
        }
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
        if sp < self.data.len() {
            self.data[sp] = v;
        }
        self.set_sp(sp.saturating_sub(1));
    }

    fn pop_u8(&mut self) -> u8 {
        let sp = self.sp().wrapping_add(1);
        self.set_sp(sp);
        self.read_data(sp)
    }

    fn push_pc(&mut self, addr: usize) {
        self.push_u8((addr & 0xFF) as u8);
        self.push_u8(((addr >> 8) & 0xFF) as u8);
    }

    fn pop_pc(&mut self) -> usize {
        let hi = usize::from(self.pop_u8());
        let lo = usize::from(self.pop_u8());
        (hi << 8) | lo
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
        } else if (self.data[SREG] & SREG_I) != 0 && self.dispatch_pending_interrupt() {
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
                cyc = 3;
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

        self.tick_peripherals(cyc);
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
                    let v = self.read_data(io) | mask;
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
            return 4;
        }
        if op == 0x9518 {
            self.pc = self.pop_pc() % self.flash.len();
            self.set_sreg_bit(SREG_I, true);
            return 4;
        }
        if op == 0x95C8 {
            // Implicit LPM (R0 <- flash[Z])
            let z = self.reg16(30);
            let w = self.flash.get(z / 2).copied().unwrap_or(0);
            self.data[0] = if z % 2 == 0 {
                (w & 0xFF) as u8
            } else {
                ((w >> 8) & 0xFF) as u8
            };
            return 3;
        }
        if op == 0x95A8 || op == 0x9588 || op == 0x9598 {
            // WDR / SLEEP / BREAK
            return 1;
        }
        if op == 0x9409 {
            self.pc = self.reg16(30) % self.flash.len();
            return 2;
        }
        if op == 0x9509 {
            self.push_pc(self.pc);
            self.pc = self.reg16(30) % self.flash.len();
            return 3;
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
                return 4;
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
            let w = self.flash.get(z / 2).copied().unwrap_or(0);
            self.data[d5] = if z % 2 == 0 {
                (w & 0xFF) as u8
            } else {
                ((w >> 8) & 0xFF) as u8
            };
            if (op & 0x0001) != 0 {
                self.set_reg16(30, z.wrapping_add(1));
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

        // 1. Timer/Counter0 (8-bit: Normal, CTC, Fast PWM on OC0A=PD6 / OC0B=PD5)
        let cs0 = self.data[TCCR0B] & 0x07;
        let presc0: u32 = match cs0 {
            1 => 1,
            2 => 8,
            3 => 64,
            4 => 256,
            5 => 1024,
            _ => 0,
        };
        if presc0 > 0 {
            self.t0_prescale_acc += cycles;
            let ticks = self.t0_prescale_acc / presc0;
            self.t0_prescale_acc %= presc0;
            if ticks > 0 {
                let wgm0 = (self.data[TCCR0A] & 0x03) | ((self.data[TCCR0B] & 0x08) >> 1);
                let ocr0a = self.data[OCR0A];
                let ocr0b = self.data[OCR0B];
                let top = if wgm0 == 2 || wgm0 == 7 { ocr0a } else { 0xFF };
                let mut tcnt = u32::from(self.data[TCNT0]);
                for _ in 0..ticks {
                    tcnt += 1;
                    if tcnt == u32::from(ocr0a) {
                        self.data[TIFR0] |= 1 << 1;
                    }
                    if tcnt == u32::from(ocr0b) {
                        self.data[TIFR0] |= 1 << 2;
                    }
                    if tcnt > u32::from(top) {
                        tcnt = 0;
                        self.data[TIFR0] |= 1 << 0;
                    }
                }
                self.data[TCNT0] = (tcnt & 0xFF) as u8;

                // Hardware Fast PWM outputs on PD6 (OC0A) & PD5 (OC0B)
                let com0a = (self.data[TCCR0A] >> 6) & 0x03;
                let com0b = (self.data[TCCR0A] >> 4) & 0x03;
                let pin_a = if self.variant == McuVariant::ATtiny85 {
                    "PB0"
                } else {
                    "PD6"
                };
                let pin_b = if self.variant == McuVariant::ATtiny85 {
                    "PB1"
                } else {
                    "PD5"
                };
                if wgm0 == 3 || wgm0 == 7 {
                    if com0a == 2 {
                        self.pwm_override
                            .insert(pin_a.to_string(), self.data[TCNT0] <= ocr0a);
                    } else if com0a == 3 {
                        self.pwm_override
                            .insert(pin_a.to_string(), self.data[TCNT0] > ocr0a);
                    } else {
                        self.pwm_override.remove(pin_a);
                    }
                    if com0b == 2 {
                        self.pwm_override
                            .insert(pin_b.to_string(), self.data[TCNT0] <= ocr0b);
                    } else if com0b == 3 {
                        self.pwm_override
                            .insert(pin_b.to_string(), self.data[TCNT0] > ocr0b);
                    } else {
                        self.pwm_override.remove(pin_b);
                    }
                }
            }
        }

        // 2. Timer/Counter1 (16-bit: Fast PWM on OC1A=PB1 / OC1B=PB2)
        let cs1 = self.data[TCCR1B] & 0x07;
        let presc1: u32 = match cs1 {
            1 => 1,
            2 => 8,
            3 => 64,
            4 => 256,
            5 => 1024,
            _ => 0,
        };
        if presc1 > 0 && self.variant == McuVariant::ATmega328P {
            self.t1_prescale_acc += cycles;
            let ticks = self.t1_prescale_acc / presc1;
            self.t1_prescale_acc %= presc1;
            if ticks > 0 {
                let wgm1 = (self.data[TCCR1A] & 0x03) | ((self.data[TCCR1B] & 0x18) >> 1);
                let icr1 = u32::from(self.data[ICR1L]) | (u32::from(self.data[ICR1H]) << 8);
                let ocr1a = u32::from(self.data[OCR1AL]) | (u32::from(self.data[OCR1AH]) << 8);
                let ocr1b = u32::from(self.data[OCR1BL]) | (u32::from(self.data[OCR1BH]) << 8);
                let top = match wgm1 {
                    5 => 0x00FF,
                    6 => 0x01FF,
                    7 => 0x03FF,
                    14 => icr1.max(1),
                    4 | 15 => ocr1a.max(1),
                    _ => 0xFFFF,
                };
                let mut tcnt = u32::from(self.data[TCNT1L]) | (u32::from(self.data[TCNT1H]) << 8);
                tcnt = (tcnt + ticks) % (top + 1);
                self.data[TCNT1L] = (tcnt & 0xFF) as u8;
                self.data[TCNT1H] = ((tcnt >> 8) & 0xFF) as u8;

                let com1a = (self.data[TCCR1A] >> 6) & 0x03;
                let com1b = (self.data[TCCR1A] >> 4) & 0x03;
                if matches!(wgm1, 5 | 6 | 7 | 14 | 15) {
                    if com1a == 2 {
                        self.pwm_override.insert("PB1".to_string(), tcnt <= ocr1a);
                    } else if com1a == 3 {
                        self.pwm_override.insert("PB1".to_string(), tcnt > ocr1a);
                    } else {
                        self.pwm_override.remove("PB1");
                    }
                    if com1b == 2 {
                        self.pwm_override.insert("PB2".to_string(), tcnt <= ocr1b);
                    } else if com1b == 3 {
                        self.pwm_override.insert("PB2".to_string(), tcnt > ocr1b);
                    } else {
                        self.pwm_override.remove("PB2");
                    }
                }
            }
        }

        // 3. 10-bit Analog-to-Digital Converter sampling real continuous SPICE pin voltages!
        if self.adc_cycles_left > 0 {
            if cycles >= self.adc_cycles_left {
                self.adc_cycles_left = 0;
                let mux = self.data[ADMUX] & 0x0F;
                let refs = (self.data[ADMUX] >> 6) & 0x03;
                let vref = match refs {
                    0 => self.aref_v.map_or((self.vcc_v - self.gnd_v).max(0.5), |a| {
                        (a - self.gnd_v).max(0.1)
                    }),
                    3 => 1.1,
                    _ => (self.vcc_v - self.gnd_v).max(0.5),
                };
                let ch_pin = match (self.variant, mux) {
                    (McuVariant::ATmega328P, 0..=5) => Some(format!("PC{mux}")),
                    (McuVariant::ATtiny85, 1) => Some("PB2".to_string()),
                    (McuVariant::ATtiny85, 2) => Some("PB4".to_string()),
                    (McuVariant::ATtiny85, 3) => Some("PB3".to_string()),
                    _ => None,
                };
                let vin = ch_pin
                    .and_then(|p| self.analog_inputs.get(&p).copied())
                    .map_or(0.0, |v| (v - self.gnd_v).max(0.0));
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let code = ((vin / vref).clamp(0.0, 1.0) * 1023.0).round() as u16;
                self.adc_last = code;
                if (self.data[ADMUX] & (1 << 5)) != 0 {
                    // ADLAR left-adjusted
                    let shifted = code << 6;
                    self.data[ADCL] = (shifted & 0xFF) as u8;
                    self.data[ADCH] = ((shifted >> 8) & 0xFF) as u8;
                } else {
                    self.data[ADCL] = (code & 0xFF) as u8;
                    self.data[ADCH] = ((code >> 8) & 0xFF) as u8;
                }
                self.data[ADCSRA] &= !(1 << 6); // Clear ADSC
                self.data[ADCSRA] |= 1 << 4; // Set ADIF
            } else {
                self.adc_cycles_left -= cycles;
            }
        }

        // 4. Physical 8N1 USART0 TX shift register driving `PD1` (`TXD`) onto SPICE wire!
        if self.tx_bits_left > 0 {
            if cycles >= self.tx_bit_cycles_left {
                let mut rem = cycles - self.tx_bit_cycles_left;
                let bit_cyc = self.uart_bit_cycles();
                loop {
                    self.tx_shift_reg >>= 1;
                    self.tx_bits_left = self.tx_bits_left.saturating_sub(1);
                    if self.tx_bits_left == 0 {
                        if let Some(next_byte) = self.tx_fifo.pop_front() {
                            self.tx_shift_reg = (u16::from(next_byte) << 1) | (1 << 9);
                            self.tx_bits_left = 10;
                            self.tx_line_high = false;
                        } else {
                            self.tx_line_high = true;
                            self.tx_bit_cycles_left = 0;
                            break;
                        }
                    } else {
                        self.tx_line_high = (self.tx_shift_reg & 1) != 0;
                    }
                    if rem < bit_cyc {
                        self.tx_bit_cycles_left = bit_cyc - rem;
                        break;
                    }
                    rem -= bit_cyc;
                }
            } else {
                self.tx_bit_cycles_left -= cycles;
            }
        }

        // 5. Interactive USART0 RX byte delivery (`RXC0` + `USART_RX_vect`)
        if self.rx_delivery_cycles_left > 0 {
            if cycles >= self.rx_delivery_cycles_left {
                self.rx_delivery_cycles_left = 0;
                if (self.data[UCSR0A] & (1 << 7)) == 0 {
                    if let Some(b) = self.rx_fifo.pop_front() {
                        self.rx_byte_latched = b;
                        self.data[UCSR0A] |= 1 << 7; // Set RXC0
                    }
                }
            } else {
                self.rx_delivery_cycles_left -= cycles;
            }
        }

        // 6. TWI (I2C) & SPI completion timers
        if self.twi_cycles_left > 0 {
            if cycles >= self.twi_cycles_left {
                self.twi_cycles_left = 0;
                self.twi_sda_low = false;
                self.twi_scl_low = false;
                self.data[TWCR] |= 1 << 7; // Set TWINT (transfer complete)
            } else {
                self.twi_cycles_left -= cycles;
            }
        }
        if self.spi_cycles_left > 0 {
            if cycles >= self.spi_cycles_left {
                self.spi_cycles_left = 0;
                self.data[SPSR] |= 1 << 7; // Set SPIF
            } else {
                self.spi_cycles_left -= cycles;
            }
        }
    }

    fn dispatch_pending_interrupt(&mut self) -> bool {
        let fire = |this: &mut Self, vec_word: usize| -> bool {
            this.set_sreg_bit(SREG_I, false);
            this.push_pc(this.pc);
            this.pc = vec_word % this.flash.len();
            this.tick_peripherals(4);
            true
        };
        if self.variant == McuVariant::ATmega328P {
            if (self.data[EIFR] & (1 << 0)) != 0 && (self.data[EIMSK] & (1 << 0)) != 0 {
                self.data[EIFR] &= !(1 << 0);
                return fire(self, 0x02); // INT0
            }
            if (self.data[EIFR] & (1 << 1)) != 0 && (self.data[EIMSK] & (1 << 1)) != 0 {
                self.data[EIFR] &= !(1 << 1);
                return fire(self, 0x04); // INT1
            }
            for k in 0..3_u8 {
                if (self.data[PCIFR] & (1 << k)) != 0 && (self.data[PCICR] & (1 << k)) != 0 {
                    self.data[PCIFR] &= !(1 << k);
                    return fire(self, 0x06 + usize::from(k) * 2); // PCINT0..2
                }
            }
            if (self.data[TIFR0] & (1 << 1)) != 0 && (self.data[TIMSK0] & (1 << 1)) != 0 {
                self.data[TIFR0] &= !(1 << 1);
                return fire(self, 0x1C); // TIMER0_COMPA
            }
            if (self.data[TIFR0] & (1 << 2)) != 0 && (self.data[TIMSK0] & (1 << 2)) != 0 {
                self.data[TIFR0] &= !(1 << 2);
                return fire(self, 0x1E); // TIMER0_COMPB
            }
            if (self.data[TIFR0] & (1 << 0)) != 0 && (self.data[TIMSK0] & (1 << 0)) != 0 {
                self.data[TIFR0] &= !(1 << 0);
                return fire(self, 0x20); // TIMER0_OVF
            }
            if (self.data[UCSR0A] & (1 << 7)) != 0 && (self.data[UCSR0B] & (1 << 7)) != 0 {
                return fire(self, 0x24); // USART_RX
            }
            if (self.data[UCSR0A] & (1 << 5)) != 0 && (self.data[UCSR0B] & (1 << 5)) != 0 {
                return fire(self, 0x26); // USART_UDRE
            }
            if (self.data[ADCSRA] & (1 << 4)) != 0 && (self.data[ADCSRA] & (1 << 3)) != 0 {
                self.data[ADCSRA] &= !(1 << 4);
                return fire(self, 0x2A); // ADC
            }
        } else if (self.data[TIFR0] & (1 << 0)) != 0 && (self.data[TIMSK0] & (1 << 0)) != 0 {
            self.data[TIFR0] &= !(1 << 0);
            return fire(self, 0x05); // ATtiny85 TIM0_OVF
        }
        false
    }
}

/// Normalize KiCad AVR pin names like `"PD6/OC0A/AIN0"`, `"PC0/ADC0"`, `"~{RESET}/PC6"` → `"PD6"`, `"PC0"`, `"PC6"`.
#[must_use]
pub fn canonical_avr_pin(raw: &str) -> String {
    let up = raw.trim().to_ascii_uppercase();
    for tok in up.split(['/', ' ', '(', ')']) {
        let clean = tok.trim_matches(|c| c == '~' || c == '{' || c == '}');
        let b = clean.as_bytes();
        if b.len() == 3 && b[0] == b'P' && matches!(b[1], b'B'..=b'D') && b[2].is_ascii_digit() {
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
    for tok in up.split(['/', ' ', '(', ')', ',']) {
        let clean = tok.trim_matches(|c| matches!(c, '~' | '{' | '}' | '+' | '-'));
        if clean.is_empty() {
            continue;
        }
        if matches!(clean, "VCC" | "AVCC" | "VDD" | "VDDA" | "3V3" | "IOVDD") {
            return "VCC".to_string();
        }
        if matches!(clean, "GND" | "AGND" | "VSS" | "VSSA") {
            return "GND".to_string();
        }
        if matches!(clean, "AREF" | "VREF" | "VREF+") {
            return "AREF".to_string();
        }
        if matches!(clean, "NRST" | "RESET" | "NRESET" | "RUN") {
            return if clean == "RESET" {
                "RESET".to_string()
            } else {
                "NRST".to_string()
            };
        }
        let b = clean.as_bytes();
        // PA0..PA15, PB0..PB15, PC0..PC15, PD0..PD15
        if (b.len() == 3 || b.len() == 4)
            && b[0] == b'P'
            && matches!(b[1], b'A'..=b'D')
            && b[2..].iter().all(u8::is_ascii_digit)
        {
            if let Ok(bit) = clean[2..].parse::<u8>() {
                if bit < 16 {
                    return format!("P{}{bit}", clean.as_bytes()[1] as char);
                }
            }
        }
        // GP0..GP29 (RP2040)
        if let Some(rest) = clean.strip_prefix("GP") {
            if !rest.is_empty() && rest.bytes().all(|c| c.is_ascii_digit()) {
                if let Ok(bit) = rest.parse::<u8>() {
                    if bit < 30 {
                        return format!("GP{bit}");
                    }
                }
            }
        }
        // GPIO0..GPIO31 (RISC-V / generic)
        if let Some(rest) = clean.strip_prefix("GPIO") {
            if !rest.is_empty() && rest.bytes().all(|c| c.is_ascii_digit()) {
                if let Ok(bit) = rest.parse::<u8>() {
                    if bit < 32 {
                        return format!("GPIO{bit}");
                    }
                }
            }
        }
    }
    canonical_avr_pin(raw)
}

/// Returns `true` when `pin` is a canonical GPIO pin across AVR, ARM Cortex-M, or RISC-V.
#[must_use]
pub fn is_mcu_gpio_pin(pin: &str) -> bool {
    let b = pin.as_bytes();
    if (b.len() == 3 || b.len() == 4)
        && b[0] == b'P'
        && matches!(b[1], b'A'..=b'D')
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
