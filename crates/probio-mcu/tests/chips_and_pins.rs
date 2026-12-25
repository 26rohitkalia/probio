//! Which chip a KiCad symbol stands for, and which pin a name on it means.

use probio_mcu::McuVariant::{self, ATmega328P, ATtiny85, Rp2040, Rv32Imac, Stm32F0, Stm32G0};

#[test]
fn only_chips_whose_programs_run_here_are_known() {
    for (name, chip) in [
        ("ATmega328P-PU", Some(ATmega328P)),
        ("MCU_Module:Arduino_UNO_R3", Some(ATmega328P)),
        ("Arduino_Nano_v3.x", Some(ATmega328P)),
        ("ATtiny45-20S", Some(ATtiny85)),
        ("STM32F030F4Px", Some(Stm32F0)),
        ("STM32G031K8Tx", Some(Stm32G0)),
        ("RaspberryPi_Pico_W", Some(Rp2040)),
        ("RV32IMAC", Some(Rv32Imac)),
        // Close relatives, or names that only look alike.
        ("Arduino_Leonardo", None),
        ("Arduino_Mega2560_R3", None),
        ("Arduino_Nano_ESP32", None),
        ("ATmega2560-16A", None),
        ("STM32F103C8T6", None),
        ("STM32F407VGTx", None),
        ("ESP32-WROOM-32", None),
        ("PIC16F1328", None),
        ("CH32V003", None),
        ("RP2350A", None),
    ] {
        assert_eq!(McuVariant::from_name(name), chip, "{name}");
    }
}

#[test]
fn pins_go_by_the_names_kicad_gives_them() {
    for (chip, symbol, name, pin) in [
        (ATmega328P, "ATmega328P-P", "~{RESET}/PC6", "RESET"),
        (ATmega328P, "ATmega328P-P", "XTAL1/PB6", "PB6"),
        (ATmega328P, "ATmega328P-P", "AREF", "AREF"),
        (ATtiny85, "ATtiny85-20P", "AREF/PB0", "PB0"),
        (ATtiny85, "ATtiny85-20P", "~{RESET}/PB5", "RESET"),
        (ATmega328P, "Arduino_UNO_R3", "D13", "PB5"),
        (ATmega328P, "Arduino_UNO_R3", "D1/TX", "PD1"),
        (ATmega328P, "Arduino_UNO_R3", "SDA/A4", "PC4"),
        (ATmega328P, "Arduino_UNO_R3", "+5V", "VCC"),
        (ATmega328P, "Arduino_UNO_R3", "3V3", "3V3"),
        (Stm32F0, "STM32F030F4Px", "PC14-OSC32_IN", "PC14"),
        (Stm32G0, "STM32G031K8Tx", "PF2-NRST", "NRST"),
        (Rp2040, "RaspberryPi_Pico", "GPIO26_ADC0", "GP26"),
        (Rp2040, "RP2040", "GPIO7", "GP7"),
        (Rp2040, "RaspberryPi_Pico", "3V3_EN", "3V3_EN"),
        (Rv32Imac, "RV32IMAC", "GPIO6/PWM0", "GPIO6"),
    ] {
        assert_eq!(chip.pin_named(symbol, name), pin, "{symbol} {name}");
    }
}
