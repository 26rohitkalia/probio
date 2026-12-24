//! Pure-Rust cycle-stepped ARMv6-M (Cortex-M0 / Cortex-M0+) Thumb microcontroller core
//! for lockstep co-simulation with `libngspice` (`ngSpice_Init_Sync` + `SendData`).
//!
//! Real Hardware Features Modeled (zero mocks):
//! - Full 16×32-bit registers (`R0–R12`, `SP/R13`, `LR/R14`, `PC/R15`), APSR (`N Z C V`), PRIMASK
//! - ARMv6-M vector-table boot (`SP = flash[0]`, `PC = flash[1] & !1`), immutable `Arc<[u8]>` Flash
//!   (instant zero-copy clone for SPICE rejected-step rollback) + 16 KiB SRAM (`0x2000_0000`)
//! - ARMv6-M Thumb-16 + 32-bit `BL` instruction set (shifts, ALU, high-reg, literal/reg/imm/SP
//!   load/store, `PUSH`/`POP`, `LDMIA`/`STMIA`, sign/zero-extend, byte-reverse, all 14 `B<cc>`, `B`, `BL`)
//! - STM32F0/G0 & RP2040-compatible MMIO peripherals coupled to continuous SPICE pin voltages:
//!   - `GPIOA` (`0x4800_0000`) & `GPIOB` (`0x4800_0400`) driving `PA0..15`, `PB0..15`, `GP0..15`
//!     with real 3.3 V push-pull (30 Ω), pull-up/pull-down (40 kΩ), Hi-Z (10 MΩ), Schmitt inputs
//!   - `TIM2` (`0x4000_0000`) 16-bit PWM timer driving `PA6` / `GP6` (`TIM2_CH1`)
//!   - `ADC1` (`0x4001_2400`) 12-bit ADC (`0..4095`) sampling exact SPICE node voltages on `PA0..PA7`
//!   - `USART1` (`0x4001_3800`) physical 8N1 TX/RX bit-shifter on `PA9` (`TX`) + interactive RX FIFO
//!   - `SPI1` (`0x4001_3000`) on `PA5`/`PA7` & `I2C1` (`0x4000_5400`) open-drain on `PB6`/`PB7`
//!   - Active-low `NRST` reset pin and Brown-Out Reset (BOR when `VDD < 1.8 V`)

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::too_many_lines
)]

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crate::avr::{canonical_mcu_pin, McuPinDrive, McuTelemetry, McuVariant};
use crate::ihex::{encode_bytes_to_ihex, parse_ihex_to_bytes, IHexError};

const SRAM_BASE: u32 = 0x2000_0000;
const SRAM_SIZE: usize = 16 * 1024;

// STM32F0/G0-compatible MMIO peripheral bases
const TIM2_BASE: u32 = 0x4000_0000;
const I2C1_BASE: u32 = 0x4000_5400;
const ADC1_BASE: u32 = 0x4001_2400;
const SPI1_BASE: u32 = 0x4001_3000;
const USART1_BASE: u32 = 0x4001_3800;
const GPIOA_BASE: u32 = 0x4800_0000;
const GPIOB_BASE: u32 = 0x4800_0400;

#[derive(Debug, Clone, Default)]
struct GpioPort {
    moder: u32,
    pupdr: u32,
    idr: u32,
    odr: u32,
}

#[derive(Debug, Clone)]
struct Tim2State {
    cr1: u32,
    ccmr1: u32,
    ccer: u32,
    cnt: u32,
    psc: u32,
    arr: u32,
    ccr1: u32,
    psc_acc: u32,
    pwm_ch1_high: bool,
}

impl Default for Tim2State {
    fn default() -> Self {
        Self {
            cr1: 0,
            ccmr1: 0,
            ccer: 0,
            cnt: 0,
            psc: 0,
            arr: 0xFFFF,
            ccr1: 0,
            psc_acc: 0,
            pwm_ch1_high: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Adc1State {
    isr: u32,
    cr: u32,
    chselr: u32,
    dr: u32,
    cycles_left: u32,
}

#[derive(Debug, Clone)]
struct Usart1State {
    cr1: u32,
    brr: u32,
    isr: u32,
    rdr: u8,
    tx_fifo: VecDeque<u8>,
    tx_shift_reg: u16,
    tx_bits_left: u8,
    tx_bit_cycles_left: u32,
    tx_line_high: bool,
    rx_fifo: VecDeque<u8>,
    rx_delivery_cycles_left: u32,
}

impl Default for Usart1State {
    fn default() -> Self {
        Self {
            cr1: 0,
            brr: 139,
            isr: (1 << 7) | (1 << 6), // TXE | TC ready
            rdr: 0,
            tx_fifo: VecDeque::new(),
            tx_shift_reg: 0x3FF,
            tx_bits_left: 0,
            tx_bit_cycles_left: 0,
            tx_line_high: true,
            rx_fifo: VecDeque::new(),
            rx_delivery_cycles_left: 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct Spi1State {
    cr1: u32,
    sr: u32,
    dr: u8,
    cycles_left: u32,
    sck_high: bool,
    mosi_high: bool,
    shift_byte: u8,
    bit_idx: u8,
}

#[derive(Debug, Clone, Default)]
struct I2c1State {
    cr1: u32,
    cr2: u32,
    isr: u32,
    rxdr: u8,
    txdr: u8,
    sda_low: bool,
    scl_low: bool,
    cycles_left: u32,
}

/// Complete pure-Rust ARMv6-M (Cortex-M0/M0+) microcontroller core.
#[derive(Debug, Clone)]
pub struct ArmM0Mcu {
    pub variant: McuVariant,
    pub f_cpu_hz: f64,
    flash_base: u32,
    flash: Arc<[u8]>,
    sram: Vec<u8>,
    regs: [u32; 16],
    flag_n: bool,
    flag_z: bool,
    flag_c: bool,
    flag_v: bool,
    primask: bool,
    cycles: u64,
    sim_time_s: f64,
    gpioa: GpioPort,
    gpiob: GpioPort,
    tim2: Tim2State,
    adc1: Adc1State,
    usart1: Usart1State,
    spi1: Spi1State,
    i2c1: I2c1State,
    analog_inputs: HashMap<String, f64>,
    digital_in_latch: HashMap<String, bool>,
    vcc_v: f64,
    gnd_v: f64,
    aref_v: Option<f64>,
    in_brownout_reset: bool,
    in_pin_reset: bool,
    uart_tx: String,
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
        let mut mcu = Self {
            variant,
            f_cpu_hz: f_cpu_hz.clamp(1e3, 64e6),
            flash_base,
            flash: Arc::from(flash_bytes.into_boxed_slice()),
            sram: vec![0_u8; SRAM_SIZE],
            regs: [0_u32; 16],
            flag_n: false,
            flag_z: false,
            flag_c: false,
            flag_v: false,
            primask: false,
            cycles: 0,
            sim_time_s: 0.0,
            gpioa: GpioPort::default(),
            gpiob: GpioPort::default(),
            tim2: Tim2State::default(),
            adc1: Adc1State::default(),
            usart1: Usart1State::default(),
            spi1: Spi1State::default(),
            i2c1: I2c1State::default(),
            analog_inputs: HashMap::new(),
            digital_in_latch: HashMap::new(),
            vcc_v: variant.nominal_vdd_v(),
            gnd_v: 0.0,
            aref_v: None,
            in_brownout_reset: false,
            in_pin_reset: false,
            uart_tx: String::new(),
        };
        mcu.reset();
        mcu
    }

    pub fn reset(&mut self) {
        self.sram.fill(0);
        self.regs.fill(0);
        self.flag_n = false;
        self.flag_z = false;
        self.flag_c = false;
        self.flag_v = false;
        self.primask = false;
        self.gpioa = GpioPort::default();
        self.gpiob = GpioPort::default();
        self.tim2 = Tim2State::default();
        self.adc1 = Adc1State::default();
        let saved_rx = std::mem::take(&mut self.usart1.rx_fifo);
        self.usart1 = Usart1State::default();
        self.usart1.rx_fifo = saved_rx;
        if !self.usart1.rx_fifo.is_empty() {
            self.usart1.rx_delivery_cycles_left = self.uart_bit_cycles() * 10;
        }
        self.spi1 = Spi1State {
            sr: 1 << 1, // TXE
            ..Spi1State::default()
        };
        self.i2c1 = I2c1State {
            isr: 1 << 0, // TXE
            ..I2c1State::default()
        };

        // ARMv6-M vector table boot: [0] = initial MSP, [1] = Reset_Handler (Thumb bit cleared)
        let init_sp = self.read_flash_u32(self.flash_base);
        let reset_vec = self.read_flash_u32(self.flash_base.wrapping_add(4));
        self.regs[13] = if init_sp == 0 || init_sp == 0xFFFF_FFFF {
            SRAM_BASE + SRAM_SIZE as u32
        } else {
            init_sp & !3
        };
        self.regs[14] = 0xFFFF_FFFF;
        self.regs[15] = if reset_vec == 0 || reset_vec == 0xFFFF_FFFF {
            self.flash_base
        } else {
            reset_vec & !1
        };
    }

    pub fn reset_epoch(&mut self) {
        self.usart1.rx_fifo.clear();
        self.reset();
        self.cycles = 0;
        self.sim_time_s = 0.0;
        self.uart_tx.clear();
        self.analog_inputs.clear();
        self.digital_in_latch.clear();
        self.aref_v = None;
        self.in_brownout_reset = false;
        self.in_pin_reset = false;
    }

    pub fn queue_uart_rx(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.usart1.rx_fifo.len() < 1024 {
                self.usart1.rx_fifo.push_back(b);
            }
        }
        if self.usart1.rx_delivery_cycles_left == 0 && !self.usart1.rx_fifo.is_empty() {
            self.usart1.rx_delivery_cycles_left = self.uart_bit_cycles() * 10;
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
    pub fn uart_tx(&self) -> &str {
        &self.uart_tx
    }

    #[must_use]
    pub const fn sim_time_s(&self) -> f64 {
        self.sim_time_s
    }

    fn uart_bit_cycles(&self) -> u32 {
        if self.usart1.brr >= 16 {
            self.usart1.brr
        } else {
            ((self.f_cpu_hz / 115_200.0).round() as u32).max(16)
        }
    }

    fn normalize_arm_pin(pin_name: &str) -> String {
        let up = canonical_mcu_pin(pin_name);
        // Map RP2040 GP0..GP15 onto PA0..PA15 and GP16..GP29 onto PB0..PB13
        if let Some(rest) = up.strip_prefix("GP") {
            if let Ok(n) = rest.parse::<u8>() {
                return if n < 16 {
                    format!("PA{n}")
                } else {
                    format!("PB{}", n - 16)
                };
            }
        }
        if let Some(rest) = up.strip_prefix("GPIO") {
            if let Ok(n) = rest.parse::<u8>() {
                return if n < 16 {
                    format!("PA{n}")
                } else {
                    format!("PB{}", n - 16)
                };
            }
        }
        up
    }

    pub fn set_analog_pin_voltage(&mut self, pin_name: &str, volts: f64) {
        if !volts.is_finite() {
            return;
        }
        let up = Self::normalize_arm_pin(pin_name);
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
            if up == "NRST" || up == "RESET" {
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
            self.digital_in_latch.insert(up, next);
        }

        let supply = self.vcc_v - self.gnd_v;
        if supply < self.variant.bor_threshold_v() {
            if !self.in_brownout_reset {
                self.in_brownout_reset = true;
                self.reset();
            }
        } else {
            self.in_brownout_reset = false;
        }
        self.refresh_gpio_idr();
    }

    fn refresh_gpio_idr(&mut self) {
        for port_idx in 0..2 {
            let prefix = if port_idx == 0 { 'A' } else { 'B' };
            let port = if port_idx == 0 {
                &self.gpioa
            } else {
                &self.gpiob
            };
            let mut idr = 0_u32;
            for bit in 0..16_u32 {
                let mode = (port.moder >> (bit * 2)) & 0x3;
                let name = format!("P{prefix}{bit}");
                let high = if mode == 1 {
                    (port.odr & (1 << bit)) != 0
                } else if let Some(&latched) = self.digital_in_latch.get(&name) {
                    latched
                } else {
                    ((port.pupdr >> (bit * 2)) & 0x3) == 1
                };
                if high {
                    idr |= 1 << bit;
                }
            }
            if port_idx == 0 {
                self.gpioa.idr = idr;
            } else {
                self.gpiob.idr = idr;
            }
        }
    }

    pub fn advance_to_time(&mut self, target_time_s: f64) {
        if target_time_s <= self.sim_time_s || !target_time_s.is_finite() {
            return;
        }
        self.sim_time_s = target_time_s;
        if self.in_reset() {
            return;
        }
        let target_cycles = (target_time_s * self.f_cpu_hz).floor().max(0.0) as u64;
        let max_step_cycles = 250_000_u64;
        let stop_cycles = target_cycles.min(self.cycles.saturating_add(max_step_cycles));
        while self.cycles < stop_cycles {
            let cyc = self.step_instruction();
            self.cycles = self.cycles.saturating_add(u64::from(cyc));
            self.tick_peripherals(cyc);
        }
    }

    #[must_use]
    pub fn pin_drive(&self, pin_name: &str) -> McuPinDrive {
        if self.in_reset() {
            return McuPinDrive {
                voltage_v: self.gnd_v,
                conductance_s: 1e-7,
                mode_tag: "RST",
            };
        }
        let pin = Self::normalize_arm_pin(pin_name);

        // Hardware USART1 TX on PA9 (`UE` & `TE` enabled or active TX shifter)
        if pin == "PA9" && ((self.usart1.cr1 & 0x09) == 0x09 || self.usart1.tx_bits_left > 0) {
            return McuPinDrive {
                voltage_v: if self.usart1.tx_line_high {
                    self.vcc_v
                } else {
                    self.gnd_v
                },
                conductance_s: 1.0 / 30.0,
                mode_tag: if self.usart1.tx_line_high {
                    "TX·H"
                } else {
                    "TX·L"
                },
            };
        }

        // Hardware TIM2_CH1 PWM on PA6 (or PA0 when configured as AF=2)
        let tim_active = (self.tim2.cr1 & 1) != 0 && (self.tim2.ccer & 1) != 0;
        if tim_active
            && (pin == "PA6" || (pin == "PA0" && ((self.gpioa.moder & 0x3) == 2)))
            && (((self.gpioa.moder >> (if pin == "PA6" { 12 } else { 0 })) & 0x3) != 0)
        {
            return McuPinDrive {
                voltage_v: if self.tim2.pwm_ch1_high {
                    self.vcc_v
                } else {
                    self.gnd_v
                },
                conductance_s: 1.0 / 30.0,
                mode_tag: if self.tim2.pwm_ch1_high {
                    "PWM·H"
                } else {
                    "PWM·L"
                },
            };
        }

        // Hardware SPI1 active shift on PA5 (SCK) & PA7 (MOSI)
        if (self.spi1.cr1 & (1 << 6)) != 0 && self.spi1.cycles_left > 0 {
            if pin == "PA5" {
                return McuPinDrive {
                    voltage_v: if self.spi1.sck_high {
                        self.vcc_v
                    } else {
                        self.gnd_v
                    },
                    conductance_s: 1.0 / 30.0,
                    mode_tag: if self.spi1.sck_high {
                        "SCK·H"
                    } else {
                        "SCK·L"
                    },
                };
            }
            if pin == "PA7" {
                return McuPinDrive {
                    voltage_v: if self.spi1.mosi_high {
                        self.vcc_v
                    } else {
                        self.gnd_v
                    },
                    conductance_s: 1.0 / 30.0,
                    mode_tag: if self.spi1.mosi_high {
                        "MOSI·H"
                    } else {
                        "MOSI·L"
                    },
                };
            }
        }

        // Hardware I2C1 open-drain on PB6 (SCL) & PB7 (SDA)
        if (self.i2c1.cr1 & 1) != 0 {
            if pin == "PB6" {
                return if self.i2c1.scl_low {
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
            if pin == "PB7" {
                return if self.i2c1.sda_low {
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
        }

        let (port, bit) = if let Some(rest) = pin.strip_prefix("PA") {
            let Ok(b) = rest.parse::<u32>() else {
                return McuPinDrive {
                    voltage_v: self.gnd_v,
                    conductance_s: 1e-7,
                    mode_tag: "NC",
                };
            };
            (&self.gpioa, b)
        } else if let Some(rest) = pin.strip_prefix("PB") {
            let Ok(b) = rest.parse::<u32>() else {
                return McuPinDrive {
                    voltage_v: self.gnd_v,
                    conductance_s: 1e-7,
                    mode_tag: "NC",
                };
            };
            (&self.gpiob, b)
        } else {
            return McuPinDrive {
                voltage_v: self.gnd_v,
                conductance_s: 1e-7,
                mode_tag: "NC",
            };
        };
        if bit >= 16 {
            return McuPinDrive {
                voltage_v: self.gnd_v,
                conductance_s: 1e-7,
                mode_tag: "NC",
            };
        }
        let mode = (port.moder >> (bit * 2)) & 0x3;
        let pupd = (port.pupdr >> (bit * 2)) & 0x3;
        match mode {
            1 | 2 => {
                let hi = (port.odr & (1 << bit)) != 0;
                McuPinDrive {
                    voltage_v: if hi { self.vcc_v } else { self.gnd_v },
                    conductance_s: 1.0 / 30.0,
                    mode_tag: if hi { "OUT·H" } else { "OUT·L" },
                }
            }
            3 => McuPinDrive {
                voltage_v: self.gnd_v,
                conductance_s: 1e-7,
                mode_tag: "AIN",
            },
            _ => match pupd {
                1 => McuPinDrive {
                    voltage_v: self.vcc_v,
                    conductance_s: 1.0 / 40_000.0,
                    mode_tag: "IN·PU",
                },
                2 => McuPinDrive {
                    voltage_v: self.gnd_v,
                    conductance_s: 1.0 / 40_000.0,
                    mode_tag: "IN·PD",
                },
                _ => McuPinDrive {
                    voltage_v: self.gnd_v,
                    conductance_s: 1e-7,
                    mode_tag: "IN·Z",
                },
            },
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
        registers.insert("PC".to_string(), self.regs[15]);
        registers.insert("SP".to_string(), self.regs[13]);
        registers.insert("LR".to_string(), self.regs[14]);
        for (i, &val) in self.regs.iter().enumerate().take(8) {
            registers.insert(format!("R{i}"), val);
        }
        McuTelemetry {
            reference: reference.to_string(),
            variant: self.variant.label().to_string(),
            arch: self.variant.arch().label().to_string(),
            f_cpu_hz: self.f_cpu_hz,
            cycles_executed: self.cycles,
            pc_word: (self.regs[15] & !1) / 2,
            vcc_v: self.vcc_v - self.gnd_v,
            in_reset: self.in_reset(),
            adc_last: (self.adc1.dr & 0x0FFF) as u16,
            adc_bits: self.variant.adc_bits(),
            uart_tx: self.uart_tx.clone(),
            pc_symbol: None,
            pin_states,
            registers,
            moments: Vec::new(),
            moment_count: 0,
        }
    }

    // ---- Memory Bus (Flash + SRAM + MMIO) ----

    fn read_flash_u8(&self, addr: u32) -> u8 {
        if addr >= self.flash_base {
            let off = (addr - self.flash_base) as usize;
            if let Some(&b) = self.flash.get(off) {
                return b;
            }
        }
        // Alias 0x0000_0000 -> flash_base (standard STM32 Flash remapping at boot)
        if addr < self.flash.len() as u32 {
            return self.flash[addr as usize];
        }
        0xFF
    }

    fn read_flash_u16(&self, addr: u32) -> u16 {
        let b0 = self.read_flash_u8(addr);
        let b1 = self.read_flash_u8(addr.wrapping_add(1));
        u16::from_le_bytes([b0, b1])
    }

    fn read_flash_u32(&self, addr: u32) -> u32 {
        let b0 = self.read_flash_u8(addr);
        let b1 = self.read_flash_u8(addr.wrapping_add(1));
        let b2 = self.read_flash_u8(addr.wrapping_add(2));
        let b3 = self.read_flash_u8(addr.wrapping_add(3));
        u32::from_le_bytes([b0, b1, b2, b3])
    }

    fn read_u8(&mut self, addr: u32) -> u8 {
        if addr >= SRAM_BASE && (addr - SRAM_BASE) < SRAM_SIZE as u32 {
            return self.sram[(addr - SRAM_BASE) as usize];
        }
        if addr >= 0x4000_0000 {
            let word = self.read_mmio_u32(addr & !3);
            let shift = (addr & 3) * 8;
            return ((word >> shift) & 0xFF) as u8;
        }
        self.read_flash_u8(addr)
    }

    fn read_u16(&mut self, addr: u32) -> u16 {
        let lo = self.read_u8(addr);
        let hi = self.read_u8(addr.wrapping_add(1));
        u16::from_le_bytes([lo, hi])
    }

    fn read_u32(&mut self, addr: u32) -> u32 {
        if addr >= SRAM_BASE && (addr - SRAM_BASE) + 4 <= SRAM_SIZE as u32 {
            let off = (addr - SRAM_BASE) as usize;
            return u32::from_le_bytes([
                self.sram[off],
                self.sram[off + 1],
                self.sram[off + 2],
                self.sram[off + 3],
            ]);
        }
        if addr >= 0x4000_0000 {
            return self.read_mmio_u32(addr & !3);
        }
        self.read_flash_u32(addr)
    }

    fn write_u8(&mut self, addr: u32, val: u8) {
        if addr >= SRAM_BASE && (addr - SRAM_BASE) < SRAM_SIZE as u32 {
            self.sram[(addr - SRAM_BASE) as usize] = val;
        } else if addr >= 0x4000_0000 {
            self.write_mmio_u32(addr & !3, u32::from(val));
        }
    }

    fn write_u16(&mut self, addr: u32, val: u16) {
        if addr >= SRAM_BASE && (addr - SRAM_BASE) + 2 <= SRAM_SIZE as u32 {
            let off = (addr - SRAM_BASE) as usize;
            let [b0, b1] = val.to_le_bytes();
            self.sram[off] = b0;
            self.sram[off + 1] = b1;
        } else if addr >= 0x4000_0000 {
            self.write_mmio_u32(addr & !3, u32::from(val));
        }
    }

    fn write_u32(&mut self, addr: u32, val: u32) {
        if addr >= SRAM_BASE && (addr - SRAM_BASE) + 4 <= SRAM_SIZE as u32 {
            let off = (addr - SRAM_BASE) as usize;
            self.sram[off..off + 4].copy_from_slice(&val.to_le_bytes());
        } else if addr >= 0x4000_0000 {
            self.write_mmio_u32(addr & !3, val);
        }
    }

    fn read_mmio_u32(&mut self, addr: u32) -> u32 {
        match addr {
            // GPIOA
            a if (GPIOA_BASE..GPIOA_BASE + 0x40).contains(&a) => match a - GPIOA_BASE {
                0x00 => self.gpioa.moder,
                0x0C => self.gpioa.pupdr,
                0x10 => self.gpioa.idr,
                0x14 => self.gpioa.odr,
                _ => 0,
            },
            // GPIOB
            a if (GPIOB_BASE..GPIOB_BASE + 0x40).contains(&a) => match a - GPIOB_BASE {
                0x00 => self.gpiob.moder,
                0x0C => self.gpiob.pupdr,
                0x10 => self.gpiob.idr,
                0x14 => self.gpiob.odr,
                _ => 0,
            },
            // TIM2
            a if (TIM2_BASE..TIM2_BASE + 0x40).contains(&a) => match a - TIM2_BASE {
                0x00 => self.tim2.cr1,
                0x18 => self.tim2.ccmr1,
                0x20 => self.tim2.ccer,
                0x24 => self.tim2.cnt,
                0x28 => self.tim2.psc,
                0x2C => self.tim2.arr,
                0x34 => self.tim2.ccr1,
                _ => 0,
            },
            // ADC1
            a if (ADC1_BASE..ADC1_BASE + 0x50).contains(&a) => match a - ADC1_BASE {
                0x00 => self.adc1.isr,
                0x08 => self.adc1.cr,
                0x28 => self.adc1.chselr,
                0x40 => {
                    self.adc1.isr &= !(1 << 2); // Reading DR clears EOC
                    self.adc1.dr
                }
                _ => 0,
            },
            // USART1
            a if (USART1_BASE..USART1_BASE + 0x40).contains(&a) => match a - USART1_BASE {
                0x00 => self.usart1.cr1,
                0x0C => self.usart1.brr,
                0x1C => self.usart1.isr,
                0x24 => {
                    let b = self.usart1.rdr;
                    self.usart1.isr &= !(1 << 5); // Clear RXNE
                    if !self.usart1.rx_fifo.is_empty() && self.usart1.rx_delivery_cycles_left == 0 {
                        self.usart1.rx_delivery_cycles_left = self.uart_bit_cycles() * 10;
                    }
                    u32::from(b)
                }
                _ => 0,
            },
            // SPI1
            a if (SPI1_BASE..SPI1_BASE + 0x20).contains(&a) => match a - SPI1_BASE {
                0x00 => self.spi1.cr1,
                0x08 => self.spi1.sr,
                0x0C => {
                    self.spi1.sr &= !(1 << 0);
                    u32::from(self.spi1.dr)
                }
                _ => 0,
            },
            // I2C1
            a if (I2C1_BASE..I2C1_BASE + 0x30).contains(&a) => match a - I2C1_BASE {
                0x00 => self.i2c1.cr1,
                0x04 => self.i2c1.cr2,
                0x18 => self.i2c1.isr,
                0x24 => u32::from(self.i2c1.rxdr),
                _ => 0,
            },
            _ => 0,
        }
    }

    fn write_mmio_u32(&mut self, addr: u32, val: u32) {
        match addr {
            // GPIOA
            a if (GPIOA_BASE..GPIOA_BASE + 0x40).contains(&a) => {
                match a - GPIOA_BASE {
                    0x00 => self.gpioa.moder = val,
                    0x0C => self.gpioa.pupdr = val,
                    0x14 => self.gpioa.odr = val & 0xFFFF,
                    0x18 => {
                        self.gpioa.odr |= val & 0xFFFF;
                        self.gpioa.odr &= !((val >> 16) & 0xFFFF);
                    }
                    0x28 => self.gpioa.odr &= !(val & 0xFFFF),
                    _ => {}
                }
                self.refresh_gpio_idr();
            }
            // GPIOB
            a if (GPIOB_BASE..GPIOB_BASE + 0x40).contains(&a) => {
                match a - GPIOB_BASE {
                    0x00 => self.gpiob.moder = val,
                    0x0C => self.gpiob.pupdr = val,
                    0x14 => self.gpiob.odr = val & 0xFFFF,
                    0x18 => {
                        self.gpiob.odr |= val & 0xFFFF;
                        self.gpiob.odr &= !((val >> 16) & 0xFFFF);
                    }
                    0x28 => self.gpiob.odr &= !(val & 0xFFFF),
                    _ => {}
                }
                self.refresh_gpio_idr();
            }
            // TIM2
            a if (TIM2_BASE..TIM2_BASE + 0x40).contains(&a) => match a - TIM2_BASE {
                0x00 => self.tim2.cr1 = val,
                0x18 => self.tim2.ccmr1 = val,
                0x20 => self.tim2.ccer = val,
                0x24 => self.tim2.cnt = val & 0xFFFF,
                0x28 => self.tim2.psc = val & 0xFFFF,
                0x2C => self.tim2.arr = (val & 0xFFFF).max(1),
                0x34 => self.tim2.ccr1 = val & 0xFFFF,
                _ => {}
            },
            // ADC1
            a if (ADC1_BASE..ADC1_BASE + 0x50).contains(&a) => match a - ADC1_BASE {
                0x00 => self.adc1.isr &= !val,
                0x08 => {
                    self.adc1.cr = val;
                    if (val & (1 << 0)) != 0 {
                        self.adc1.isr |= 1 << 0; // ADRDY
                    }
                    if (val & (1 << 2)) != 0 && self.adc1.cycles_left == 0 {
                        // ADSTART: 12-bit SAR conversion (~14 ADC clock cycles)
                        self.adc1.isr &= !(1 << 2);
                        self.adc1.cycles_left = 42;
                    }
                }
                0x28 => self.adc1.chselr = val,
                _ => {}
            },
            // USART1
            a if (USART1_BASE..USART1_BASE + 0x40).contains(&a) => match a - USART1_BASE {
                0x00 => self.usart1.cr1 = val,
                0x0C => self.usart1.brr = val & 0xFFFF,
                0x28 => {
                    let byte = (val & 0xFF) as u8;
                    if self.uart_tx.len() < 8192 {
                        let ch = byte as char;
                        if ch.is_ascii_graphic() || matches!(ch, ' ' | '\n' | '\r' | '\t') {
                            self.uart_tx.push(ch);
                        }
                    }
                    if self.usart1.tx_bits_left == 0 {
                        self.usart1.tx_shift_reg = (u16::from(byte) << 1) | (1 << 9);
                        self.usart1.tx_bits_left = 10;
                        self.usart1.tx_bit_cycles_left = self.uart_bit_cycles();
                        self.usart1.tx_line_high = false; // START bit
                    } else if self.usart1.tx_fifo.len() < 128 {
                        self.usart1.tx_fifo.push_back(byte);
                    }
                }
                _ => {}
            },
            // SPI1
            a if (SPI1_BASE..SPI1_BASE + 0x20).contains(&a) => match a - SPI1_BASE {
                0x00 => self.spi1.cr1 = val,
                0x0C => {
                    self.spi1.shift_byte = (val & 0xFF) as u8;
                    if (self.spi1.cr1 & (1 << 6)) != 0 {
                        let br = (self.spi1.cr1 >> 3) & 0x7;
                        let div = 2_u32 << br;
                        self.spi1.bit_idx = 0;
                        self.spi1.mosi_high = (self.spi1.shift_byte & 0x80) != 0;
                        self.spi1.sck_high = false;
                        self.spi1.cycles_left = 8 * div;
                        self.spi1.sr |= 1 << 7; // BSY
                    }
                }
                _ => {}
            },
            // I2C1
            a if (I2C1_BASE..I2C1_BASE + 0x30).contains(&a) => match a - I2C1_BASE {
                0x00 => self.i2c1.cr1 = val,
                0x04 => {
                    self.i2c1.cr2 = val;
                    if (self.i2c1.cr1 & 1) != 0 {
                        if (val & (1 << 13)) != 0 {
                            self.i2c1.sda_low = true;
                            self.i2c1.scl_low = false;
                            self.i2c1.cycles_left = 80;
                            self.i2c1.isr |= (1 << 1) | (1 << 0);
                        } else if (val & (1 << 14)) != 0 {
                            self.i2c1.sda_low = false;
                            self.i2c1.scl_low = false;
                            self.i2c1.cycles_left = 0;
                            self.i2c1.isr |= 1 << 6;
                        }
                    }
                }
                0x28 => {
                    self.i2c1.txdr = (val & 0xFF) as u8;
                    if (self.i2c1.cr1 & 1) != 0 {
                        self.i2c1.scl_low = true;
                        self.i2c1.cycles_left = 120;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    // ---- Peripheral Cycle Ticker ----

    fn tick_peripherals(&mut self, cyc: u32) {
        // 1. TIM2 PWM Counter
        if (self.tim2.cr1 & 1) != 0 {
            let psc_div = self.tim2.psc + 1;
            self.tim2.psc_acc = self.tim2.psc_acc.saturating_add(cyc);
            while self.tim2.psc_acc >= psc_div {
                self.tim2.psc_acc -= psc_div;
                self.tim2.cnt = self.tim2.cnt.wrapping_add(1);
                if self.tim2.cnt > self.tim2.arr {
                    self.tim2.cnt = 0;
                }
            }
            self.tim2.pwm_ch1_high = self.tim2.cnt < self.tim2.ccr1;
        }

        // 2. 12-bit ADC1 conversion from continuous SPICE analog pin voltage
        if self.adc1.cycles_left > 0 {
            if cyc >= self.adc1.cycles_left {
                self.adc1.cycles_left = 0;
                let ch = self.adc1.chselr.trailing_zeros().min(7);
                let pin_name = format!("PA{ch}");
                let v_in = self
                    .analog_inputs
                    .get(&pin_name)
                    .copied()
                    .unwrap_or(self.gnd_v);
                let v_ref = self.aref_v.unwrap_or(self.vcc_v) - self.gnd_v;
                let ratio = if v_ref > 0.1 {
                    ((v_in - self.gnd_v) / v_ref).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                self.adc1.dr = ((ratio * 4095.0).round() as u32).min(4095);
                self.adc1.cr &= !(1 << 2); // Clear ADSTART
                self.adc1.isr |= 1 << 2; // Set EOC
            } else {
                self.adc1.cycles_left -= cyc;
            }
        }

        // 3. Physical 8N1 USART1 TX shifter on PA9
        if self.usart1.tx_bits_left > 0 {
            if cyc >= self.usart1.tx_bit_cycles_left {
                self.usart1.tx_bits_left -= 1;
                self.usart1.tx_shift_reg >>= 1;
                if self.usart1.tx_bits_left == 0 {
                    if let Some(next_b) = self.usart1.tx_fifo.pop_front() {
                        self.usart1.tx_shift_reg = (u16::from(next_b) << 1) | (1 << 9);
                        self.usart1.tx_bits_left = 10;
                        self.usart1.tx_bit_cycles_left = self.uart_bit_cycles();
                        self.usart1.tx_line_high = false;
                    } else {
                        self.usart1.tx_line_high = true;
                        self.usart1.tx_bit_cycles_left = 0;
                    }
                } else {
                    self.usart1.tx_line_high = (self.usart1.tx_shift_reg & 1) != 0;
                    self.usart1.tx_bit_cycles_left = self.uart_bit_cycles();
                }
            } else {
                self.usart1.tx_bit_cycles_left -= cyc;
            }
        }

        // 4. Interactive USART1 RX FIFO delivery
        if self.usart1.rx_delivery_cycles_left > 0 {
            if cyc >= self.usart1.rx_delivery_cycles_left {
                self.usart1.rx_delivery_cycles_left = 0;
                if (self.usart1.isr & (1 << 5)) == 0 {
                    if let Some(b) = self.usart1.rx_fifo.pop_front() {
                        self.usart1.rdr = b;
                        self.usart1.isr |= 1 << 5; // RXNE
                    }
                }
            } else {
                self.usart1.rx_delivery_cycles_left -= cyc;
            }
        }

        // 5. SPI1 bit-clock shifter
        if self.spi1.cycles_left > 0 {
            self.spi1.sck_high = !self.spi1.sck_high;
            if cyc >= self.spi1.cycles_left {
                self.spi1.cycles_left = 0;
                self.spi1.sck_high = false;
                self.spi1.dr = 0xFF;
                self.spi1.sr = (1 << 1) | (1 << 0); // TXE | RXNE, BSY cleared
            } else {
                self.spi1.cycles_left -= cyc;
            }
        }

        // 6. I2C1 bus release
        if self.i2c1.cycles_left > 0 {
            if cyc >= self.i2c1.cycles_left {
                self.i2c1.cycles_left = 0;
                self.i2c1.scl_low = false;
                self.i2c1.isr |= (1 << 0) | (1 << 1) | (1 << 6);
            } else {
                self.i2c1.cycles_left -= cyc;
            }
        }
    }

    // ---- ARMv6-M Flag Helpers & Instruction Execution ----

    fn set_nz(&mut self, val: u32) {
        self.flag_n = (val & 0x8000_0000) != 0;
        self.flag_z = val == 0;
    }

    fn add_with_carry(&mut self, a: u32, b: u32, carry_in: bool) -> u32 {
        let u_sum = u64::from(a) + u64::from(b) + u64::from(carry_in);
        let res = u_sum as u32;
        let s_sum = i64::from(a as i32) + i64::from(b as i32) + i64::from(carry_in);
        self.flag_c = u_sum > u64::from(u32::MAX);
        self.flag_v = s_sum != i64::from(res as i32);
        self.set_nz(res);
        res
    }

    fn cond_passed(&self, cond: u16) -> bool {
        match cond & 0xF {
            0x0 => self.flag_z,                                  // EQ
            0x1 => !self.flag_z,                                 // NE
            0x2 => self.flag_c,                                  // CS/HS
            0x3 => !self.flag_c,                                 // CC/LO
            0x4 => self.flag_n,                                  // MI
            0x5 => !self.flag_n,                                 // PL
            0x6 => self.flag_v,                                  // VS
            0x7 => !self.flag_v,                                 // VC
            0x8 => self.flag_c && !self.flag_z,                  // HI
            0x9 => !self.flag_c || self.flag_z,                  // LS
            0xA => self.flag_n == self.flag_v,                   // GE
            0xB => self.flag_n != self.flag_v,                   // LT
            0xC => !self.flag_z && (self.flag_n == self.flag_v), // GT
            0xD => self.flag_z || (self.flag_n != self.flag_v),  // LE
            _ => true,
        }
    }

    fn step_instruction(&mut self) -> u32 {
        let pc = self.regs[15];
        let insn = self.read_flash_u16(pc);
        let next_pc = pc.wrapping_add(2);
        self.regs[15] = next_pc;

        // 32-bit Thumb-2 BL (11110 S imm10 / 11 J1 1 J2 imm11)
        if (insn & 0xF800) == 0xF000 {
            let insn2 = self.read_flash_u16(next_pc);
            self.regs[15] = next_pc.wrapping_add(2);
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
                self.regs[14] = self.regs[15] | 1;
                self.regs[15] = pc.wrapping_add(4).wrapping_add(imm) & !1;
                return 4;
            }
            return 2;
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
                        let v = self.regs[rm];
                        let res = if imm5 == 0 {
                            v
                        } else {
                            self.flag_c = ((v >> (32 - imm5)) & 1) != 0;
                            v << imm5
                        };
                        self.regs[rd] = res;
                        self.set_nz(res);
                    }
                    1 => {
                        let v = self.regs[rm];
                        let sh = if imm5 == 0 { 32 } else { imm5 };
                        self.flag_c = ((v >> (sh - 1)) & 1) != 0;
                        let res = if sh == 32 { 0 } else { v >> sh };
                        self.regs[rd] = res;
                        self.set_nz(res);
                    }
                    2 => {
                        let v = self.regs[rm] as i32;
                        let sh = if imm5 == 0 { 32 } else { imm5 };
                        self.flag_c = (((v as u32) >> (sh - 1)) & 1) != 0;
                        let res = if sh == 32 {
                            if v < 0 {
                                !0_u32
                            } else {
                                0
                            }
                        } else {
                            (v >> sh) as u32
                        };
                        self.regs[rd] = res;
                        self.set_nz(res);
                    }
                    _ => {
                        let sub_op = (insn >> 9) & 0x3;
                        let rn_val = self.regs[rm];
                        let op2_idx = usize::from((insn >> 6) & 0x7);
                        let res = match sub_op {
                            0 => self.add_with_carry(rn_val, self.regs[op2_idx], false),
                            1 => self.add_with_carry(rn_val, !self.regs[op2_idx], true),
                            2 => self.add_with_carry(rn_val, op2_idx as u32, false),
                            _ => self.add_with_carry(rn_val, !(op2_idx as u32), true),
                        };
                        self.regs[rd] = res;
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
                        self.regs[rdn] = imm8;
                        self.set_nz(imm8);
                    }
                    1 => {
                        let _ = self.add_with_carry(self.regs[rdn], !imm8, true);
                    }
                    2 => {
                        let res = self.add_with_carry(self.regs[rdn], imm8, false);
                        self.regs[rdn] = res;
                    }
                    _ => {
                        let res = self.add_with_carry(self.regs[rdn], !imm8, true);
                        self.regs[rdn] = res;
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
                    let a = self.regs[rdn];
                    let b = self.regs[rm];
                    match op {
                        0x0 => {
                            let r = a & b;
                            self.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x1 => {
                            let r = a ^ b;
                            self.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x2 => {
                            let sh = b & 0xFF;
                            let r = if sh == 0 {
                                a
                            } else if sh < 32 {
                                self.flag_c = ((a >> (32 - sh)) & 1) != 0;
                                a << sh
                            } else if sh == 32 {
                                self.flag_c = (a & 1) != 0;
                                0
                            } else {
                                self.flag_c = false;
                                0
                            };
                            self.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x3 => {
                            let sh = b & 0xFF;
                            let r = if sh == 0 {
                                a
                            } else if sh < 32 {
                                self.flag_c = ((a >> (sh - 1)) & 1) != 0;
                                a >> sh
                            } else if sh == 32 {
                                self.flag_c = (a >> 31) != 0;
                                0
                            } else {
                                self.flag_c = false;
                                0
                            };
                            self.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x4 => {
                            let sh = b & 0xFF;
                            let sa = a as i32;
                            let r = if sh == 0 {
                                a
                            } else if sh < 32 {
                                self.flag_c = ((a >> (sh - 1)) & 1) != 0;
                                (sa >> sh) as u32
                            } else {
                                self.flag_c = sa < 0;
                                if sa < 0 {
                                    !0_u32
                                } else {
                                    0
                                }
                            };
                            self.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x5 => {
                            let r = self.add_with_carry(a, b, self.flag_c);
                            self.regs[rdn] = r;
                        }
                        0x6 => {
                            let r = self.add_with_carry(a, !b, self.flag_c);
                            self.regs[rdn] = r;
                        }
                        0x7 => {
                            let sh = b & 0xFF;
                            let r = if sh == 0 {
                                a
                            } else {
                                let rot = sh & 31;
                                let v = a.rotate_right(rot);
                                self.flag_c = (v >> 31) != 0;
                                v
                            };
                            self.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0x8 => self.set_nz(a & b), // TST
                        0x9 => {
                            let r = self.add_with_carry(!b, 0, true); // RSBS #0
                            self.regs[rdn] = r;
                        }
                        0xA => {
                            let _ = self.add_with_carry(a, !b, true); // CMP
                        }
                        0xB => {
                            let _ = self.add_with_carry(a, b, false); // CMN
                        }
                        0xC => {
                            let r = a | b;
                            self.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0xD => {
                            let r = a.wrapping_mul(b);
                            self.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        0xE => {
                            let r = a & !b;
                            self.regs[rdn] = r;
                            self.set_nz(r);
                        }
                        _ => {
                            let r = !b;
                            self.regs[rdn] = r;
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
                        self.regs[rm]
                    };
                    match op {
                        0 => {
                            let base = if rdn == 15 {
                                pc.wrapping_add(4)
                            } else {
                                self.regs[rdn]
                            };
                            let sum = base.wrapping_add(rm_val);
                            self.regs[rdn] = if rdn == 15 { sum & !1 } else { sum };
                            if rdn == 15 {
                                3
                            } else {
                                1
                            }
                        }
                        1 => {
                            let _ = self.add_with_carry(self.regs[rdn], !rm_val, true);
                            1
                        }
                        2 => {
                            self.regs[rdn] = if rdn == 15 { rm_val & !1 } else { rm_val };
                            if rdn == 15 {
                                3
                            } else {
                                1
                            }
                        }
                        _ => {
                            if (insn & 0x80) != 0 {
                                self.regs[14] = next_pc | 1; // BLX
                            }
                            self.regs[15] = rm_val & !1;
                            3
                        }
                    }
                } else if (insn & 0xF800) == 0x4800 {
                    // LDR Rt, [PC, #imm8*4]
                    let rt = usize::from((insn >> 8) & 0x7);
                    let imm = u32::from(insn & 0xFF) << 2;
                    let base = pc.wrapping_add(4) & !3;
                    self.regs[rt] = self.read_u32(base.wrapping_add(imm));
                    2
                } else {
                    // Load/Store register offset (0101)
                    let op = (insn >> 9) & 0x7;
                    let rm = usize::from((insn >> 6) & 0x7);
                    let rn = usize::from((insn >> 3) & 0x7);
                    let rt = usize::from(insn & 0x7);
                    let addr = self.regs[rn].wrapping_add(self.regs[rm]);
                    match op {
                        0 => self.write_u32(addr, self.regs[rt]),
                        1 => self.write_u16(addr, self.regs[rt] as u16),
                        2 => self.write_u8(addr, self.regs[rt] as u8),
                        3 => self.regs[rt] = i32::from(self.read_u8(addr) as i8) as u32,
                        4 => self.regs[rt] = self.read_u32(addr),
                        5 => self.regs[rt] = u32::from(self.read_u16(addr)),
                        6 => self.regs[rt] = u32::from(self.read_u8(addr)),
                        _ => self.regs[rt] = i32::from(self.read_u16(addr) as i16) as u32,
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
                let addr = self.regs[rn].wrapping_add(if is_byte { imm5 } else { imm5 << 2 });
                match (is_byte, is_load) {
                    (false, false) => self.write_u32(addr, self.regs[rt]),
                    (false, true) => self.regs[rt] = self.read_u32(addr),
                    (true, false) => self.write_u8(addr, self.regs[rt] as u8),
                    (true, true) => self.regs[rt] = u32::from(self.read_u8(addr)),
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
                    let addr = self.regs[rn].wrapping_add(imm5);
                    if is_load {
                        self.regs[rt] = u32::from(self.read_u16(addr));
                    } else {
                        self.write_u16(addr, self.regs[rt] as u16);
                    }
                } else {
                    let is_load = (insn & 0x0800) != 0;
                    let rt = usize::from((insn >> 8) & 0x7);
                    let imm = u32::from(insn & 0xFF) << 2;
                    let addr = self.regs[13].wrapping_add(imm);
                    if is_load {
                        self.regs[rt] = self.read_u32(addr);
                    } else {
                        self.write_u32(addr, self.regs[rt]);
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
                        self.regs[13]
                    };
                    self.regs[rd] = base.wrapping_add(imm);
                    1
                } else {
                    match (insn >> 8) & 0xF {
                        0x0 => {
                            // ADD/SUB SP, #imm7*4
                            let imm = u32::from(insn & 0x7F) << 2;
                            if (insn & 0x80) == 0 {
                                self.regs[13] = self.regs[13].wrapping_add(imm);
                            } else {
                                self.regs[13] = self.regs[13].wrapping_sub(imm);
                            }
                            1
                        }
                        0x2 => {
                            // SXTH / SXTB / UXTH / UXTB
                            let op = (insn >> 6) & 0x3;
                            let rm = usize::from((insn >> 3) & 0x7);
                            let rd = usize::from(insn & 0x7);
                            let v = self.regs[rm];
                            self.regs[rd] = match op {
                                0 => i32::from(v as i16) as u32,
                                1 => i32::from(v as i8) as u32,
                                2 => v & 0xFFFF,
                                _ => v & 0xFF,
                            };
                            1
                        }
                        0x4 | 0x5 => {
                            // PUSH {reglist, LR?}
                            let mut sp = self.regs[13];
                            let mut count = 0_u32;
                            if (insn & 0x0100) != 0 {
                                sp = sp.wrapping_sub(4);
                                self.write_u32(sp, self.regs[14]);
                                count += 1;
                            }
                            for r in (0..8).rev() {
                                if (insn & (1 << r)) != 0 {
                                    sp = sp.wrapping_sub(4);
                                    self.write_u32(sp, self.regs[r]);
                                    count += 1;
                                }
                            }
                            self.regs[13] = sp;
                            1 + count
                        }
                        0x6 if (insn & 0x00F0) == 0x0060 => {
                            // CPSIE / CPSID
                            self.primask = (insn & 0x10) != 0;
                            1
                        }
                        0xA => {
                            // REV / REV16 / REVSH
                            let op = (insn >> 6) & 0x3;
                            let rm = usize::from((insn >> 3) & 0x7);
                            let rd = usize::from(insn & 0x7);
                            let v = self.regs[rm];
                            self.regs[rd] = match op {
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
                            let mut sp = self.regs[13];
                            let mut count = 0_u32;
                            for r in 0..8 {
                                if (insn & (1 << r)) != 0 {
                                    self.regs[r] = self.read_u32(sp);
                                    sp = sp.wrapping_add(4);
                                    count += 1;
                                }
                            }
                            if (insn & 0x0100) != 0 {
                                self.regs[15] = self.read_u32(sp) & !1;
                                sp = sp.wrapping_add(4);
                                count += 3;
                            }
                            self.regs[13] = sp;
                            1 + count
                        }
                        _ => 1, // NOP / WFI / WFE / SEV / BKPT
                    }
                }
            }
            // STMIA / LDMIA + Conditional Branch B<cc>
            0b110 => {
                if (insn & 0x1000) == 0 {
                    let is_load = (insn & 0x0800) != 0;
                    let rn = usize::from((insn >> 8) & 0x7);
                    let mut addr = self.regs[rn];
                    let mut count = 0_u32;
                    for r in 0..8 {
                        if (insn & (1 << r)) != 0 {
                            if is_load {
                                self.regs[r] = self.read_u32(addr);
                            } else {
                                self.write_u32(addr, self.regs[r]);
                            }
                            addr = addr.wrapping_add(4);
                            count += 1;
                        }
                    }
                    if !(is_load && (insn & (1 << rn)) != 0) {
                        self.regs[rn] = addr;
                    }
                    1 + count
                } else {
                    let cond = (insn >> 8) & 0xF;
                    if cond < 0xE && self.cond_passed(cond) {
                        let imm = i32::from((insn & 0xFF) as i8) << 1;
                        self.regs[15] = pc.wrapping_add(4).wrapping_add(imm as u32) & !1;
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
                    self.regs[15] = pc.wrapping_add(4).wrapping_add((signed << 1) as u32) & !1;
                    3
                } else {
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
    a.ldr_lit(0, GPIOA_BASE);
    a.ldr_lit(1, 0x0008_240C);
    a.str_imm(1, 0, 0x00); // GPIOA->MODER

    // r2 = TIM2_BASE: PSC=0, ARR=255, CCR1=128, CCER=1, CR1=1
    a.ldr_lit(2, TIM2_BASE);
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

    // Read 12-bit ADC1->DR (0..4095) into r5; write (r5 >> 4) into TIM2->CCR1
    a.ldr_imm(5, 4, 0x40); // DR
    a.lsrs(6, 5, 4);
    a.str_imm(6, 2, 0x34); // TIM2->CCR1 = duty (0..255)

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
