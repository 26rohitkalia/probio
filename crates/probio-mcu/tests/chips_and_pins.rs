//! Which chip a KiCad symbol stands for, and which pin a name on it means.

use probio_mcu::McuVariant::{
    self, ATmega2560, ATmega328P, ATmega32U4, ATtiny85, Rp2040, Rv32Imac, Stm32F0, Stm32F1,
    Stm32F4, Stm32G0,
};

#[test]
fn only_chips_whose_programs_run_here_are_known() {
    for (name, chip) in [
        ("ATmega328P-PU", Some(ATmega328P)),
        ("MCU_Module:Arduino_UNO_R3", Some(ATmega328P)),
        ("Arduino_Nano_v3.x", Some(ATmega328P)),
        ("Arduino Nano ATmega328", Some(ATmega328P)),
        ("Arduino_Leonardo", Some(ATmega32U4)),
        ("Arduino_Micro", Some(ATmega32U4)),
        ("SparkFun Pro Micro", Some(ATmega32U4)),
        ("ATmega32U4-A", Some(ATmega32U4)),
        ("Arduino_Mega2560_R3", Some(ATmega2560)),
        ("Arduino Mega", Some(ATmega2560)),
        ("ATmega2560-16A", Some(ATmega2560)),
        ("Arduino_Nano_RP2040_Connect", Some(Rp2040)),
        ("ATtiny45-20S", Some(ATtiny85)),
        ("STM32F030F4Px", Some(Stm32F0)),
        ("STM32G031K8Tx", Some(Stm32G0)),
        ("RaspberryPi_Pico_W", Some(Rp2040)),
        ("Pico", Some(Rp2040)),
        ("RPi_Pico", Some(Rp2040)),
        ("Molex_PicoBlade_1x04", None),
        ("PICO II 5A", None),
        ("RaspberryPi_Pico2", None),
        ("RV32IMAC", Some(Rv32Imac)),
        // Close relatives, or names that only look alike.
        ("Arduino_Nano_Every", None),
        ("Arduino_Due", None),
        ("Arduino_Nano_ESP32", None),
        ("STM32F103C8T6", Some(Stm32F1)),
        ("STM32F407VGTx", Some(Stm32F4)),
        ("NUCLEO64-F411RE", Some(Stm32F4)),
        ("NUCLEO144-H743ZI", None),
        ("Maple_Mini", Some(Stm32F1)),
        ("BluePill", Some(Stm32F1)),
        ("WeAct_BlackPill", Some(Stm32F4)),
        ("STM32H743ZITx", None),
        ("ESP32-WROOM-32", None),
        ("ATmega4809-A", None),
        ("ProMicro_ESP32-S3", None),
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
        (ATmega2560, "ATmega2560-16A", "PL3", "PL3"),
        (ATmega2560, "ATmega2560-16A", "~{RESET}", "RESET"),
        (ATmega2560, "Arduino_Mega2560_R3", "D53", "PB0"),
        (ATmega2560, "Arduino_Mega2560_R3", "A8", "PK0"),
        (ATmega32U4, "ATmega32U4-A", "~{HWB}/PE2", "PE2"),
        (ATmega32U4, "Arduino_Leonardo", "D3/SCL", "PD0"),
        (ATmega32U4, "Arduino_Leonardo", "A0", "PF7"),
        (Rp2040, "Arduino_Nano_RP2040_Connect", "SDA/A4", "GP12"),
        (Stm32F0, "STM32F030F4Px", "PC14-OSC32_IN", "PC14"),
        (Stm32G0, "STM32G031K8Tx", "PF2-NRST", "NRST"),
        (Stm32F1, "BluePill", "B12", "PB12"),
        (Stm32F1, "BluePill", "PC13", "PC13"),
        (Stm32F1, "BluePill", "3V3", "VCC"),
        (Stm32F1, "Maple_Mini", "BUT/D32", "PB8"),
        (Stm32F1, "Maple_Mini", "D6/SCK1", "PA5"),
        (Stm32F1, "STM32F103C8Tx", "PC13", "PC13"),
        (Stm32F1, "STM32F103C8Tx", "BOOT0", "BOOT0"),
        (Stm32F4, "NUCLEO64-F411RE", "STLINK_TMS/PA13", "PA13"),
        (Stm32F4, "NUCLEO64-F411RE", "~{RESET}", "RESET"),
        (Stm32F4, "STM32F407VGTx", "VREF+", "AREF"),
        (Rp2040, "RaspberryPi_Pico", "GPIO26_ADC0", "GP26"),
        (Rp2040, "RP2040", "GPIO7", "GP7"),
        (Rp2040, "RaspberryPi_Pico", "3V3_EN", "3V3_EN"),
        (Rv32Imac, "RV32IMAC", "GPIO6/PWM0", "GPIO6"),
    ] {
        assert_eq!(chip.pin_named(symbol, name), pin, "{symbol} {name}");
    }
}
