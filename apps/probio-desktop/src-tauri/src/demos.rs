//! Zero-setup built-in KiCad 9 `.kicad_sch` demo circuits with authentic embedded
//! `(lib_symbols ...)` vector geometry for instant out-of-the-box simulation.

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct DemoMetadata {
    pub id: &'static str,
    pub name: &'static str,
    pub subtitle: &'static str,
    pub default_analysis: &'static str,
    pub default_stop_s: f64,
    pub default_probes: &'static [&'static str],
}

pub const DEMOS: &[DemoMetadata] = &[
    DemoMetadata {
        id: "rc-mosfet",
        name: "RC Filter + NMOS Stage",
        subtitle: "2N7002 common-source switching & RC gate shaping",
        default_analysis: "tran",
        default_stop_s: 2.0e-3,
        default_probes: &["vgate", "vout", "vin"],
    },
    DemoMetadata {
        id: "buck-12v-5v",
        name: "Buck Converter (12 V → 5 V)",
        subtitle: "100 kHz switching LC filter with 1N5819 & capacitor ESR",
        default_analysis: "tran",
        default_stop_s: 500.0e-6,
        default_probes: &["vsw", "vout"],
    },
    DemoMetadata {
        id: "rlc-bode",
        name: "2nd-Order RLC Active Filter",
        subtitle: "Resonant filter for AC Bode, phase margin, FFT & Monte Carlo",
        default_analysis: "ac",
        default_stop_s: 2.0e-3,
        default_probes: &["vout", "vmid"],
    },
    DemoMetadata {
        id: "avr-adc-pwm",
        name: "ATmega328P ADC→PWM Controller",
        subtitle: "Live 16 MHz AVR8 · RV1 Pot, SW1 Button, Glowing LED, PWM & 8N1 UART",
        default_analysis: "tran",
        default_stop_s: 450.0e-6,
        default_probes: &["vadc", "vpwm", "vtx", "vled"],
    },
    DemoMetadata {
        id: "stm32f0-arm-pwm",
        name: "STM32F0 ARM Cortex-M0 ADC→PWM",
        subtitle: "Live 16 MHz ARMv6-M Thumb · 12-bit ADC, 62.5 kHz TIM2 PWM, 8N1 USART1 & NRST",
        default_analysis: "tran",
        default_stop_s: 450.0e-6,
        default_probes: &["vadc", "vpwm", "vtx", "vled"],
    },
    DemoMetadata {
        id: "rv32-riscv-pwm",
        name: "RISC-V RV32IMAC ADC→PWM",
        subtitle: "Live 16 MHz RV32IMAC · 12-bit ADC, 62.5 kHz PWM, 8N1 UART & LED",
        default_analysis: "tran",
        default_stop_s: 450.0e-6,
        default_probes: &["vadc", "vpwm", "vtx", "vled"],
    },
];

/// Return the authentic KiCad 9 S-expression schematic text for a built-in demo ID.
#[must_use]
pub fn demo_schematic_source(id: &str) -> Option<&'static str> {
    match id {
        "rc-mosfet" => Some(DEMO_RC_MOSFET_SCH),
        "buck-12v-5v" => Some(DEMO_BUCK_SCH),
        "rlc-bode" => Some(DEMO_RLC_BODE_SCH),
        "avr-adc-pwm" => Some(DEMO_AVR_ADC_PWM_SCH),
        "stm32f0-arm-pwm" => Some(DEMO_STM32F0_ARM_PWM_SCH),
        "rv32-riscv-pwm" => Some(DEMO_RV32_RISCV_PWM_SCH),
        _ => None,
    }
}

const DEMO_RC_MOSFET_SCH: &str = concat!(
    "(kicad_sch (version 20231120) (generator \"eeschema\")\n",
    r##"  (lib_symbols
    (symbol "Device:R"
      (symbol "R_0_1"
        (rectangle (start -1.016 -2.54) (end 1.016 2.54) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "R_1_1"
        (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
        (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))))
    (symbol "Device:C"
      (symbol "C_0_1"
        (polyline (pts (xy -2.032 -0.762) (xy 2.032 -0.762)) (stroke (width 0.508) (type default)) (fill (type none)))
        (polyline (pts (xy -2.032 0.762) (xy 2.032 0.762)) (stroke (width 0.508) (type default)) (fill (type none))))
      (symbol "C_1_1"
        (pin passive line (at 0 3.81 270) (length 3.048) (name "~") (number "1"))
        (pin passive line (at 0 -3.81 90) (length 3.048) (name "~") (number "2"))))
    (symbol "Simulation_SPICE:VDC"
      (symbol "VDC_0_1"
        (circle (center 0 0) (radius 2.54) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "VDC_1_1"
        (pin passive line (at 0 5.08 270) (length 2.54) (name "+") (number "1"))
        (pin passive line (at 0 -5.08 90) (length 2.54) (name "-") (number "2"))))
    (symbol "Simulation_SPICE:VPULSE"
      (symbol "VPULSE_0_1"
        (circle (center 0 0) (radius 2.54) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -1.524 -0.762) (xy -0.762 -0.762) (xy -0.762 0.762) (xy 0.762 0.762) (xy 0.762 -0.762) (xy 1.524 -0.762)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "VPULSE_1_1"
        (pin passive line (at 0 5.08 270) (length 2.54) (name "+") (number "1"))
        (pin passive line (at 0 -5.08 90) (length 2.54) (name "-") (number "2"))))
    (symbol "Simulation_SPICE:NMOS"
      (symbol "NMOS_0_1"
        (circle (center 0 0) (radius 3.048) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -1.27 1.778) (xy -1.27 -1.778)) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -0.508 1.778) (xy -0.508 -1.778)) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -0.508 1.27) (xy 1.27 1.27)) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -0.508 -1.27) (xy 1.27 -1.27)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "NMOS_1_1"
        (pin passive line (at 1.27 5.08 270) (length 3.81) (name "D") (number "1"))
        (pin input line (at -5.08 0 0) (length 3.81) (name "G") (number "2"))
        (pin passive line (at 1.27 -5.08 90) (length 3.81) (name "S") (number "3"))))
    (symbol "Simulation_SPICE:0"
      (power)
      (symbol "0_0_1"
        (polyline (pts (xy 0 0) (xy 0 -1.27) (xy 1.27 -1.27) (xy 0 -2.54) (xy -1.27 -1.27) (xy 0 -1.27)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "0_1_1"
        (pin power_in line (at 0 0 270) (length 0) (name "0") (number "1")))))
  (symbol (lib_id "Simulation_SPICE:VPULSE") (at 60.96 86.36 0) (uuid "a0000001")
    (property "Reference" "V1" (at 54 84 0))
    (property "Value" "PULSE(0 5 100u 10u 10u 400u 1m)" (at 54 89 0))
    (property "Sim.Type" "PULSE" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 78.74 76.2 90) (uuid "a0000002")
    (property "Reference" "R1" (at 78.74 72 0))
    (property "Value" "1k" (at 78.74 80 0))
    (property "Tolerance" "1%" (at 0 0 0))
    (property "Power_Rating" "0.25W" (at 0 0 0)))
  (symbol (lib_id "Device:C") (at 93.98 86.36 0) (uuid "a0000003")
    (property "Reference" "C1" (at 97 84 0))
    (property "Value" "100n" (at 97 88 0))
    (property "Tolerance" "10%" (at 0 0 0))
    (property "Sim.Params" "ESR=25m Vmax=25V" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:NMOS") (at 114.3 76.2 0) (uuid "a0000004")
    (property "Reference" "M1" (at 120 75 0))
    (property "Value" "2N7002" (at 120 78 0))
    (property "Sim.Name" "2N7002" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 115.57 60.96 0) (uuid "a0000005")
    (property "Reference" "R2" (at 119 59 0))
    (property "Value" "470" (at 119 63 0))
    (property "Tolerance" "1%" (at 0 0 0))
    (property "Power_Rating" "0.5W" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:VDC") (at 137.16 76.2 0) (uuid "a0000006")
    (property "Reference" "V2" (at 141 74 0))
    (property "Value" "12V" (at 141 78 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 60.96 96.52 0) (uuid "a0000007")
    (property "Reference" "#GND1" (at 60.96 99 0)) (property "Value" "0" (at 60.96 99 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 93.98 96.52 0) (uuid "a0000008")
    (property "Reference" "#GND2" (at 93.98 99 0)) (property "Value" "0" (at 93.98 99 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 115.57 96.52 0) (uuid "a0000009")
    (property "Reference" "#GND3" (at 115.57 99 0)) (property "Value" "0" (at 115.57 99 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 137.16 96.52 0) (uuid "a0000010")
    (property "Reference" "#GND4" (at 137.16 99 0)) (property "Value" "0" (at 137.16 99 0)))
  (wire (pts (xy 60.96 81.28) (xy 60.96 76.2) (xy 74.93 76.2)))
  (wire (pts (xy 82.55 76.2) (xy 93.98 76.2) (xy 109.22 76.2)))
  (wire (pts (xy 93.98 76.2) (xy 93.98 82.55)))
  (wire (pts (xy 93.98 90.17) (xy 93.98 96.52)))
  (wire (pts (xy 60.96 91.44) (xy 60.96 96.52)))
  (wire (pts (xy 115.57 81.28) (xy 115.57 96.52)))
  (wire (pts (xy 115.57 71.12) (xy 115.57 64.77)))
  (wire (pts (xy 115.57 57.15) (xy 115.57 53.34) (xy 137.16 53.34) (xy 137.16 71.12)))
  (wire (pts (xy 137.16 81.28) (xy 137.16 96.52)))
  (junction (at 93.98 76.2))
  (label "vin" (at 66.04 76.2 0))
  (label "vgate" (at 99.06 76.2 0))
  (label "vout" (at 115.57 68.58 0))
  (label "vdd" (at 127.0 53.34 0))
)
"##
);

const DEMO_BUCK_SCH: &str = concat!(
    "(kicad_sch (version 20231120) (generator \"eeschema\")\n",
    r##"  (lib_symbols
    (symbol "Device:R"
      (symbol "R_0_1" (rectangle (start -1.016 -2.54) (end 1.016 2.54) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "R_1_1" (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1")) (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))))
    (symbol "Device:C"
      (symbol "C_0_1" (polyline (pts (xy -2.032 -0.762) (xy 2.032 -0.762)) (stroke (width 0.508) (type default)) (fill (type none))) (polyline (pts (xy -2.032 0.762) (xy 2.032 0.762)) (stroke (width 0.508) (type default)) (fill (type none))))
      (symbol "C_1_1" (pin passive line (at 0 3.81 270) (length 3.048) (name "~") (number "1")) (pin passive line (at 0 -3.81 90) (length 3.048) (name "~") (number "2"))))
    (symbol "Device:L"
      (symbol "L_0_1"
        (arc (start 0 2.54) (mid 0.6323 1.905) (end 0 1.27) (stroke (width 0.254) (type default)))
        (arc (start 0 1.27) (mid 0.6323 0.635) (end 0 0) (stroke (width 0.254) (type default)))
        (arc (start 0 0) (mid 0.6323 -0.635) (end 0 -1.27) (stroke (width 0.254) (type default)))
        (arc (start 0 -1.27) (mid 0.6323 -1.905) (end 0 -2.54) (stroke (width 0.254) (type default))))
      (symbol "L_1_1" (pin passive line (at 0 3.81 270) (length 1.27) (name "1") (number "1")) (pin passive line (at 0 -3.81 90) (length 1.27) (name "2") (number "2"))))
    (symbol "Device:D_Schottky"
      (symbol "D_0_1" (polyline (pts (xy -1.27 1.27) (xy -1.27 -1.27) (xy 1.27 0) (xy -1.27 1.27)) (stroke (width 0.254) (type default)) (fill (type none))) (polyline (pts (xy 1.27 1.27) (xy 1.27 -1.27)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "D_1_1" (pin passive line (at -3.81 0 0) (length 2.54) (name "A") (number "1")) (pin passive line (at 3.81 0 180) (length 2.54) (name "K") (number "2"))))
    (symbol "Simulation_SPICE:VPULSE"
      (symbol "VPULSE_0_1" (circle (center 0 0) (radius 2.54) (stroke (width 0.254) (type default)) (fill (type none))) (polyline (pts (xy -1.524 -0.762) (xy -0.762 -0.762) (xy -0.762 0.762) (xy 0.762 0.762) (xy 0.762 -0.762) (xy 1.524 -0.762)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "VPULSE_1_1" (pin passive line (at 0 5.08 270) (length 2.54) (name "+") (number "1")) (pin passive line (at 0 -5.08 90) (length 2.54) (name "-") (number "2"))))
    (symbol "Simulation_SPICE:0"
      (power)
      (symbol "0_0_1" (polyline (pts (xy 0 0) (xy 0 -1.27) (xy 1.27 -1.27) (xy 0 -2.54) (xy -1.27 -1.27) (xy 0 -1.27)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "0_1_1" (pin power_in line (at 0 0 270) (length 0) (name "0") (number "1")))))
  (symbol (lib_id "Simulation_SPICE:VPULSE") (at 60.96 86.36 0) (uuid "b0000001")
    (property "Reference" "VSW" (at 53 84 0))
    (property "Value" "PULSE(0 12 0 50n 50n 4.2u 10u)" (at 53 89 0)))
  (symbol (lib_id "Device:D_Schottky") (at 76.2 86.36 90) (uuid "b0000002")
    (property "Reference" "D1" (at 80 86 0))
    (property "Value" "1N5819" (at 80 89 0))
    (property "Sim.Name" "1N5819" (at 0 0 0)))
  (symbol (lib_id "Device:L") (at 93.98 76.2 90) (uuid "b0000003")
    (property "Reference" "L1" (at 93.98 72 0))
    (property "Value" "47u" (at 93.98 80 0))
    (property "Tolerance" "10%" (at 0 0 0))
    (property "Sim.Params" "DCR=80m" (at 0 0 0)))
  (symbol (lib_id "Device:C") (at 111.76 86.36 0) (uuid "b0000004")
    (property "Reference" "C1" (at 115 84 0))
    (property "Value" "47u" (at 115 88 0))
    (property "Tolerance" "10%" (at 0 0 0))
    (property "Sim.Params" "ESR=35m Vmax=16V" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 129.54 86.36 0) (uuid "b0000005")
    (property "Reference" "RLOAD" (at 133 84 0))
    (property "Value" "10" (at 133 88 0))
    (property "Tolerance" "1%" (at 0 0 0))
    (property "Power_Rating" "10W" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 60.96 96.52 0) (uuid "b0000006") (property "Reference" "#GND1" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 76.2 96.52 0) (uuid "b0000007") (property "Reference" "#GND2" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 111.76 96.52 0) (uuid "b0000008") (property "Reference" "#GND3" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 129.54 96.52 0) (uuid "b0000009") (property "Reference" "#GND4" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (wire (pts (xy 60.96 81.28) (xy 60.96 76.2) (xy 76.2 76.2) (xy 90.17 76.2)))
  (wire (pts (xy 76.2 76.2) (xy 76.2 82.55)))
  (wire (pts (xy 76.2 90.17) (xy 76.2 96.52)))
  (wire (pts (xy 60.96 91.44) (xy 60.96 96.52)))
  (wire (pts (xy 97.79 76.2) (xy 111.76 76.2) (xy 129.54 76.2) (xy 129.54 82.55)))
  (wire (pts (xy 111.76 76.2) (xy 111.76 82.55)))
  (wire (pts (xy 111.76 90.17) (xy 111.76 96.52)))
  (wire (pts (xy 129.54 90.17) (xy 129.54 96.52)))
  (junction (at 76.2 76.2))
  (junction (at 111.76 76.2))
  (label "vsw" (at 82.55 76.2 0))
  (label "vout" (at 119.38 76.2 0))
)
"##
);

const DEMO_RLC_BODE_SCH: &str = concat!(
    "(kicad_sch (version 20231120) (generator \"eeschema\")\n",
    r##"  (lib_symbols
    (symbol "Device:R"
      (symbol "R_0_1" (rectangle (start -1.016 -2.54) (end 1.016 2.54) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "R_1_1" (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1")) (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))))
    (symbol "Device:C"
      (symbol "C_0_1" (polyline (pts (xy -2.032 -0.762) (xy 2.032 -0.762)) (stroke (width 0.508) (type default)) (fill (type none))) (polyline (pts (xy -2.032 0.762) (xy 2.032 0.762)) (stroke (width 0.508) (type default)) (fill (type none))))
      (symbol "C_1_1" (pin passive line (at 0 3.81 270) (length 3.048) (name "~") (number "1")) (pin passive line (at 0 -3.81 90) (length 3.048) (name "~") (number "2"))))
    (symbol "Device:L"
      (symbol "L_0_1"
        (arc (start 0 2.54) (mid 0.6323 1.905) (end 0 1.27) (stroke (width 0.254) (type default)))
        (arc (start 0 1.27) (mid 0.6323 0.635) (end 0 0) (stroke (width 0.254) (type default)))
        (arc (start 0 0) (mid 0.6323 -0.635) (end 0 -1.27) (stroke (width 0.254) (type default)))
        (arc (start 0 -1.27) (mid 0.6323 -1.905) (end 0 -2.54) (stroke (width 0.254) (type default))))
      (symbol "L_1_1" (pin passive line (at 0 3.81 270) (length 1.27) (name "1") (number "1")) (pin passive line (at 0 -3.81 90) (length 1.27) (name "2") (number "2"))))
    (symbol "Simulation_SPICE:VDC"
      (symbol "VDC_0_1" (circle (center 0 0) (radius 2.54) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "VDC_1_1" (pin passive line (at 0 5.08 270) (length 2.54) (name "+") (number "1")) (pin passive line (at 0 -5.08 90) (length 2.54) (name "-") (number "2"))))
    (symbol "Simulation_SPICE:0"
      (power)
      (symbol "0_0_1" (polyline (pts (xy 0 0) (xy 0 -1.27) (xy 1.27 -1.27) (xy 0 -2.54) (xy -1.27 -1.27) (xy 0 -1.27)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "0_1_1" (pin power_in line (at 0 0 270) (length 0) (name "0") (number "1")))))
  (symbol (lib_id "Simulation_SPICE:VDC") (at 60.96 86.36 0) (uuid "c0000001")
    (property "Reference" "VIN" (at 54 84 0))
    (property "Value" "dc 0 ac 1" (at 54 89 0)))
  (symbol (lib_id "Device:R") (at 78.74 76.2 90) (uuid "c0000002")
    (property "Reference" "R1" (at 78.74 72 0))
    (property "Value" "100" (at 78.74 80 0))
    (property "Tolerance" "1%" (at 0 0 0))
    (property "Power_Rating" "0.25W" (at 0 0 0)))
  (symbol (lib_id "Device:L") (at 99.06 76.2 90) (uuid "c0000003")
    (property "Reference" "L1" (at 99.06 72 0))
    (property "Value" "10m" (at 99.06 80 0))
    (property "Tolerance" "5%" (at 0 0 0)))
  (symbol (lib_id "Device:C") (at 116.84 86.36 0) (uuid "c0000004")
    (property "Reference" "C1" (at 120 84 0))
    (property "Value" "220n" (at 120 88 0))
    (property "Tolerance" "5%" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 134.62 86.36 0) (uuid "c0000005")
    (property "Reference" "R2" (at 138 84 0))
    (property "Value" "1k" (at 138 88 0))
    (property "Tolerance" "1%" (at 0 0 0))
    (property "Power_Rating" "0.25W" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 60.96 96.52 0) (uuid "c0000006") (property "Reference" "#GND1" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 116.84 96.52 0) (uuid "c0000007") (property "Reference" "#GND2" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 134.62 96.52 0) (uuid "c0000008") (property "Reference" "#GND3" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (wire (pts (xy 60.96 81.28) (xy 60.96 76.2) (xy 74.93 76.2)))
  (wire (pts (xy 82.55 76.2) (xy 95.25 76.2)))
  (wire (pts (xy 102.87 76.2) (xy 116.84 76.2) (xy 134.62 76.2) (xy 134.62 82.55)))
  (wire (pts (xy 116.84 76.2) (xy 116.84 82.55)))
  (wire (pts (xy 60.96 91.44) (xy 60.96 96.52)))
  (wire (pts (xy 116.84 90.17) (xy 116.84 96.52)))
  (wire (pts (xy 134.62 90.17) (xy 134.62 96.52)))
  (junction (at 116.84 76.2))
  (label "vmid" (at 88.9 76.2 0))
  (label "vout" (at 124.46 76.2 0))
)
"##
);

const DEMO_AVR_ADC_PWM_SCH: &str = concat!(
    "(kicad_sch (version 20231120) (generator \"eeschema\")\n",
    r##"  (lib_symbols
    (symbol "MCU_Microchip_ATmega:ATmega328P-P"
      (symbol "ATmega328P_0_1"
        (rectangle (start -7.62 -7.62) (end 7.62 7.62) (stroke (width 0.3048) (type default)) (fill (type background)))
        (arc (start -1.27 7.62) (mid 0 6.35) (end 1.27 7.62) (stroke (width 0.254) (type default))))
      (symbol "ATmega328P_1_1"
        (pin power_in line (at -10.16 5.08 0) (length 2.54) (name "VCC") (number "7"))
        (pin power_in line (at -10.16 -5.08 0) (length 2.54) (name "GND") (number "8"))
        (pin bidirectional line (at -10.16 0 0) (length 2.54) (name "PC0/ADC0") (number "23"))
        (pin bidirectional line (at 10.16 5.08 180) (length 2.54) (name "PD6/OC0A") (number "12"))
        (pin bidirectional line (at 10.16 0 180) (length 2.54) (name "PD1/TXD") (number "3"))
        (pin bidirectional line (at 10.16 -5.08 180) (length 2.54) (name "PB5/SCK") (number "19"))))
    (symbol "Device:R_Potentiometer"
      (symbol "POT_0_1"
        (rectangle (start -1.016 -2.54) (end 1.016 2.54) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy 2.54 0) (xy 1.143 0) (xy 1.905 0.635) (xy 1.905 -0.635) (xy 1.143 0)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "POT_1_1"
        (pin passive line (at 0 3.81 270) (length 1.27) (name "1") (number "1"))
        (pin passive line (at 3.81 0 180) (length 1.27) (name "2") (number "2"))
        (pin passive line (at 0 -3.81 90) (length 1.27) (name "3") (number "3"))))
    (symbol "Switch:SW_Push"
      (symbol "SW_0_1"
        (circle (center 0 1.27) (radius 0.45) (stroke (width 0.254) (type default)) (fill (type none)))
        (circle (center 0 -1.27) (radius 0.45) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -1.524 1.27) (xy -1.524 -1.27)) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -2.54 0) (xy -1.524 0)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "SW_1_1"
        (pin passive line (at 0 2.54 270) (length 0.8) (name "1") (number "1"))
        (pin passive line (at 0 -2.54 90) (length 0.8) (name "2") (number "2"))))
    (symbol "Device:Crystal"
      (symbol "Y_0_1"
        (rectangle (start -0.762 -1.778) (end 0.762 1.778) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -1.524 -1.524) (xy -1.524 1.524)) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy 1.524 -1.524) (xy 1.524 1.524)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "Y_1_1"
        (pin passive line (at -2.54 0 0) (length 1.016) (name "1") (number "1"))
        (pin passive line (at 2.54 0 180) (length 1.016) (name "2") (number "2"))))
    (symbol "Device:LED"
      (symbol "LED_0_1"
        (polyline (pts (xy -1.27 1.27) (xy 1.27 1.27) (xy 0 -1.27) (xy -1.27 1.27)) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -1.27 -1.27) (xy 1.27 -1.27)) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy 1.778 0.254) (xy 2.794 -0.762)) (stroke (width 0.2032) (type default)) (fill (type none)))
        (polyline (pts (xy 1.778 -0.762) (xy 2.794 -1.778)) (stroke (width 0.2032) (type default)) (fill (type none))))
      (symbol "LED_1_1"
        (pin passive line (at 0 -3.81 90) (length 2.54) (name "K") (number "1"))
        (pin passive line (at 0 3.81 270) (length 2.54) (name "A") (number "2"))))
    (symbol "Device:R"
      (symbol "R_0_1"
        (rectangle (start -1.016 -2.54) (end 1.016 2.54) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "R_1_1"
        (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1"))
        (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))))
    (symbol "Device:C"
      (symbol "C_0_1"
        (polyline (pts (xy -2.032 -0.762) (xy 2.032 -0.762)) (stroke (width 0.508) (type default)) (fill (type none)))
        (polyline (pts (xy -2.032 0.762) (xy 2.032 0.762)) (stroke (width 0.508) (type default)) (fill (type none))))
      (symbol "C_1_1"
        (pin passive line (at 0 3.81 270) (length 3.048) (name "~") (number "1"))
        (pin passive line (at 0 -3.81 90) (length 3.048) (name "~") (number "2"))))
    (symbol "Simulation_SPICE:VDC"
      (symbol "VDC_0_1"
        (circle (center 0 0) (radius 2.54) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "VDC_1_1"
        (pin passive line (at 0 5.08 270) (length 2.54) (name "+") (number "1"))
        (pin passive line (at 0 -5.08 90) (length 2.54) (name "-") (number "2"))))
    (symbol "Simulation_SPICE:0"
      (power)
      (symbol "0_0_1"
        (polyline (pts (xy 0 0) (xy 0 -1.27) (xy 1.27 -1.27) (xy 0 -2.54) (xy -1.27 -1.27) (xy 0 -1.27)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "0_1_1"
        (pin power_in line (at 0 0 270) (length 0) (name "0") (number "1")))))
  (symbol (lib_id "Simulation_SPICE:VDC") (at 50.8 86.36 0) (uuid "d0000001")
    (property "Reference" "V1" (at 43 84 0))
    (property "Value" "5V" (at 43 89 0)))
  (symbol (lib_id "Device:R_Potentiometer") (at 68.58 86.36 0) (uuid "d0000002")
    (property "Reference" "RV1" (at 62 84 0))
    (property "Value" "10k" (at 62 88 0))
    (property "Sim.Wiper" "75%" (at 0 0 0)))
  (symbol (lib_id "Switch:SW_Push") (at 81.28 92.71 0) (uuid "d0000003")
    (property "Reference" "SW1" (at 74 92 0))
    (property "Value" "OPEN" (at 74 95 0)))
  (symbol (lib_id "Device:Crystal") (at 101.6 72.39 0) (uuid "d0000013")
    (property "Reference" "Y1" (at 101.6 67 0))
    (property "Value" "16MHz" (at 101.6 76 0)))
  (symbol (lib_id "MCU_Microchip_ATmega:ATmega328P-P") (at 101.6 86.36 0) (uuid "d0000004")
    (property "Reference" "U1" (at 101.6 78.74 0))
    (property "Value" "ATmega328P" (at 101.6 96.52 0))
    (property "Sim.Firmware" "probio:example" (at 101.6 99.06 0)))
  (symbol (lib_id "Device:R") (at 121.92 81.28 90) (uuid "d0000005")
    (property "Reference" "R3" (at 121.92 77 0))
    (property "Value" "10k" (at 121.92 85 0))
    (property "Tolerance" "1%" (at 0 0 0))
    (property "Power_Rating" "0.25W" (at 0 0 0)))
  (symbol (lib_id "Device:C") (at 134.62 86.36 0) (uuid "d0000006")
    (property "Reference" "C1" (at 139 85 0))
    (property "Value" "10n" (at 139 89 0))
    (property "Tolerance" "5%" (at 0 0 0)))
  (symbol (lib_id "Device:R") (at 124.46 91.44 0) (uuid "d0000014")
    (property "Reference" "R5" (at 128 90 0))
    (property "Value" "100k" (at 128 93 0)))
  (symbol (lib_id "Device:R") (at 121.92 104.14 90) (uuid "d0000007")
    (property "Reference" "R4" (at 121.92 100 0))
    (property "Value" "220" (at 121.92 108 0))
    (property "Tolerance" "1%" (at 0 0 0))
    (property "Power_Rating" "0.25W" (at 0 0 0)))
  (symbol (lib_id "Device:LED") (at 134.62 109.22 0) (uuid "d0000015")
    (property "Reference" "D1" (at 139 108 0))
    (property "Value" "LED_GREEN" (at 139 112 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 50.8 97.79 0) (uuid "d0000008") (property "Reference" "#GND1" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 68.58 97.79 0) (uuid "d0000009") (property "Reference" "#GND2" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 81.28 97.79 0) (uuid "d0000016") (property "Reference" "#GND7" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 91.44 97.79 0) (uuid "d0000010") (property "Reference" "#GND3" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 124.46 97.79 0) (uuid "d0000011") (property "Reference" "#GND4" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 134.62 95.25 0) (uuid "d0000012") (property "Reference" "#GND5" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 134.62 116.84 0) (uuid "d0000017") (property "Reference" "#GND6" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (wire (pts (xy 50.8 81.28) (xy 50.8 76.2) (xy 68.58 76.2) (xy 91.44 76.2) (xy 91.44 81.28)))
  (wire (pts (xy 68.58 76.2) (xy 68.58 82.55)))
  (wire (pts (xy 50.8 91.44) (xy 50.8 97.79)))
  (wire (pts (xy 68.58 90.17) (xy 68.58 97.79)))
  (wire (pts (xy 72.39 86.36) (xy 81.28 86.36) (xy 91.44 86.36)))
  (wire (pts (xy 81.28 86.36) (xy 81.28 90.17)))
  (wire (pts (xy 81.28 95.25) (xy 81.28 97.79)))
  (wire (pts (xy 91.44 91.44) (xy 91.44 97.79)))
  (wire (pts (xy 111.76 81.28) (xy 118.11 81.28)))
  (wire (pts (xy 125.73 81.28) (xy 134.62 81.28) (xy 134.62 82.55)))
  (wire (pts (xy 134.62 90.17) (xy 134.62 95.25)))
  (wire (pts (xy 111.76 86.36) (xy 124.46 86.36) (xy 124.46 87.63)))
  (wire (pts (xy 124.46 95.25) (xy 124.46 97.79)))
  (wire (pts (xy 111.76 91.44) (xy 114.3 91.44) (xy 114.3 104.14) (xy 118.11 104.14)))
  (wire (pts (xy 125.73 104.14) (xy 134.62 104.14) (xy 134.62 105.41)))
  (wire (pts (xy 134.62 113.03) (xy 134.62 116.84)))
  (junction (at 68.58 76.2))
  (junction (at 81.28 86.36))
  (label "vcc" (at 58.42 76.2 0))
  (label "vadc" (at 76.2 86.36 0))
  (label "vpwm" (at 114.3 81.28 0))
  (label "vfilt" (at 129.54 81.28 0))
  (label "vtx" (at 116.84 86.36 0))
  (label "vled" (at 114.3 99.06 0))
)
"##
);

const DEMO_STM32F0_ARM_PWM_SCH: &str = concat!(
    "(kicad_sch (version 20231120) (generator \"eeschema\")\n",
    r##"  (lib_symbols
    (symbol "MCU_ST_STM32F0:STM32F030F4Px"
      (symbol "STM32F0_0_1"
        (rectangle (start -7.62 -7.62) (end 7.62 7.62) (stroke (width 0.3048) (type default)) (fill (type background)))
        (arc (start -1.27 7.62) (mid 0 6.35) (end 1.27 7.62) (stroke (width 0.254) (type default))))
      (symbol "STM32F0_1_1"
        (pin power_in line (at -10.16 5.08 0) (length 2.54) (name "VDD") (number "16"))
        (pin power_in line (at -10.16 -5.08 0) (length 2.54) (name "VSS") (number "15"))
        (pin bidirectional line (at -10.16 0 0) (length 2.54) (name "PA1/ADC1_IN1") (number "7"))
        (pin bidirectional line (at 10.16 5.08 180) (length 2.54) (name "PA6/TIM2_CH1") (number "12"))
        (pin bidirectional line (at 10.16 0 180) (length 2.54) (name "PA9/USART1_TX") (number "17"))
        (pin bidirectional line (at 10.16 -5.08 180) (length 2.54) (name "PA5/LED") (number "11"))))
    (symbol "Device:R_Potentiometer"
      (symbol "POT_0_1"
        (rectangle (start -1.016 -2.54) (end 1.016 2.54) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy 2.54 0) (xy 1.143 0) (xy 1.905 0.635) (xy 1.905 -0.635) (xy 1.143 0)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "POT_1_1"
        (pin passive line (at 0 3.81 270) (length 1.27) (name "1") (number "1"))
        (pin passive line (at 3.81 0 180) (length 1.27) (name "2") (number "2"))
        (pin passive line (at 0 -3.81 90) (length 1.27) (name "3") (number "3"))))
    (symbol "Switch:SW_Push"
      (symbol "SW_0_1"
        (circle (center 0 1.27) (radius 0.45) (stroke (width 0.254) (type default)) (fill (type none)))
        (circle (center 0 -1.27) (radius 0.45) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -1.524 1.27) (xy -1.524 -1.27)) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -2.54 0) (xy -1.524 0)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "SW_1_1"
        (pin passive line (at 0 2.54 270) (length 0.8) (name "1") (number "1"))
        (pin passive line (at 0 -2.54 90) (length 0.8) (name "2") (number "2"))))
    (symbol "Device:LED"
      (symbol "LED_0_1"
        (polyline (pts (xy -1.27 1.27) (xy 1.27 1.27) (xy 0 -1.27) (xy -1.27 1.27)) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -1.27 -1.27) (xy 1.27 -1.27)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "LED_1_1"
        (pin passive line (at 0 -3.81 90) (length 2.54) (name "K") (number "1"))
        (pin passive line (at 0 3.81 270) (length 2.54) (name "A") (number "2"))))
    (symbol "Device:R"
      (symbol "R_0_1" (rectangle (start -1.016 -2.54) (end 1.016 2.54) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "R_1_1" (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1")) (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))))
    (symbol "Device:C"
      (symbol "C_0_1" (polyline (pts (xy -2.032 -0.762) (xy 2.032 -0.762)) (stroke (width 0.508) (type default)) (fill (type none))) (polyline (pts (xy -2.032 0.762) (xy 2.032 0.762)) (stroke (width 0.508) (type default)) (fill (type none))))
      (symbol "C_1_1" (pin passive line (at 0 3.81 270) (length 3.048) (name "~") (number "1")) (pin passive line (at 0 -3.81 90) (length 3.048) (name "~") (number "2"))))
    (symbol "Simulation_SPICE:VDC"
      (symbol "VDC_0_1" (circle (center 0 0) (radius 2.54) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "VDC_1_1" (pin passive line (at 0 5.08 270) (length 2.54) (name "+") (number "1")) (pin passive line (at 0 -5.08 90) (length 2.54) (name "-") (number "2"))))
    (symbol "Simulation_SPICE:0"
      (power)
      (symbol "0_0_1" (polyline (pts (xy 0 0) (xy 0 -1.27) (xy 1.27 -1.27) (xy 0 -2.54) (xy -1.27 -1.27) (xy 0 -1.27)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "0_1_1" (pin power_in line (at 0 0 270) (length 0) (name "0") (number "1")))))
  (symbol (lib_id "Simulation_SPICE:VDC") (at 50.8 86.36 0) (uuid "e0000001")
    (property "Reference" "V1" (at 43 84 0))
    (property "Value" "3.3V" (at 43 89 0)))
  (symbol (lib_id "Device:R_Potentiometer") (at 68.58 86.36 0) (uuid "e0000002")
    (property "Reference" "RV1" (at 62 84 0))
    (property "Value" "10k" (at 62 88 0))
    (property "Sim.Wiper" "75%" (at 0 0 0)))
  (symbol (lib_id "Switch:SW_Push") (at 81.28 92.71 0) (uuid "e0000003")
    (property "Reference" "SW1" (at 74 92 0))
    (property "Value" "OPEN" (at 74 95 0)))
  (symbol (lib_id "MCU_ST_STM32F0:STM32F030F4Px") (at 101.6 86.36 0) (uuid "e0000004")
    (property "Reference" "U1" (at 101.6 78.74 0))
    (property "Value" "STM32F030F4" (at 101.6 96.52 0))
    (property "Sim.Firmware" "probio:example" (at 101.6 99.06 0)))
  (symbol (lib_id "Device:R") (at 121.92 81.28 90) (uuid "e0000005")
    (property "Reference" "R3" (at 121.92 77 0))
    (property "Value" "4.7k" (at 121.92 85 0))
    (property "Tolerance" "1%" (at 0 0 0)))
  (symbol (lib_id "Device:C") (at 134.62 86.36 0) (uuid "e0000006")
    (property "Reference" "C1" (at 139 85 0))
    (property "Value" "4.7n" (at 139 89 0)))
  (symbol (lib_id "Device:R") (at 124.46 91.44 0) (uuid "e0000014")
    (property "Reference" "R5" (at 128 90 0))
    (property "Value" "100k" (at 128 93 0)))
  (symbol (lib_id "Device:R") (at 121.92 104.14 90) (uuid "e0000007")
    (property "Reference" "R4" (at 121.92 100 0))
    (property "Value" "180" (at 121.92 108 0)))
  (symbol (lib_id "Device:LED") (at 134.62 109.22 0) (uuid "e0000015")
    (property "Reference" "D1" (at 139 108 0))
    (property "Value" "LED_GREEN" (at 139 112 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 50.8 97.79 0) (uuid "e0000008") (property "Reference" "#GND1" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 68.58 97.79 0) (uuid "e0000009") (property "Reference" "#GND2" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 81.28 97.79 0) (uuid "e0000016") (property "Reference" "#GND7" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 91.44 97.79 0) (uuid "e0000010") (property "Reference" "#GND3" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 124.46 97.79 0) (uuid "e0000011") (property "Reference" "#GND4" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 134.62 95.25 0) (uuid "e0000012") (property "Reference" "#GND5" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 134.62 116.84 0) (uuid "e0000017") (property "Reference" "#GND6" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (wire (pts (xy 50.8 81.28) (xy 50.8 76.2) (xy 68.58 76.2) (xy 91.44 76.2) (xy 91.44 81.28)))
  (wire (pts (xy 68.58 76.2) (xy 68.58 82.55)))
  (wire (pts (xy 50.8 91.44) (xy 50.8 97.79)))
  (wire (pts (xy 68.58 90.17) (xy 68.58 97.79)))
  (wire (pts (xy 72.39 86.36) (xy 81.28 86.36) (xy 91.44 86.36)))
  (wire (pts (xy 81.28 86.36) (xy 81.28 90.17)))
  (wire (pts (xy 81.28 95.25) (xy 81.28 97.79)))
  (wire (pts (xy 91.44 91.44) (xy 91.44 97.79)))
  (wire (pts (xy 111.76 81.28) (xy 118.11 81.28)))
  (wire (pts (xy 125.73 81.28) (xy 134.62 81.28) (xy 134.62 82.55)))
  (wire (pts (xy 134.62 90.17) (xy 134.62 95.25)))
  (wire (pts (xy 111.76 86.36) (xy 124.46 86.36) (xy 124.46 87.63)))
  (wire (pts (xy 124.46 95.25) (xy 124.46 97.79)))
  (wire (pts (xy 111.76 91.44) (xy 114.3 91.44) (xy 114.3 104.14) (xy 118.11 104.14)))
  (wire (pts (xy 125.73 104.14) (xy 134.62 104.14) (xy 134.62 105.41)))
  (wire (pts (xy 134.62 113.03) (xy 134.62 116.84)))
  (junction (at 68.58 76.2))
  (junction (at 81.28 86.36))
  (label "vdd" (at 58.42 76.2 0))
  (label "vadc" (at 76.2 86.36 0))
  (label "vpwm" (at 114.3 81.28 0))
  (label "vfilt" (at 129.54 81.28 0))
  (label "vtx" (at 116.84 86.36 0))
  (label "vled" (at 114.3 99.06 0))
)
"##
);

const DEMO_RV32_RISCV_PWM_SCH: &str = concat!(
    "(kicad_sch (version 20231120) (generator \"eeschema\")\n",
    r##"  (lib_symbols
    (symbol "MCU_RISCV:RV32IMAC-QFN32"
      (symbol "RV32_0_1"
        (rectangle (start -7.62 -7.62) (end 7.62 7.62) (stroke (width 0.3048) (type default)) (fill (type background)))
        (arc (start -1.27 7.62) (mid 0 6.35) (end 1.27 7.62) (stroke (width 0.254) (type default))))
      (symbol "RV32_1_1"
        (pin power_in line (at -10.16 5.08 0) (length 2.54) (name "VDD") (number "1"))
        (pin power_in line (at -10.16 -5.08 0) (length 2.54) (name "GND") (number "2"))
        (pin bidirectional line (at -10.16 0 0) (length 2.54) (name "GPIO1/ADC1") (number "3"))
        (pin bidirectional line (at 10.16 5.08 180) (length 2.54) (name "GPIO6/PWM0") (number "6"))
        (pin bidirectional line (at 10.16 0 180) (length 2.54) (name "GPIO9/UART_TX") (number "9"))
        (pin bidirectional line (at 10.16 -5.08 180) (length 2.54) (name "GPIO5/LED") (number "5"))))
    (symbol "Device:R_Potentiometer"
      (symbol "POT_0_1"
        (rectangle (start -1.016 -2.54) (end 1.016 2.54) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy 2.54 0) (xy 1.143 0) (xy 1.905 0.635) (xy 1.905 -0.635) (xy 1.143 0)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "POT_1_1"
        (pin passive line (at 0 3.81 270) (length 1.27) (name "1") (number "1"))
        (pin passive line (at 3.81 0 180) (length 1.27) (name "2") (number "2"))
        (pin passive line (at 0 -3.81 90) (length 1.27) (name "3") (number "3"))))
    (symbol "Switch:SW_Push"
      (symbol "SW_0_1"
        (circle (center 0 1.27) (radius 0.45) (stroke (width 0.254) (type default)) (fill (type none)))
        (circle (center 0 -1.27) (radius 0.45) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -1.524 1.27) (xy -1.524 -1.27)) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -2.54 0) (xy -1.524 0)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "SW_1_1"
        (pin passive line (at 0 2.54 270) (length 0.8) (name "1") (number "1"))
        (pin passive line (at 0 -2.54 90) (length 0.8) (name "2") (number "2"))))
    (symbol "Device:LED"
      (symbol "LED_0_1"
        (polyline (pts (xy -1.27 1.27) (xy 1.27 1.27) (xy 0 -1.27) (xy -1.27 1.27)) (stroke (width 0.254) (type default)) (fill (type none)))
        (polyline (pts (xy -1.27 -1.27) (xy 1.27 -1.27)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "LED_1_1"
        (pin passive line (at 0 -3.81 90) (length 2.54) (name "K") (number "1"))
        (pin passive line (at 0 3.81 270) (length 2.54) (name "A") (number "2"))))
    (symbol "Device:R"
      (symbol "R_0_1" (rectangle (start -1.016 -2.54) (end 1.016 2.54) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "R_1_1" (pin passive line (at 0 3.81 270) (length 1.27) (name "~") (number "1")) (pin passive line (at 0 -3.81 90) (length 1.27) (name "~") (number "2"))))
    (symbol "Device:C"
      (symbol "C_0_1" (polyline (pts (xy -2.032 -0.762) (xy 2.032 -0.762)) (stroke (width 0.508) (type default)) (fill (type none))) (polyline (pts (xy -2.032 0.762) (xy 2.032 0.762)) (stroke (width 0.508) (type default)) (fill (type none))))
      (symbol "C_1_1" (pin passive line (at 0 3.81 270) (length 3.048) (name "~") (number "1")) (pin passive line (at 0 -3.81 90) (length 3.048) (name "~") (number "2"))))
    (symbol "Simulation_SPICE:VDC"
      (symbol "VDC_0_1" (circle (center 0 0) (radius 2.54) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "VDC_1_1" (pin passive line (at 0 5.08 270) (length 2.54) (name "+") (number "1")) (pin passive line (at 0 -5.08 90) (length 2.54) (name "-") (number "2"))))
    (symbol "Simulation_SPICE:0"
      (power)
      (symbol "0_0_1" (polyline (pts (xy 0 0) (xy 0 -1.27) (xy 1.27 -1.27) (xy 0 -2.54) (xy -1.27 -1.27) (xy 0 -1.27)) (stroke (width 0.254) (type default)) (fill (type none))))
      (symbol "0_1_1" (pin power_in line (at 0 0 270) (length 0) (name "0") (number "1")))))
  (symbol (lib_id "Simulation_SPICE:VDC") (at 50.8 86.36 0) (uuid "f0000001")
    (property "Reference" "V1" (at 43 84 0))
    (property "Value" "3.3V" (at 43 89 0)))
  (symbol (lib_id "Device:R_Potentiometer") (at 68.58 86.36 0) (uuid "f0000002")
    (property "Reference" "RV1" (at 62 84 0))
    (property "Value" "10k" (at 62 88 0))
    (property "Sim.Wiper" "75%" (at 0 0 0)))
  (symbol (lib_id "Switch:SW_Push") (at 81.28 92.71 0) (uuid "f0000003")
    (property "Reference" "SW1" (at 74 92 0))
    (property "Value" "OPEN" (at 74 95 0)))
  (symbol (lib_id "MCU_RISCV:RV32IMAC-QFN32") (at 101.6 86.36 0) (uuid "f0000004")
    (property "Reference" "U1" (at 101.6 78.74 0))
    (property "Value" "RV32IMAC" (at 101.6 96.52 0))
    (property "Sim.Firmware" "probio:example" (at 101.6 99.06 0)))
  (symbol (lib_id "Device:R") (at 121.92 81.28 90) (uuid "f0000005")
    (property "Reference" "R3" (at 121.92 77 0))
    (property "Value" "4.7k" (at 121.92 85 0))
    (property "Tolerance" "1%" (at 0 0 0)))
  (symbol (lib_id "Device:C") (at 134.62 86.36 0) (uuid "f0000006")
    (property "Reference" "C1" (at 139 85 0))
    (property "Value" "4.7n" (at 139 89 0)))
  (symbol (lib_id "Device:R") (at 124.46 91.44 0) (uuid "f0000014")
    (property "Reference" "R5" (at 128 90 0))
    (property "Value" "100k" (at 128 93 0)))
  (symbol (lib_id "Device:R") (at 121.92 104.14 90) (uuid "f0000007")
    (property "Reference" "R4" (at 121.92 100 0))
    (property "Value" "180" (at 121.92 108 0)))
  (symbol (lib_id "Device:LED") (at 134.62 109.22 0) (uuid "f0000015")
    (property "Reference" "D1" (at 139 108 0))
    (property "Value" "LED_GREEN" (at 139 112 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 50.8 97.79 0) (uuid "f0000008") (property "Reference" "#GND1" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 68.58 97.79 0) (uuid "f0000009") (property "Reference" "#GND2" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 81.28 97.79 0) (uuid "f0000016") (property "Reference" "#GND7" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 91.44 97.79 0) (uuid "f0000010") (property "Reference" "#GND3" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 124.46 97.79 0) (uuid "f0000011") (property "Reference" "#GND4" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 134.62 95.25 0) (uuid "f0000012") (property "Reference" "#GND5" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (symbol (lib_id "Simulation_SPICE:0") (at 134.62 116.84 0) (uuid "f0000017") (property "Reference" "#GND6" (at 0 0 0)) (property "Value" "0" (at 0 0 0)))
  (wire (pts (xy 50.8 81.28) (xy 50.8 76.2) (xy 68.58 76.2) (xy 91.44 76.2) (xy 91.44 81.28)))
  (wire (pts (xy 68.58 76.2) (xy 68.58 82.55)))
  (wire (pts (xy 50.8 91.44) (xy 50.8 97.79)))
  (wire (pts (xy 68.58 90.17) (xy 68.58 97.79)))
  (wire (pts (xy 72.39 86.36) (xy 81.28 86.36) (xy 91.44 86.36)))
  (wire (pts (xy 81.28 86.36) (xy 81.28 90.17)))
  (wire (pts (xy 81.28 95.25) (xy 81.28 97.79)))
  (wire (pts (xy 91.44 91.44) (xy 91.44 97.79)))
  (wire (pts (xy 111.76 81.28) (xy 118.11 81.28)))
  (wire (pts (xy 125.73 81.28) (xy 134.62 81.28) (xy 134.62 82.55)))
  (wire (pts (xy 134.62 90.17) (xy 134.62 95.25)))
  (wire (pts (xy 111.76 86.36) (xy 124.46 86.36) (xy 124.46 87.63)))
  (wire (pts (xy 124.46 95.25) (xy 124.46 97.79)))
  (wire (pts (xy 111.76 91.44) (xy 114.3 91.44) (xy 114.3 104.14) (xy 118.11 104.14)))
  (wire (pts (xy 125.73 104.14) (xy 134.62 104.14) (xy 134.62 105.41)))
  (wire (pts (xy 134.62 113.03) (xy 134.62 116.84)))
  (junction (at 68.58 76.2))
  (junction (at 81.28 86.36))
  (label "vdd" (at 58.42 76.2 0))
  (label "vadc" (at 76.2 86.36 0))
  (label "vpwm" (at 114.3 81.28 0))
  (label "vfilt" (at 129.54 81.28 0))
  (label "vtx" (at 116.84 86.36 0))
  (label "vled" (at 114.3 99.06 0))
)
"##
);

#[cfg(test)]
mod tests {
    use super::*;
    use probio_kicad::{audit_component_parameters, parse_kicad_sch_str, ParameterSeverity};
    use probio_sim::{build_spice_deck, suggest_tran_step, AnalysisConfig, DeckOptions};
    use std::path::Path;

    #[test]
    fn all_builtin_demos_parse_cleanly_and_avr_demo_wires_all_pins() {
        for demo in DEMOS {
            let src = demo_schematic_source(demo.id).expect("demo source");
            let doc = parse_kicad_sch_str(src, Path::new(demo.id)).expect("parse demo");
            let blocking = audit_component_parameters(&doc.components)
                .into_iter()
                .filter(|i| i.severity == ParameterSeverity::RequiredBeforeRun)
                .count();
            assert_eq!(
                blocking, 0,
                "demo `{}` must have 0 blocking issues",
                demo.id
            );

            let analysis = AnalysisConfig::Transient {
                step_s: suggest_tran_step(demo.default_stop_s, None),
                stop_s: demo.default_stop_s,
                start_s: 0.0,
                max_step_s: None,
                uic: false,
            };
            let gen = build_spice_deck(&doc, &analysis, &DeckOptions::default())
                .expect("demo spice deck");
            if demo.id == "avr-adc-pwm" {
                assert_eq!(gen.chips.mcus.len(), 1);
                let pins = &gen.chips.mcus[0].pin_nodes;
                assert_eq!(pins.get("VCC").map(String::as_str), Some("vcc"));
                assert_eq!(pins.get("GND").map(String::as_str), Some("0"));
                assert_eq!(pins.get("PC0").map(String::as_str), Some("vadc"));
                assert_eq!(pins.get("PD6").map(String::as_str), Some("vpwm"));
                assert_eq!(pins.get("PD1").map(String::as_str), Some("vtx"));
                assert_eq!(pins.get("PB5").map(String::as_str), Some("vled"));
            } else if demo.id == "stm32f0-arm-pwm" {
                assert_eq!(gen.chips.mcus.len(), 1);
                let pins = &gen.chips.mcus[0].pin_nodes;
                assert_eq!(pins.get("VCC").map(String::as_str), Some("vdd"));
                assert_eq!(pins.get("PA1").map(String::as_str), Some("vadc"));
                assert_eq!(pins.get("PA6").map(String::as_str), Some("vpwm"));
                assert_eq!(pins.get("PA9").map(String::as_str), Some("vtx"));
                assert_eq!(pins.get("PA5").map(String::as_str), Some("vled"));
            } else if demo.id == "rv32-riscv-pwm" {
                assert_eq!(gen.chips.mcus.len(), 1);
                let pins = &gen.chips.mcus[0].pin_nodes;
                assert_eq!(pins.get("VCC").map(String::as_str), Some("vdd"));
                assert_eq!(pins.get("GPIO1").map(String::as_str), Some("vadc"));
                assert_eq!(pins.get("GPIO6").map(String::as_str), Some("vpwm"));
                assert_eq!(pins.get("GPIO9").map(String::as_str), Some("vtx"));
                assert_eq!(pins.get("GPIO5").map(String::as_str), Some("vled"));
            }
        }
    }
}
