//! Step-down converters averaged over a switching period, so that their loop gain can be measured.
//!
//! The two switches become a transformer with the duty cycle as its ratio [S15, S16 of
//! `docs/CAPABILITY_PLAN.md`]. With `Vac` across the upper switch, `Vcp` across the lower one and
//! `Vap` their sum, the coil's current rises for `d` and falls for `d·Vac/Vcp` of a period, in
//! continuous and in discontinuous conduction alike.

use std::fmt::Write as _;

use probio_core::NetId;
use probio_kicad::part_data::part_names;
use probio_kicad::{ComponentClass, SchematicComponent, SchematicDocument};
use serde::{Deserialize, Serialize};

use crate::capacitors::{CapacitorKind, CapacitorModel};
use crate::regulators::{
    is_ground, neighbours, net_of_pin, ohms, pins_of, switch_net, FeedbackDesign, RegulatorShape,
};

/// The ramp that a current-mode chip adds to its current isn't published. Fitted to eight measured
/// loops it is 0.3 to 2 times the rated current over a period.
pub const RAMP_SHARE: [f64; 3] = [0.3, 1.0, 2.0];

/// Of large capacitors from one to the next.
const TOLERANCE: f64 = 0.2;

const COMP: &[&str] = &["COMP", "VC", "ITH", "EAO", "VCOMP"];
const CLOCK: &[&str] = &[
    "RT/CLK",
    "RT",
    "RT/SYNC",
    "FREQ",
    "ROSC",
    "FSW",
    "RT/SYNC/MODE",
];

/// How the resistor at the clock pin sets the frequency.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Clock {
    Fixed(f64),
    /// `kHz = (a / (kΩ + b))^c`
    Resistor(f64, f64, f64),
}

/// What data sheets say of a chip with a transconductance amplifier and peak current control.
struct CurrentMode {
    parts: &'static [&'static str],
    amp_siemens: f64,
    amp_gain: f64,
    power_siemens: f64,
    amps: f64,
    /// Its lower switch is a transistor, which lets the current turn round.
    synchronous: bool,
    clock: Clock,
}

const TPS540: Clock = Clock::Resistor(206_033.0, 0.0, 1.0 / 1.0888);
const TPS543: Clock = Clock::Resistor(101_756.0, 0.0, 1.0 / 1.008);
const TPS542: Clock = Clock::Resistor(311_890.0, 0.0, 1.0 / 1.0793);

const fn chip(
    parts: &'static [&'static str],
    [amp_siemens, amp_gain]: [f64; 2],
    power_siemens: f64,
    amps: f64,
    synchronous: bool,
    clock: Clock,
) -> CurrentMode {
    CurrentMode {
        parts,
        amp_siemens,
        amp_gain,
        power_siemens,
        amps,
        synchronous,
        clock,
    }
}

const CURRENT_MODE: &[CurrentMode] = &[
    chip(
        &["TPS54040", "TPS54060", "TPS57040"],
        [97e-6, 1e4],
        1.9,
        0.5,
        false,
        TPS540,
    ),
    chip(
        &["TPS54140", "TPS54160"],
        [97e-6, 1e4],
        6.0,
        1.5,
        false,
        TPS540,
    ),
    chip(
        &["TPS54240", "TPS54260"],
        [310e-6, 1e4],
        10.5,
        2.5,
        false,
        TPS540,
    ),
    chip(
        &["TPS54340", "TPS54360"],
        [350e-6, 1e4],
        12.0,
        3.5,
        false,
        TPS543,
    ),
    chip(
        &["TPS54540", "TPS54560", "TPS54561"],
        [350e-6, 1e4],
        17.0,
        5.0,
        false,
        TPS543,
    ),
    chip(
        &["TPS54231"],
        [92e-6, 800.0],
        9.0,
        2.0,
        false,
        Clock::Fixed(570e3),
    ),
    chip(
        &["TPS54232"],
        [92e-6, 800.0],
        10.0,
        2.0,
        false,
        Clock::Fixed(1e6),
    ),
    chip(
        &["TPS54233"],
        [92e-6, 800.0],
        9.0,
        2.0,
        false,
        Clock::Fixed(300e3),
    ),
    chip(
        &["TPS54331"],
        [92e-6, 800.0],
        12.0,
        3.0,
        false,
        Clock::Fixed(570e3),
    ),
    chip(
        &["TPS54332"],
        [92e-6, 800.0],
        12.0,
        3.5,
        false,
        Clock::Fixed(1e6),
    ),
    chip(
        &["TPS54320"],
        [1.3e-3, 3100.0],
        12.0,
        3.0,
        true,
        Clock::Resistor(60_281.0, 0.0, 1.0 / 1.033),
    ),
    chip(
        &["TPS54620"],
        [1.3e-3, 3100.0],
        16.0,
        6.0,
        true,
        Clock::Resistor(48_000.0, 2.0, 1.0 / 0.997),
    ),
    chip(&["TPS54218"], [225e-6, 3100.0], 13.0, 2.0, true, TPS542),
    chip(&["TPS54318"], [225e-6, 3100.0], 13.0, 3.0, true, TPS542),
    chip(&["TPS54418"], [225e-6, 3100.0], 13.0, 4.0, true, TPS542),
    chip(
        &["TPS54478"],
        [225e-6, 3100.0],
        14.0,
        4.0,
        true,
        Clock::Resistor(90_066.0, 0.0, 1.0 / 1.135),
    ),
];

/// Bandwidth of the amplifiers above. Their data sheets say 2.5 to 2.7 MHz.
const AMP_HZ: f64 = 2.6e6;

/// Chips with voltage control and a network inside: gain from the amplifier to the switched
/// voltage, and its corners [integrator, two zeros, three poles].
const VOLTAGE_MODE: &[(&str, f64, f64)] = &[
    ("TPS5410", 1.0, 0.11),
    ("TPS5420", 2.0, 0.11),
    ("TPS5430", 3.0, 0.11),
    ("TPS5431", 3.0, 0.11),
    ("TPS5450", 5.0, 0.11),
];
const TPS5430_GAIN: f64 = 25.0;
const TPS5430_HZ: [f64; 6] = [2165.0, 2170.0, 2590.0, 24e3, 54e3, 440e3];

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Control {
    Current {
        /// Of the error amplifier, from its input to the current at `COMP`.
        amp_siemens: f64,
        amp_gain: f64,
        /// From the voltage at `COMP` to the peak current of the coil.
        power_siemens: f64,
    },
    /// The network of a TPS5430.
    Voltage { switch_ohm: f64 },
}

/// What the user says of a chip, or of the load.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ConverterGiven {
    pub load_amps: Option<f64>,
    pub clock_hz: Option<f64>,
    pub amp_siemens: Option<f64>,
    pub power_siemens: Option<f64>,
}

impl ConverterGiven {
    /// # Errors
    /// Names the figure that can't be right.
    pub fn checked(self) -> Result<Self, String> {
        for (name, value, least, most) in [
            ("load current", self.load_amps, 1e-4, 200.0),
            ("switching frequency", self.clock_hz, 1e4, 1e7),
            ("gain of the error amplifier", self.amp_siemens, 1e-6, 0.1),
            ("gain of the power stage", self.power_siemens, 0.01, 1e3),
        ] {
            if value.is_some_and(|v| !(least..=most).contains(&v)) {
                return Err(format!("The {name} has to be between {least} and {most}"));
            }
        }
        Ok(self)
    }
}

/// A step-down converter with everything its loop needs.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Converter {
    pub reference: String,
    pub control: Control,
    pub clock_hz: f64,
    pub load_amps: f64,
    pub rated_amps: f64,
    /// Its lower switch blocks once the coil's current has run out.
    pub diode: bool,
    pub coil: String,
    pub henry: f64,
    pub output_volts: f64,
    #[serde(skip)]
    pub nets: ConverterNets,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConverterNets {
    pub input: NetId,
    pub ground: Option<NetId>,
    pub switch: NetId,
    pub output: NetId,
    pub comp: Option<NetId>,
}

/// One set of what isn't known: the ramp, as a share of the rated current, and where between the
/// least and the most the capacitors are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Corner {
    pub ramp: f64,
    pub capacitors: f64,
}

impl Corner {
    pub const MIDDLE: Self = Self {
        ramp: RAMP_SHARE[1],
        capacitors: 0.5,
    };

    /// The extremes of both.
    #[must_use]
    pub fn extremes(control: Control) -> Vec<Self> {
        let ramps: &[f64] = match control {
            Control::Current { .. } => &[RAMP_SHARE[0], RAMP_SHARE[2]],
            Control::Voltage { .. } => &[1.0],
        };
        ramps
            .iter()
            .flat_map(|&ramp| [0.0, 1.0].map(|capacitors| Self { ramp, capacitors }))
            .collect()
    }
}

fn published(comp: &SchematicComponent) -> Option<&'static CurrentMode> {
    part_names(comp).find_map(|name| {
        CURRENT_MODE
            .iter()
            .find(|c| c.parts.iter().any(|p| name.starts_with(p)))
    })
}

fn voltage_mode(comp: &SchematicComponent) -> Option<(f64, f64)> {
    part_names(comp).find_map(|name| {
        VOLTAGE_MODE
            .iter()
            .find(|(part, ..)| name.starts_with(part))
            .map(|&(_, amps, ohm)| (amps, ohm))
    })
}

/// Whether the loop of this chip can be solved without being told anything.
#[must_use]
pub fn is_published(comp: &SchematicComponent) -> bool {
    published(comp).is_some() || voltage_mode(comp).is_some()
}

fn clock_ohms<S: std::hash::BuildHasher>(
    doc: &SchematicDocument,
    comp: &SchematicComponent,
    edits: &std::collections::HashMap<probio_core::ComponentId, String, S>,
) -> Option<f64> {
    let net = net_of_pin(doc, comp, CLOCK).filter(|n| !is_ground(doc, *n))?;
    let found = neighbours(doc, net, ComponentClass::Resistor)
        .find(|(_, far)| is_ground(doc, *far))
        .and_then(|(r, _)| ohms(r, edits));
    found
}

impl Converter {
    /// Read a converter from the schematic.
    ///
    /// # Errors
    /// Says what is missing or can't be modelled.
    pub fn read<S: std::hash::BuildHasher>(
        doc: &SchematicDocument,
        comp: &SchematicComponent,
        design: &FeedbackDesign,
        edits: &std::collections::HashMap<probio_core::ComponentId, String, S>,
        given: &ConverterGiven,
    ) -> Result<Self, String> {
        let name = &comp.reference;
        if design.shape != RegulatorShape::StepDown {
            return Err(format!(
                "{name} is not a step-down converter. Only those can be averaged"
            ));
        }
        let switch = switch_net(doc, comp).ok_or_else(|| format!("{name} has no switched pin"))?;
        let (coil, henry) = neighbours(doc, switch, ComponentClass::Inductor)
            .find(|(_, far)| *far == design.output)
            .and_then(|(l, _)| Some((l.reference.clone(), ohms(l, edits)?)))
            .ok_or_else(|| format!("The coil of {name} has no value"))?;
        let comp_net = net_of_pin(doc, comp, COMP).filter(|n| !is_ground(doc, *n));
        let known = published(comp);
        let inside = voltage_mode(comp);
        let (control, rated_amps, diode) = if let Some((amps, switch_ohm)) = inside {
            (Control::Voltage { switch_ohm }, amps, true)
        } else {
            let amp = given.amp_siemens.or(known.map(|k| k.amp_siemens));
            let power = given.power_siemens.or(known.map(|k| k.power_siemens));
            let (Some(amp_siemens), Some(power_siemens)) = (amp, power) else {
                return Err(match comp_net {
                    Some(_) => format!("The gains of {name} are not known. Enter the transconductance of its error amplifier and of its power stage from the data sheet"),
                    None => format!("The control of {name} is inside the chip and not published, so its loop gain is not known"),
                });
            };
            if comp_net.is_none() {
                return Err(format!(
                    "The compensation pin of {name} is not connected, so it has no loop to solve"
                ));
            }
            // Of the chips above, 1 V at `COMP` makes 2.7 to 4.5 times the rated current.
            let rated = known.map_or(power_siemens / 3.8, |k| k.amps);
            let control = Control::Current {
                amp_siemens,
                amp_gain: known.map_or(3000.0, |k| k.amp_gain),
                power_siemens,
            };
            let has_diode =
                neighbours(doc, switch, ComponentClass::Diode).any(|(_, far)| is_ground(doc, far));
            (control, rated, known.map_or(has_diode, |k| !k.synchronous))
        };
        let clock_hz = given
            .clock_hz
            .or_else(|| match (inside, known?.clock) {
                (Some(_), _) => None,
                (_, Clock::Fixed(hz)) => Some(hz),
                (_, Clock::Resistor(a, b, c)) => {
                    let kilo = clock_ohms(doc, comp, edits)? / 1e3;
                    Some((a / (kilo + b)).powf(c) * 1e3)
                }
            })
            .or(inside.map(|_| 500e3))
            .filter(|hz| (1e4..=1e7).contains(hz))
            .ok_or_else(|| {
                format!("The switching frequency of {name} is not known. Enter it, or connect the resistor at its clock pin")
            })?;
        let load_amps = given.load_amps.unwrap_or(rated_amps / 2.0);
        Ok(Self {
            reference: name.clone(),
            control,
            clock_hz,
            load_amps,
            rated_amps,
            diode,
            coil,
            henry,
            output_volts: design.volts(),
            nets: ConverterNets {
                input: design.input,
                ground: design.ground,
                switch,
                output: design.output,
                comp: comp_net,
            },
        })
    }

    /// The farads and ohms of an output capacitor in `corner`. None if it isn't one.
    pub(crate) fn capacitor(
        &self,
        doc: &SchematicDocument,
        comp: &SchematicComponent,
        corner: Corner,
    ) -> Option<(f64, f64)> {
        let nets: Vec<NetId> = pins_of(doc, comp).filter_map(|p| p.net).collect();
        let [a, b] = nets[..] else { return None };
        let ground = |n| is_ground(doc, n) || Some(n) == self.nets.ground;
        if !((a == self.nets.output && ground(b)) || (b == self.nets.output && ground(a))) {
            return None;
        }
        let m = CapacitorModel::new(comp, Some(self.output_volts))?;
        let off = match m.kind {
            CapacitorKind::ClassOne => 0.0,
            _ => TOLERANCE,
        };
        let least = m.farads[0] / m.nominal_f * (1.0 - off);
        let most = m.farads[1] / m.nominal_f * (1.0 + off);
        Some((corner.capacitors.mul_add(most - least, least), m.ohm))
    }

    /// The averaged converter. `nodes` are its input, ground, switched pin, output, feedback and
    /// `COMP`. `reference` is the expression of the voltage that the feedback pin is held at.
    pub(crate) fn card(&self, r: &str, reference: f64, corner: Corner, nodes: &Nodes) -> String {
        let Nodes {
            input,
            ground,
            switch,
            output,
            feedback,
            comp,
        } = nodes;
        let mut out = String::new();
        let error = format!("({reference:e}-v({feedback},{ground}))");
        let (vin, v) = (
            format!("max(v({input},{ground}),0.1)"),
            format!("max(v({switch},{ground}),0.01)"),
        );
        let lf = self.henry * self.clock_hz;
        let amps = format!("i(V_CV_{r})");
        match self.control {
            Control::Current {
                amp_siemens,
                amp_gain,
                power_siemens,
            } => {
                let most = amp_siemens * 0.1;
                let farads = amp_siemens / (std::f64::consts::TAU * AMP_HZ);
                let peak = power_siemens;
                let ramp = corner.ramp * self.rated_amps;
                let _ = writeln!(
                    out,
                    "B_CVA_{r} {ground} {comp} I={most:e}*tanh({amp_siemens:e}*{error}/{most:e})"
                );
                let _ = writeln!(
                    out,
                    "R_CVA_{r} {comp} {ground} {:e}",
                    amp_gain / amp_siemens
                );
                let _ = writeln!(out, "C_CVA_{r} {comp} {ground} {farads:e}");
                // The share of a period that the upper switch is on.
                let above = format!("max({vin}-{v},0.01)");
                let duty = format!("{v}/{vin}");
                let duty = if self.diode {
                    format!(
                        "min({duty},sqrt({:e}*max({amps},1e-9)*{v}/({above}*{vin})))",
                        2.0 * lf
                    )
                } else {
                    format!("min({duty},1)")
                };
                let _ = writeln!(out, "B_CVD_{r} int_cvd_{r} 0 V={duty}");
                let d = format!("v(int_cvd_{r})");
                let _ = writeln!(
                    out,
                    "B_CVI_{r} {ground} int_cv_{r} I={peak:e}*v({comp},{ground})-{ramp:e}*{d}-{d}*{above}/{lf:e}*(1-{d}*{vin}/(2*{v}))"
                );
                // The coil's current is only set once a period, which rings at half the clock.
                let ring = 1.0 / (self.henry * (std::f64::consts::PI * self.clock_hz).powi(2));
                let _ = writeln!(out, "C_CV_{r} {switch} {ground} {ring:e}");
                let _ = writeln!(out, "R_CV_{r} int_cv_{r} {ground} 1e7");
                let _ = writeln!(out, "V_CV_{r} int_cv_{r} {switch} dc 0");
            }
            Control::Voltage { switch_ohm } => {
                let [p0, z1, z2, p1, p2, p3] = TPS5430_HZ;
                let farads = 1e-3 / (std::f64::consts::TAU * p0);
                let _ = writeln!(out, "B_CVA_{r} 0 int_cva_{r} I=1e-4*tanh({error}*10)");
                let _ = writeln!(out, "R_CVA_{r} int_cva_{r} 0 1e7");
                let _ = writeln!(
                    out,
                    "R_CVZ_{r} int_cva_{r} int_cvz_{r} {:e}",
                    1.0 / (std::f64::consts::TAU * z1 * farads)
                );
                let _ = writeln!(out, "C_CVA_{r} int_cvz_{r} 0 {farads:e}");
                let mut from = format!("int_cva_{r}");
                for (k, hz) in [p1, p2, p3].into_iter().enumerate() {
                    let to = format!("int_cv{k}_{r}");
                    let rc = 1.0 / (std::f64::consts::TAU * hz);
                    let _ = writeln!(out, "B_CVF{k}_{r} {to}a 0 V=v({from})");
                    let _ = writeln!(out, "R_CVF{k}_{r} {to}a {to} 1k");
                    let _ = writeln!(out, "C_CVF{k}_{r} {to} 0 {:e}", rc / 1e3);
                    from = to;
                    if k == 0 {
                        // (1 + s/z2)/(1 + s/p1) is the input and its filtered value, weighed.
                        let share = p1 / z2;
                        let _ = writeln!(
                            out,
                            "B_CVL_{r} int_cvl_{r} 0 V={share:e}*v(int_cva_{r})+{:e}*v({from})",
                            1.0 - share
                        );
                        from = format!("int_cvl_{r}");
                    }
                }
                let on = format!("min(max({TPS5430_GAIN}*v({from})/{vin},0),1)");
                let _ = writeln!(out, "B_CVD_{r} int_cvd_{r} 0 V={on}");
                let d = format!("v(int_cvd_{r})");
                let q = format!("({d}*{d}*{vin}/({:e}*max({amps},1e-6)))", 2.0 * lf);
                let _ = writeln!(
                    out,
                    "B_CVI_{r} int_cv_{r} {ground} V={vin}*max({d},{q}/(1+{q}))"
                );
                let _ = writeln!(out, "V_CV_{r} int_cv_{r} int_cvs_{r} dc 0");
                let _ = writeln!(out, "R_CV_{r} int_cvs_{r} {switch} {switch_ohm:e}");
            }
        }
        let _ = writeln!(out, "B_CVV_{r} {input} {ground} I=max({amps},0)*{v}/{vin}");
        let _ = writeln!(
            out,
            "R_CVL_{r} {output} {ground} {:e}",
            self.output_volts / self.load_amps
        );
        let volts = self.output_volts;
        let _ = writeln!(
            out,
            ".nodeset v({switch})={volts:e} v({output})={volts:e} v({feedback})={reference:e}"
        );
        out
    }
}

/// Where a converter is connected in the netlist.
pub(crate) struct Nodes {
    pub input: String,
    pub ground: String,
    pub switch: String,
    pub output: String,
    pub feedback: String,
    pub comp: String,
}
