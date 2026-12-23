//! `probio-mcu` — Pure-Rust cycle-accurate AVR microcontroller co-simulation core for Probio.
//!
//! Runs genuine Intel HEX (`.hex`) AVR machine code (ATmega328P, ATtiny85) synchronously inside
//! `probio-sim-worker` via `libngspice`'s `ngSpice_Init_Sync` (`GetVSRCData` + `SendData`).

pub mod avr;
pub mod ihex;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub use avr::{canonical_avr_pin, AvrMcu, McuPinDrive, McuTelemetry, McuVariant};
pub use ihex::{encode_avr_words_to_ihex, parse_ihex_to_avr_flash, IHexError};

/// Complete runtime specification passed from `probio-sim` / `probio-desktop` to `probio-sim-worker`
/// for each `ComponentClass::Mcu` symbol in a KiCad schematic.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McuRunSpec {
    /// KiCad component reference (e.g. `"U1"`).
    pub reference: String,
    /// Target MCU variant (`"ATmega328P"` or `"ATtiny85"`).
    pub variant: McuVariant,
    /// Clock frequency in Hz (default `16_000_000.0` for ATmega328P, `8_000_000.0` for ATtiny85).
    pub f_cpu_hz: f64,
    /// Standard Intel HEX firmware text (loaded from KiCad `Sim.Firmware` file or built-in sample).
    pub firmware_hex: String,
    /// Map of canonical AVR pin name (`"PD6"`, `"PC0"`, `"VCC"`, `"GND"`) -> sanitized SPICE node name.
    pub pin_nodes: HashMap<String, String>,
}

/// Built-in genuine AVR machine-code firmware (ATmega328P @ 16 MHz):
/// Configures `PD6` (`OC0A`) as Fast PWM output (`TCCR0A=0x83`, `TCCR0B=0x02` prescaler 8 → ~7.8 kHz PWM),
/// continuously samples `PC0` (`ADC0`) with the 10-bit ADC (`ADMUX=0x60` AVCC ref, ADLAR left-adjusted),
/// writes the upper 8 bits (`ADCH`) straight into `OCR0A` for closed-loop analog-to-PWM control,
/// and transmits `"OK\n"` over USART0 (`UDR0`) at startup!
#[must_use]
pub fn builtin_avr_adc_pwm_hex() -> String {
    // Helper encodings for real ATmega328P machine instructions:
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
        // DDRD (0x0A) = 0x40 (PD6 = OC0A output)
        ldi(16, 0x40),
        out(0x0A, 16),
        // TCCR0A (0x24) = 0x83 (Fast PWM, non-inverting OC0A)
        ldi(16, 0x83),
        out(0x24, 16),
        // OCR0A (0x27) = 0x80 (50% initial duty)
        ldi(16, 0x80),
        out(0x27, 16),
        // TCCR0B (0x25) = 0x02 (prescaler /8 -> 16MHz / (8*256) = 7.8125 kHz)
        ldi(16, 0x02),
        out(0x25, 16),
        // ADMUX (0x7C) = 0x60 (REFS0=1 AVCC, ADLAR=1 left-adjust, MUX=ADC0/PC0)
        ldi(16, 0x60),
        sts_w1(16),
        0x007C,
        // Transmit "OK\n" over USART0 (UDR0 = 0xC6)
        ldi(16, b'O'),
        sts_w1(16),
        0x00C6,
        ldi(16, b'K'),
        sts_w1(16),
        0x00C6,
        ldi(16, b'\n'),
        sts_w1(16),
        0x00C6,
        // loop: start ADC conversion (ADCSRA 0x7A = 0xC4: ADEN | ADSC | presc /16)
        ldi(16, 0xC4),
        sts_w1(16),
        0x007A,
        // wait_adc: LDS r16, 0x7A; SBRC r16, 6 (skip if ADSC==0); RJMP -4 (back to wait_adc)
        lds_w1(16),
        0x007A,
        sbrc(16, 6),
        rjmp(-4),
        // Read ADCH (0x79) -> OCR0A (0x27) so PWM duty tracks analog V(PC0)/V(VCC)!
        lds_w1(17),
        0x0079,
        out(0x27, 17),
        // Also mirror MSB (ADCH bit 7, V(PC0) > VCC/2) onto PB5 (LED pin: DDRB=0x20, PORTB)
        ldi(18, 0x20),
        out(0x04, 18), // DDRB = 0x20
        sbrs(17, 7),
        ldi(18, 0x00),
        out(0x05, 18), // PORTB = 0x20 if V(PC0)>2.5V else 0x00
        // RJMP back to loop (-16 words)
        rjmp(-16),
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
        assert_eq!(flash[0], 0xE400); // LDI r16, 0x40
                                      // Corrupt a checksum byte -> must error!
        let bad = hex.replacen("00", "FF", 1);
        assert!(parse_ihex_to_avr_flash(&bad, 16_384).is_err());
    }

    #[test]
    fn avr_core_executes_real_adc_pwm_and_uart_firmware() {
        let hex = builtin_avr_adc_pwm_hex();
        let mut mcu = AvrMcu::from_ihex(McuVariant::ATmega328P, 16_000_000.0, &hex).unwrap();
        mcu.set_analog_pin_voltage("VCC", 5.0);
        mcu.set_analog_pin_voltage("GND", 0.0);
        mcu.set_analog_pin_voltage("PC0", 3.75); // 75% of 5.0 V -> ADC ~ 767, ADCH ~ 191, PB5 HIGH

        // Advance 250 us (4000 CPU cycles): enough for startup UART + multiple ADC conversions + PWM!
        mcu.advance_to_time(250e-6);

        assert_eq!(mcu.uart_tx(), "OK\n", "real USART0 TX bytes must match");
        assert_eq!(mcu.pin_drive("PB5").mode_tag, "OUT·H");
        assert!((mcu.pin_drive("PB5").voltage_v - 5.0).abs() < 1e-6);
        assert!(
            (i32::from(mcu.telemetry("U1", &[]).adc_last) - 767).abs() <= 2,
            "10-bit ADC must read 3.75/5.0 * 1023 ≈ 767"
        );

        // Drop analog input PC0 to 1.0 V (< 2.5 V) and advance -> PB5 must flip LOW!
        mcu.set_analog_pin_voltage("PC0", 1.0);
        mcu.advance_to_time(320e-6);
        assert_eq!(mcu.pin_drive("PB5").mode_tag, "OUT·L");
        assert!(mcu.pin_drive("PB5").voltage_v.abs() < 1e-6);

        // Brown-out test: sag VCC below 2.2 V -> BOR puts all pins into Hi-Z reset!
        mcu.set_analog_pin_voltage("VCC", 1.5);
        assert_eq!(mcu.pin_drive("PB5").mode_tag, "RST");
        assert!(mcu.pin_drive("PB5").conductance_s < 1e-6);
    }
}
