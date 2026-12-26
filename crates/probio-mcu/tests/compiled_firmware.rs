//! Programs from real compilers, run on each core. See `firmware/build.sh`.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::collections::HashMap;

use probio_mcu::{
    encode_bytes_to_ihex, parse_mcu_elf, read_firmware, Crystal, McuCore, McuRunSpec, McuVariant,
};

const ARM: McuVariant = McuVariant::Stm32F0;
const M3: McuVariant = McuVariant::Stm32F1;
const M4: McuVariant = McuVariant::Stm32F4;
const RISCV: McuVariant = McuVariant::Rv32Imac;
const AVR: McuVariant = McuVariant::ATmega328P;

fn load(elf: &[u8], variant: McuVariant, f_cpu_hz: f64) -> McuCore {
    let program = parse_mcu_elf(elf, variant.max_flash_bytes()).unwrap();
    let mut core = McuCore::from_spec(&McuRunSpec {
        reference: "U1".into(),
        variant,
        f_cpu_hz,
        firmware_hex: encode_bytes_to_ihex(program.base_addr, &program.image_bytes),
        pin_nodes: HashMap::new(),
        uart_rx_input: String::new(),
        symbols: program.symbols,
        watch: None,
        crystal: Crystal::default(),
    })
    .unwrap();
    core.set_analog_pin_voltage("GND", 0.0);
    core.set_analog_pin_voltage("VCC", variant.nominal_vdd_v());
    core
}

fn printed(core: &McuCore) -> String {
    core.telemetry("", &[]).uart_tx
}

fn run_until_dot(core: &mut McuCore) -> String {
    let mut t = 0.0;
    while t < 10.0 && !printed(core).contains('.') {
        t += 0.01;
        core.advance_to_time(t);
    }
    printed(core)
}

/// What a UART at the other end of the wire makes of it.
struct Listener {
    pin: &'static str,
    bit_s: f64,
    since: Option<f64>,
    bits: Vec<bool>,
    text: String,
}

impl Listener {
    const fn new(pin: &'static str, baud: f64) -> Self {
        Self {
            pin,
            bit_s: 1.0 / baud,
            since: None,
            bits: Vec::new(),
            text: String::new(),
        }
    }

    fn hear(&mut self, t: f64, core: &McuCore) {
        let drive = core.pin_drive(self.pin);
        let high = drive.conductance_s < 1e-3 || drive.voltage_v > 1.5;
        match self.since {
            None if !high => self.since = Some(t),
            Some(start) if t >= start + self.bit_s * (self.bits.len() as f64 + 1.5) => {
                self.bits.push(high);
                if self.bits.len() == 9 {
                    assert!(self.bits[8], "no stop bit after {:?}", self.text);
                    let byte = (0..8).fold(0, |b, k| b | u8::from(self.bits[k]) << k);
                    self.text.push(char::from(byte));
                    self.bits.clear();
                    self.since = None;
                }
            }
            _ => {}
        }
    }
}

/// Runs from one time to another in steps like those of the simulator. For each pin: how much of
/// the time it was high, and how often it rose.
fn watch<const N: usize>(
    core: &mut McuCore,
    [from, to]: [f64; 2],
    pins: [&str; N],
    mut each: impl FnMut(f64, &McuCore),
) -> [(f64, usize); N] {
    let steps = ((to - from) / 1e-6).round() as usize;
    let mut out = [(0.0, 0); N];
    let mut was = [true; N];
    for step in 1..=steps {
        let t = from + step as f64 * 1e-6;
        core.advance_to_time(t);
        each(t, core);
        for (k, pin) in pins.iter().enumerate() {
            let high = core.pin_drive(pin).voltage_v > 1.5;
            out[k].0 += f64::from(u8::from(high)) / steps as f64;
            out[k].1 += usize::from(high && !was[k]);
            was[k] = high;
        }
    }
    out
}

#[test]
fn every_core_computes_what_this_computer_does() {
    let expected = include_str!("firmware/arithmetic.txt");
    let expected_avr = include_str!("firmware/arithmetic-avr.txt");
    for (elf, variant, expected) in [
        (
            &include_bytes!("firmware/arithmetic-arm.elf")[..],
            ARM,
            expected,
        ),
        (include_bytes!("firmware/arithmetic-m3.elf"), M3, expected),
        (include_bytes!("firmware/arithmetic-m4.elf"), M4, expected),
        (
            include_bytes!("firmware/signals.elf"),
            M4,
            include_str!("firmware/signals.txt"),
        ),
        (
            include_bytes!("firmware/arithmetic-riscv.elf"),
            RISCV,
            expected,
        ),
        (
            include_bytes!("firmware/arithmetic-avr.elf"),
            AVR,
            expected_avr,
        ),
    ] {
        let printed = run_until_dot(&mut load(elf, variant, 16e6));
        // Git may have given the file the line ends of Windows.
        let expected = expected.replace('\r', "");
        assert_eq!(printed.trim_end(), expected.trim_end(), "{variant:?}");
    }
}

/// Ticks, sleep, serial by interrupt, a button and the ADC, for 100 ms.
fn work_through(core: &mut McuCore, tx: &'static str, button: &str, analog: &str) -> String {
    let vdd = core.telemetry("", &[]).vcc_v;
    core.set_analog_pin_voltage(button, vdd);
    core.set_analog_pin_voltage(analog, vdd * 0.75);
    let mut wire = Listener::new(tx, 115_200.0);
    watch(core, [0.0, 0.0255], [], |t, c| wire.hear(t, c));
    core.set_analog_pin_voltage(button, 0.0);
    watch(core, [0.0255, 0.0355], [], |t, c| wire.hear(t, c));
    core.set_analog_pin_voltage(button, vdd);
    core.queue_uart_rx(b"HAL");
    watch(core, [0.0355, 0.0945], [], |t, c| wire.hear(t, c));
    core.queue_uart_rx(b"#");
    watch(core, [0.0945, 0.0975], [], |t, c| wire.hear(t, c));
    let told = core.telemetry("", &[]);
    assert_eq!(told.fault, None);
    assert_eq!(told.not_simulated, Vec::<String>::new());
    assert_eq!(wire.text, told.uart_tx, "the wire has what the chip sent");
    wire.text
}

#[test]
fn an_avr_works_by_interrupts() {
    let mut core = load(include_bytes!("firmware/interrupts-avr.elf"), AVR, 16e6);
    let text = work_through(&mut core, "PD1", "PD2", "PC0");
    // Timer2 up and down 510 counts of 64 cycles: 490 times a second, 46 in 94.5 ms.
    let (start, end) = text.split_once('=').unwrap();
    assert_eq!(start, "Pa300ttbtIBMtttttt");
    assert!(["002d", "002e", "002f"].contains(&end), "{end}");
    // Arduino's analogWrite on pins 6 and 11.
    let [six, eleven] = watch(&mut core, [0.1, 0.2], ["PD6", "PB3"], |_, _| {});
    assert!(
        (six.0 - 193.0 / 256.0).abs() < 0.01 && (97..=98).contains(&six.1),
        "{six:?}"
    );
    assert!(
        (eleven.0 - 64.0 / 255.0).abs() < 0.01 && (48..=50).contains(&eleven.1),
        "{eleven:?}"
    );
}

#[test]
fn an_arm_works_by_interrupts_and_switches_tasks() {
    let mut core = load(include_bytes!("firmware/interrupts-arm.elf"), ARM, 8e6);
    let text = work_through(&mut core, "PA9", "PA0", "PA1");
    let (start, end) = text.split_once('=').unwrap();
    assert_eq!(start, "HSac00ttbtIBMtttttt");
    // TIM14 twice a millisecond, once the memory is set up at 8 MHz.
    let count = u32::from_str_radix(&end[..4], 16).unwrap();
    assert!((180..=190).contains(&count) && end.ends_with('B'), "{end}");
    let [pwm] = watch(&mut core, [0.1, 0.2], ["PA6"], |_, _| {});
    assert!(
        (pwm.0 - 0.25).abs() < 0.01 && (99..=101).contains(&pwm.1),
        "{pwm:?}"
    );
}

#[test]
fn an_stm32f1_and_an_stm32f4_work_by_interrupts_too() {
    for (elf, variant) in [
        (&include_bytes!("firmware/interrupts-m3.elf")[..], M3),
        (include_bytes!("firmware/interrupts-m4.elf"), M4),
    ] {
        let mut core = load(elf, variant, 8e6);
        let text = work_through(&mut core, "PA9", "PA0", "PA1");
        let (start, end) = text.split_once('=').unwrap();
        assert!(
            ["HSabffttbtIBMtttttt", "HSac00ttbtIBMtttttt"].contains(&start),
            "{start}"
        );
        // TIM4 twice a millisecond.
        let count = u32::from_str_radix(&end[..4], 16).unwrap();
        assert!((185..=192).contains(&count) && end.ends_with('B'), "{end}");
        let [pwm] = watch(&mut core, [0.1, 0.2], ["PA6"], |_, _| {});
        assert!(
            (pwm.0 - 0.25).abs() < 0.01 && (99..=101).contains(&pwm.1),
            "{pwm:?}"
        );
        assert_eq!(core.telemetry("", &[]).mistakes, Vec::<String>::new());
    }
}

/// DMA, a timer that starts the ADC, one that times a pulse, an encoder and a half bridge.
#[test]
fn the_parts_of_an_stm32f1_and_an_stm32f4_work_by_themselves() {
    for (elf, variant) in [
        (&include_bytes!("firmware/classic-m3.elf")[..], M3),
        (include_bytes!("firmware/classic-m4.elf"), M4),
    ] {
        let mut core = load(elf, variant, 8e6);
        for (pin, v) in [
            ("PA0", 0.0),
            ("PA1", 1.25),
            ("PA2", 2.5),
            ("PB4", 0.0),
            ("PB5", 0.0),
        ] {
            core.set_analog_pin_voltage(pin, v);
        }
        core.advance_to_time(0.005);
        core.set_analog_pin_voltage("PA0", 3.3);
        core.advance_to_time(0.0053);
        core.set_analog_pin_voltage("PA0", 0.0);
        // Eighty steps of the encoder one way and twenty back.
        for step in 0..100_i32 {
            let at = if step < 80 { step + 1 } else { 159 - step };
            core.advance_to_time(0.007 + f64::from(step) * 1e-4);
            let high = |on: bool| if on { 3.3 } else { 0.0 };
            core.set_analog_pin_voltage("PB4", high(matches!(at & 3, 1 | 2)));
            core.set_analog_pin_voltage("PB5", high(matches!(at & 3, 2 | 3)));
        }
        core.advance_to_time(0.05);
        assert_eq!(
            printed(&core),
            "sent alone dA60c1P012cE003cCdf8a8a2bB.",
            "{variant:?}"
        );
        // The two transistors of the half bridge are never on together.
        let pins = ["PA8", "PB13", "PB6"];
        let mut on = [0; 3];
        for step in 1..=20_000 {
            core.advance_to_time(0.05 + f64::from(step) * 1e-7);
            let now = pins.map(|p| core.pin_drive(p).voltage_v > 1.5);
            assert!(!(now[0] && now[1]), "{variant:?}");
            for (n, high) in on.iter_mut().zip(now) {
                *n += u32::from(high);
            }
        }
        for (n, share) in on.into_iter().zip([0.45, 0.45, 0.25]) {
            let is = f64::from(n) / 20_000.0;
            assert!((is - share).abs() < 0.01, "{variant:?} {is} for {share}");
        }
        assert_eq!(core.telemetry("", &[]).fault, None);
    }
}

#[test]
fn a_riscv_works_by_interrupts() {
    let mut core = load(include_bytes!("firmware/interrupts-riscv.elf"), RISCV, 16e6);
    let text = work_through(&mut core, "GPIO9", "GPIO1", "GPIO0");
    // The program interrupts itself every 10 ms.
    assert_eq!(text, "Eac00ttbtIBMtttttt=0009");
    let [pwm] = watch(&mut core, [0.1, 0.11], ["GPIO6"], |_, _| {});
    assert!(
        (pwm.0 - 0.25).abs() < 0.01 && (159..=161).contains(&pwm.1),
        "{pwm:?}"
    );
}

#[test]
fn the_bigger_avrs_reach_further_and_have_more() {
    let duties = |core: &mut McuCore, pins: [&str; 2]| {
        watch(core, [0.05, 0.06], pins, |_, _| {}).map(|(on, _)| (on * 100.0).round() as i32)
    };
    // The program runs for 40 ms and then says what it counted.
    let run = |elf: &[u8], variant, volts: [(&str, f64); 2], change: &str| {
        let mut core = load(elf, variant, 16e6);
        for (pin, v) in volts {
            core.set_analog_pin_voltage(pin, v);
        }
        for pin in ["PE6", change] {
            core.set_analog_pin_voltage(pin, 0.0);
        }
        core.set_analog_pin_voltage("PJ0", 5.0);
        core.advance_to_time(0.005);
        // Three pulses, for the interrupts on a rising edge and on any change.
        for step in 0..6 {
            let v = if step % 2 == 0 { 5.0 } else { 0.0 };
            core.set_analog_pin_voltage("PE6", v);
            core.set_analog_pin_voltage(change, v);
            core.advance_to_time(0.0051 + f64::from(step) * 1e-4);
        }
        // An `a` at 1 Mbaud.
        core.advance_to_time(0.006);
        for bit in 0..10 {
            let high = (0x61_u16 << 1 | 0x200) >> bit & 1 != 0;
            core.set_analog_pin_voltage("PJ0", if high { 5.0 } else { 0.0 });
            core.advance_to_time(0.006 + f64::from(bit + 1) * 1e-6);
        }
        core.advance_to_time(0.05);
        core
    };

    let mega = include_bytes!("firmware/big-2560.elf");
    let volts = [("PF0", 1.25), ("PK1", 4.0)];
    let mut core = run(mega, McuVariant::ATmega2560, volts, "PK5");
    // Calls to beyond 128 KB and a byte from there, then the counts, the byte and the ADC.
    assert_eq!(printed(&core), "42 15 7 40 3 6 97 256 819 225 .");
    assert_eq!(duties(&mut core, ["PL4", "PG5"]), [25, 75]);

    let small = include_bytes!("firmware/big-32u4.elf");
    let volts = [("PF7", 1.25), ("PD6", 4.0)];
    let mut core = run(small, McuVariant::ATmega32U4, volts, "PB5");
    let text = printed(&core);
    let ends = text.starts_with("40 3 6 ") && text.ends_with(" 256 819 225 .");
    assert!(ends, "{text}");
    // Its own Timer4, with 10 bits.
    assert_eq!(duties(&mut core, ["PC7", "PD7"]), [75, 25]);
}

#[test]
fn an_attiny85_has_its_own_registers() {
    let mut core = load(
        include_bytes!("firmware/tiny.elf"),
        McuVariant::ATtiny85,
        8e6,
    );
    core.set_analog_pin_voltage("PB3", 5.0);
    core.set_analog_pin_voltage("PB2", 1.25);
    watch(&mut core, [0.0, 0.002], [], |_, _| {});
    // 8 MHz / 8 / 256 = 3906 Hz, and half of it from switching over.
    let [pwm, half, led] = watch(&mut core, [0.002, 0.102], ["PB0", "PB1", "PB4"], |_, _| {});
    assert!(
        (pwm.0 - 0.25).abs() < 0.01 && (389..=392).contains(&pwm.1),
        "{pwm:?}"
    );
    assert!(
        (half.0 - 0.5).abs() < 0.01 && (194..=196).contains(&half.1),
        "{half:?}"
    );
    assert_eq!(led.1, 0);
    core.set_analog_pin_voltage("PB2", 4.0);
    core.set_analog_pin_voltage("PB3", 0.0);
    let [pwm, led] = watch(&mut core, [0.103, 0.203], ["PB0", "PB4"], |_, _| {});
    assert!(
        (pwm.0 - 0.8).abs() < 0.01 && led.0 > 0.99,
        "{pwm:?} {led:?}"
    );
}

#[test]
fn time_in_reset_is_not_made_up_for() {
    for (elf, variant, button) in [
        (
            &include_bytes!("firmware/interrupts-avr.elf")[..],
            AVR,
            "PC6",
        ),
        (include_bytes!("firmware/interrupts-arm.elf"), ARM, "NRST"),
        (include_bytes!("firmware/interrupts-m3.elf"), M3, "NRST"),
        (include_bytes!("firmware/interrupts-m4.elf"), M4, "NRST"),
        (
            include_bytes!("firmware/interrupts-riscv.elf"),
            RISCV,
            "NRST",
        ),
    ] {
        let mut core = load(
            elf,
            variant,
            if button == "NRST" && variant != RISCV {
                8e6
            } else {
                16e6
            },
        );
        core.set_analog_pin_voltage(button, 0.0);
        core.advance_to_time(0.05);
        assert_eq!(core.telemetry("", &[]).cycles_executed, 0);
        core.set_analog_pin_voltage(button, 5.0);
        core.advance_to_time(0.0595);
        assert_eq!(printed(&core).matches('t').count(), 0, "{variant:?}");
        core.advance_to_time(0.0735);
        assert_eq!(printed(&core).matches('t').count(), 2, "{variant:?}");
    }
}

/// What stops a real chip stops this one, and says why.
#[test]
fn a_crash_is_reported() {
    let start = |variant, code: &[u8]| {
        let base = if variant == ARM { 0x0800_0000 } else { 0 };
        let mut core = McuCore::from_spec(&McuRunSpec {
            reference: "U1".into(),
            variant,
            f_cpu_hz: 8e6,
            firmware_hex: encode_bytes_to_ihex(base, code),
            pin_nodes: HashMap::new(),
            uart_rx_input: String::new(),
            symbols: Vec::new(),
            watch: None,
            crystal: Crystal::default(),
        })
        .unwrap();
        core.set_analog_pin_voltage("VCC", variant.nominal_vdd_v());
        core.advance_to_time(1e-4);
        core.telemetry("", &[]).fault.unwrap_or_default()
    };
    let arm = |code: [u16; 4]| {
        let mut image = vec![0, 0x10, 0, 0x20, 9, 0, 0, 8];
        image.extend(code.iter().flat_map(|c| c.to_le_bytes()));
        start(ARM, &image)
    };
    // UDF; a word from address 1; a jump to 0x1000_0000; a loop, which is fine.
    let unknown = arm([0xDE00, 0, 0, 0]);
    assert!(unknown.contains("0x8000008"), "{unknown}");
    let odd = arm([0x2001, 0x6800, 0xE7FE, 0]);
    assert!(odd.contains("odd address 0x1"), "{odd}");
    let lost = arm([0x2001, 0x0700, 0x4700, 0]);
    assert!(lost.contains("without code"), "{lost}");
    assert_eq!(arm([0xE7FE, 0, 0, 0]), "");
    let ebreak = start(RISCV, &0x0010_0073_u32.to_le_bytes());
    assert!(ebreak.contains("breakpoint"), "{ebreak}");
    let past_the_end = start(RISCV, &0x0000_0013_u32.to_le_bytes());
    assert!(past_the_end.contains("without code"), "{past_the_end}");
}

/// What the board does to a program that is right by itself.
#[test]
fn boot0_and_the_crystal_count() {
    let elf = include_bytes!("firmware/interrupts-m4.elf");
    let program = parse_mcu_elf(elf, M4.max_flash_bytes()).unwrap();
    let run = |mhz: f64, crystal, boot0| {
        let mut core = McuCore::from_spec(&McuRunSpec {
            reference: "U1".into(),
            variant: M4,
            f_cpu_hz: mhz * 1e6,
            firmware_hex: encode_bytes_to_ihex(program.base_addr, &program.image_bytes),
            pin_nodes: HashMap::new(),
            uart_rx_input: String::new(),
            symbols: Vec::new(),
            watch: None,
            crystal,
        })
        .unwrap();
        core.set_analog_pin_voltage("VCC", 3.3);
        core.set_analog_pin_voltage("BOOT0", boot0);
        core.advance_to_time(1e-3);
        let told = core.telemetry("", &[]);
        (told.uart_tx, told.fault.unwrap_or_default(), told.mistakes)
    };
    let (text, fault, mistakes) = run(8.0, Crystal::Drawn, 0.0);
    assert!(
        text.starts_with("HSa") && fault.is_empty(),
        "{text} {fault}"
    );
    assert!(mistakes.is_empty(), "{mistakes:?}");
    let (_, _, mistakes) = run(25.0, Crystal::Drawn, 0.0);
    assert!(mistakes[0].contains("8 MHz, and this one is 25"));
    // A module has the crystal its programs are for.
    assert!(run(25.0, Crystal::Unknown, 0.0).2.is_empty());
    let (_, _, mistakes) = run(8.0, Crystal::Missing, 0.0);
    assert!(mistakes[0].contains("PH0"), "{mistakes:?}");
    let (text, fault, _) = run(8.0, Crystal::Drawn, 3.3);
    assert!(text.is_empty() && fault.contains("BOOT0"), "{fault}");
}

#[test]
fn a_file_for_another_chip_is_refused() {
    let arm = include_bytes!("firmware/tiny.elf");
    let why = read_firmware(arm, ARM).unwrap_err();
    assert!(why.contains("built for AVR8"), "{why}");
    let big = include_bytes!("firmware/arithmetic-avr.elf");
    let why = read_firmware(big, McuVariant::ATtiny85).unwrap_err();
    assert!(why.contains("8192"), "{why}");
    assert!(read_firmware(b"\xFF\xD8", AVR).is_err());
    let good = read_firmware(big, AVR).unwrap();
    assert!(good.symbols.iter().any(|s| s.name == "main"));
    // Numbers of the linker script are no places in the program.
    assert!(good.symbols.iter().all(|s| s.name != "STACK_TOP"));
}

/// Damaged or random programs do whatever they do, but never take the simulator down.
#[test]
fn garbage_never_panics() {
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let rounds = std::env::var("PROBIO_ROUNDS").map_or(60, |n| n.parse().unwrap());
    for round in 0..rounds {
        for variant in [
            AVR,
            McuVariant::ATtiny85,
            ARM,
            McuVariant::Stm32G0,
            M3,
            M4,
            McuVariant::Rp2040,
            RISCV,
        ] {
            let mut code: Vec<u8> = (0..512).flat_map(|_| random().to_le_bytes()).collect();
            let base = if variant == RISCV || variant.is_avr() {
                0
            } else {
                0x0800_0000
            };
            if base != 0 {
                code[..8].copy_from_slice(&[0, 0x10, 0, 0x20, 9, 0, 0, 8]);
                // Bases of peripherals in the registers, so that random stores land on them.
                let bases = [
                    0x4800_0000_u32,
                    0x4000_0400,
                    0x4001_3800,
                    0xE000_E100,
                    0x4000_5400,
                    0x4001_0800,
                    0x4002_1000,
                    0x4002_3800,
                    0x4001_2000,
                    0x4002_6000,
                    0x4001_2C00,
                    0xE000_ED00,
                ];
                let at = bases[round % bases.len()].to_le_bytes();
                code[8..12].copy_from_slice(&[0, 0x4C, 0x01, 0xE0]); // ldr r4, base; b on
                code[12..16].copy_from_slice(&at);
            }
            let mut core = McuCore::from_spec(&McuRunSpec {
                reference: "U1".into(),
                variant,
                f_cpu_hz: 16e6,
                firmware_hex: encode_bytes_to_ihex(base, &code),
                pin_nodes: HashMap::new(),
                uart_rx_input: "hello".into(),
                symbols: Vec::new(),
                watch: None,
                crystal: Crystal::default(),
            })
            .unwrap();
            for step in 1..=40 {
                let pin = ["PB1", "PA3", "GPIO4", "NRST", "VCC"][random() as usize % 5];
                let volts = (random() % 60) as f64 / 10.0 - 0.5;
                core.set_analog_pin_voltage(pin, volts);
                core.advance_to_time(f64::from(step) * 20e-6);
                let told = core.telemetry("U1", &[pin.to_string()]);
                assert!(told.adc_last < 1 << told.adc_bits);
            }
            core.reset_epoch();
        }
    }
}

/// Every program in the folder named by `PROBIO_FIRMWARE`, or nothing.
#[test]
fn whatever_else_is_at_hand() {
    let Some(dir) = std::env::var_os("PROBIO_FIRMWARE") else {
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|f| f.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "elf"))
        .collect();
    files.sort();
    for f in files {
        let name = f.file_stem().unwrap().to_string_lossy().into_owned();
        let variant = match &name[..2] {
            "ar" => ARM,
            "ri" => RISCV,
            _ => AVR,
        };
        let printed = run_until_dot(&mut load(&std::fs::read(&f).unwrap(), variant, 16e6));
        println!("{name:16} {printed:?}");
    }
}

/// Built with the maker's own libraries: it starts as real programs do, uses both processors, the
/// DMA, a PIO program, interrupts of the timer, and calculates with the functions in the ROM.
#[test]
fn a_program_for_the_rp2040_runs() {
    let elf = include_bytes!("firmware/pico.elf");
    let mut core = load(elf, McuVariant::Rp2040, 12e6);
    let text = run_until_dot(&mut core);
    let lines: Vec<&str> = text.lines().collect();
    let expected = "V0.00 D4950 C210 F1.4142 0.841471 I4 P1.";
    assert_eq!(lines.last(), Some(&expected), "{text}");
    let state = core.telemetry("", &[]);
    assert_eq!(state.not_simulated, [""; 0]);
    assert!((state.f_cpu_hz - 125e6).abs() < 1.0);
}

#[test]
fn the_examples_show_the_pins_of_their_chip() {
    for (variant, [analog, pwm, led], says) in [
        (McuVariant::Rp2040, ["GP26", "GP16", "GP25"], "PICO\nhi"),
        (M3, ["PA1", "PA6", "PA5"], "ARM\nhi"),
        (M4, ["PA1", "PA6", "PA5"], "ARM\nhi"),
    ] {
        let mut core = McuCore::from_spec(&McuRunSpec {
            reference: "U1".into(),
            variant,
            f_cpu_hz: variant.default_clock_hz(),
            firmware_hex: probio_mcu::builtin_firmware_hex_for_variant(variant),
            pin_nodes: HashMap::new(),
            uart_rx_input: "hi".into(),
            symbols: Vec::new(),
            watch: None,
            crystal: Crystal::default(),
        })
        .unwrap();
        core.set_analog_pin_voltage("GND", 0.0);
        core.set_analog_pin_voltage("VCC", 3.3);
        let mut t = 0.0;
        for (volts, lit, duty) in [(2.475, "OUT·H", 0.75), (0.825, "OUT·L", 0.25)] {
            core.set_analog_pin_voltage(analog, volts);
            let mut high = 0;
            t += 1e-3;
            core.advance_to_time(t);
            for _ in 0..2000 {
                t += 0.37e-6;
                core.advance_to_time(t);
                high += u32::from(core.pin_drive(pwm).mode_tag == "PWM·H");
            }
            assert_eq!(core.pin_drive(led).mode_tag, lit, "{variant:?}");
            assert!((f64::from(high) / 2000.0 - duty).abs() < 0.02, "{high}");
        }
        assert_eq!(printed(&core), says);
        assert_eq!(core.telemetry("", &[]).mistakes, Vec::<String>::new());
    }
}
